//! Moteur de diffusion : enchaînements aux points de mix, voice tracks, fondus,
//! séquences horaires (publicité), playlists à horaire fixe, événements, générateur.

use crate::airtime::Moment;
use crate::ads::random_client;
use crate::audio::{Audio, Quiet, Ram};
use crate::clash::{Clash, Report, Rule};
use crate::live::LiveStream;
use crate::command::{Forced, Place};
use crate::model::*;
use crate::preload::{Media, Preloader, Scan, Taken, Want};
use crate::same::{main_artist, plain};
use chrono::{Datelike, Local, NaiveDate, NaiveTime, Timelike};
use rodio::Sink;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Fondu d'une cartouche qu'on arrête.
const CART_FADE: f64 = 0.5;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Manual,
    Automatic,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    Main,
    Voice,
    Tail,
    Overlay,
    Bed,
    Cart,
    Preview,
}

pub struct Deck {
    pub item: PlaylistItem,
    sink: Option<Sink>,
    pos0: f64,
    base: f64,
    run_since: Option<Instant>,
    delay_until: Option<Instant>,
    /// Début d'une pause pendant qu'il attendait : son départ est repoussé d'autant à la reprise.
    delay_held: Option<Instant>,
    pub role: Role,
    pub current: bool,
    pub triggered_next: bool,
    /// Point Next atteint : le fondu de sortie est lancé (et la répétition déjà remise en file).
    next_reached: bool,
    /// Déjà remise en file par « Répétition ».
    repeated: bool,
    /// Actions de fin déjà exécutées.
    ended: bool,
    fade: Option<(f64, f64)>,
    seek_fade: Option<Instant>,
    /// Musique qui continue sous une voix calée, jusqu'à son Next ou au départ de la suivante.
    under: bool,
    /// Réduite à son refrain : sans fondu réglé, elle s'éteint quand même à sa fin.
    chorus: bool,
    /// Tapis prêt à combler un blanc sous cette voix.
    carpet: Option<(PlaylistItem, Option<Media>)>,
    /// Tapis lancé pour combler un blanc : le fichier demandé par la voix.
    filler: Option<String>,
    /// Intro du fond sonore terminée : il passe du plein volume au volume de fond (`bg_volume`).
    bed_intro_done: bool,
    duck_t: f64,
    pub ends_at: f64,
    pub started_wall: i64,
    looped: bool,
    /// Durée d'un tour, pour une cartouche en boucle.
    lap: Option<f64>,
    /// Position où cette cartouche se tait (ou recommence, en boucle) ; zéro : inconnue.
    cart_stop: f64,
    /// Mise en boucle pendant sa lecture : la cartouche à relancer une fois au bout.
    redo: Option<Box<Cart>>,
    /// Son préparé d'avance, consommé au démarrage.
    media: Option<Media>,
    /// Mesure de la fin réelle du son, prise en compte une fois.
    scan: Option<Scan>,
    /// Fin réelle du son, une fois mesurée.
    sound_end: Option<f64>,
    /// « Ignorer mix fin » : il va jusque-là au lieu de s'arrêter à son Next. Ses points ne bougent pas.
    over: Option<f64>,
    /// Diagnostic fade/volume : dernier log émis et dernier volume appliqué.
    diag_at: Option<Instant>,
    diag_vol: f64,
    /// Correction de sonie en vigueur.
    norm: Option<f64>,
    /// Flux externe, titres qui l'arrêtent, et secondes sans son tolérées.
    live: Option<LiveStream>,
    cut_on: Vec<String>,
    patience: f64,
    quiet: Quiet,
    /// Attente d'une heure précise : l'instant où la suite part.
    until: Option<chrono::DateTime<Local>>,
    /// Tapis de cette attente : à plein volume, sauf quand on parle dessus.
    full: bool,
}

impl Deck {
    pub fn live(&self) -> Option<&LiveStream> {
        self.live.as_ref()
    }
    /// Actions de fin déjà exécutées.
    pub fn ended(&self) -> bool {
        self.ended
    }
    fn new(item: PlaylistItem, role: Role, audio: &Audio, start_at: f64, delay: f64) -> Deck {
        Deck::with(item, role, audio, start_at, delay, None)
    }
    fn with(item: PlaylistItem, role: Role, audio: &Audio, start_at: f64, delay: f64, media: Option<Media>) -> Deck {
        let looped = role == Role::Bed;
        let bed_intro_done = role != Role::Bed || item.marks.intro <= item.marks.start;
        let mut d = Deck {
            ends_at: if looped || item.open_ended() { f64::INFINITY } else { item.marks.end },
            item,
            sink: None,
            pos0: start_at,
            base: 0.0,
            run_since: None,
            delay_until: None,
            delay_held: None,
            role,
            current: false,
            triggered_next: false,
            next_reached: false,
            repeated: false,
            ended: false,
            fade: None,
            seek_fade: None,
            under: false,
            chorus: false,
            carpet: None,
            filler: None,
            bed_intro_done,
            duck_t: if role == Role::Bed && bed_intro_done { 1.0 } else { 0.0 },
            started_wall: crate::ntp::now().timestamp(),
            looped,
            lap: None,
            cart_stop: 0.0,
            redo: None,
            scan: media.as_ref().map(|m| m.scan.clone()),
            sound_end: None,
            over: None,
            diag_at: None,
            diag_vol: -1.0,
            norm: None,
            media,
            live: None,
            cut_on: vec![],
            patience: f64::INFINITY,
            quiet: Quiet::default(),
            until: None,
            full: false,
        };
        if delay > 0.01 {
            d.delay_until = Some(Instant::now() + Duration::from_secs_f64(delay));
        } else {
            d.activate(audio);
        }
        d
    }
    /// Ouvre le fichier à la position `at`, à la vitesse de l'objet.
    fn open(&self, audio: &Audio, at: f64) -> Option<Sink> {
        if self.item.speed == 1.0 || self.looped {
            return audio.play(&self.item.path, at, self.looped.then(|| self.item.loop_back()), &self.quiet);
        }
        if !audio.available() || self.item.path.is_empty() {
            return None;
        }
        audio.start(self.at_speed(crate::audio::open_at(&self.item.path, None, at)?))
    }
    fn at_speed(&self, src: crate::audio::Samples) -> crate::audio::Samples {
        if self.item.speed == 1.0 || self.looped {
            Box::new(self.quiet.watch(src))
        } else {
            Box::new(self.quiet.watch(crate::stretch::Stretched::new(src, self.item.speed)))
        }
    }
    fn activate(&mut self, audio: &Audio) {
        self.delay_until = None;
        let has_preloaded = self.media.as_ref().is_some_and(|m| m.src.is_some());
        self.sink = match self.media.take().and_then(|m| m.src) {
            Some(src) => audio.start(self.at_speed(src)),
            // Le son d'un flux est branché par `trigger_next`.
            None if self.item.kind == ItemKind::Stream => None,
            None => self.open(audio, self.pos0),
        };
        let sink_vol = self.sink.as_ref().map(|s| s.volume()).unwrap_or(-1.0);
        crate::logger::log(
            "AUDIO_DIAG",
            &format!(
                "ACTIVATE {:?} « {} » via={} sink={} sink_vol={sink_vol:.3} pos0={:.2} fade_in={:.2} fade_out={:.2} speed={:.3} looped={}",
                self.role,
                self.item.title,
                if has_preloaded { "preload/start" } else if self.item.kind == ItemKind::Stream { "stream" } else { "open/play" },
                self.sink.is_some(),
                self.pos0,
                self.item.marks.fade_in,
                self.item.fade_out,
                self.item.speed,
                self.looped,
            ),
        );
        self.run_since = Some(Instant::now());
    }
    pub fn waiting(&self) -> bool {
        self.delay_until.is_some()
    }
    /// Position dans le fichier. Elle avance à la vitesse de l'objet : tout ce qui s'y compare (points, fondus)
    /// se compte en secondes de fichier.
    pub fn pos(&self) -> f64 {
        let run = self.run_since.map(|r| r.elapsed().as_secs_f64()).unwrap_or(0.0);
        self.pos0 + self.base + run * self.item.speed
    }
    /// Position dans le fichier, qui revient en arrière à chaque tour d'une boucle.
    pub fn heard_at(&self) -> f64 {
        match self.lap {
            Some(l) if l > 0.01 => self.pos0 + (self.pos() - self.pos0) % l,
            _ if self.role == Role::Bed && self.item.marks.end > 0.0 => crate::model::loop_pos(self.pos(), self.item.marks.end, self.item.loop_back()),
            _ => self.pos(),
        }
    }
    /// Position où cette cartouche se tait ou recommence. `None` : inconnue.
    pub fn cart_stop(&self) -> Option<f64> {
        Some(self.cart_stop).filter(|t| *t > 0.0)
    }
    /// Cette cartouche tourne-t-elle sans fin ?
    pub fn endless(&self) -> bool {
        (self.lap.is_some() && !self.ends_at.is_finite()) || self.redo.is_some()
    }
    pub fn held(&self) -> bool {
        self.run_since.is_none() && !self.waiting()
    }
    /// En train de s'éteindre.
    pub fn fading(&self) -> bool {
        self.fade.is_some()
    }
    fn pause(&mut self) {
        if let Some(r) = self.run_since.take() {
            self.base += r.elapsed().as_secs_f64() * self.item.speed;
        }
        if self.waiting() && self.delay_held.is_none() {
            self.delay_held = Some(Instant::now());
        }
        if let Some(s) = &self.sink {
            s.pause();
        }
    }
    fn resume(&mut self) {
        if let (Some(t), Some(u)) = (self.delay_held.take(), self.delay_until.as_mut()) {
            *u += t.elapsed();
        }
        if self.run_since.is_none() && self.delay_until.is_none() {
            self.run_since = Some(Instant::now());
        }
        if let Some(s) = &self.sink {
            s.play();
        }
    }
    fn seek(&mut self, audio: &Audio, pos: f64) {
        // On ne se déplace pas dans un direct.
        if self.item.kind == ItemKind::Stream {
            return;
        }
        let running = self.run_since.is_some();
        let target = pos.max(0.0);
        // Revenu avant son Next, l'objet en cours repart pour de bon : son fondu et sa fin l'attendent de nouveau.
        if self.current && !self.triggered_next && !self.looped && !self.item.open_ended() && target < self.end() {
            self.fade = None;
            self.ends_at = self.end();
        }
        self.pos0 = target;
        self.base = 0.0;
        self.run_since = if running { Some(Instant::now()) } else { None };
        // Coupe brièvement le volume et applique une rampe douce (40 ms) pour éviter tout clic/glitch au saut.
        if let Some(s) = &self.sink {
            s.set_volume(0.0);
        }
        let ok = self
            .sink
            .as_ref()
            .map(|s| s.try_seek(Duration::from_secs_f64(target)).is_ok())
            .unwrap_or(false);
        if !ok && self.sink.is_some() {
            let new_sink = self.open(audio, target);
            if let Some(s) = &new_sink {
                s.set_volume(0.0);
                if !running {
                    s.pause();
                }
            }
            self.sink = new_sink;
        }
        crate::logger::log(
            "AUDIO_DIAG",
            &format!(
                "SEEK {:?} « {} » target={target:.2} ok={ok} fade={:?} ends_at={:.2} duck_t={:.2}",
                self.role, self.item.title, self.fade, self.ends_at, self.duck_t
            ),
        );
        self.seek_fade = Some(Instant::now());
    }
    fn start_fade(&mut self, dur: f64) {
        if self.fade.is_none() {
            let p = self.pos();
            let d = dur.max(0.05);
            self.fade = Some((p, d));
            // Laisse toujours le fondu se dérouler intégralement au-delà du point Next.
            self.ends_at = p + d;
            let sink_vol = self.sink.as_ref().map(|s| s.volume()).unwrap_or(-1.0);
            crate::logger::log(
                "AUDIO_DIAG",
                &format!(
                    "START_FADE {:?} « {} » p0={p:.2} dur={d:.2} ends_at={:.2} duck_t={:.2} sink_vol={sink_vol:.3}",
                    self.role, self.item.title, self.ends_at, self.duck_t
                ),
            );
        }
    }
    /// Raccourcit le fondu quand il ne reste pas assez de son après Next, et ramène à la fin du son un
    /// Next placé dans le silence.
    fn fit_next(&mut self) {
        let Some(s) = self.scan.as_ref().and_then(|s| s.get().copied()) else { return };
        self.scan = None;
        self.sound_end = Some(s.end);
        if self.triggered_next || self.next_reached || self.fade.is_some() || self.role != Role::Main {
            return;
        }
        let (next, fade) = fit(&self.item, s);
        if next < self.item.marks.end - 0.01 || fade < self.item.fade_out - 0.01 {
            crate::logger::log(
                "NEXT",
                &format!("« {} » : Next {:.2} → {next:.2}, fondu {:.2} → {fade:.2} s (le son s'arrête à {:.2})", self.item.title, self.item.marks.end, self.item.fade_out, s.end),
            );
            self.item.marks.end = next;
            self.item.fade_out = fade;
            self.ends_at = next;
        }
    }
    /// Où il finit : son point Next, ou le bout du son avec « Ignorer mix fin ».
    pub fn end(&self) -> f64 {
        self.over.unwrap_or(self.item.marks.end)
    }
    /// Longueur jouée, de son Début à sa fin.
    pub fn length(&self) -> f64 {
        (self.end() - self.item.marks.start).max(0.0)
    }
    /// « Ignorer mix fin », enclenché ou relâché à tout moment tant que son fondu n'est pas parti.
    fn ignore_next(&mut self, on: bool) {
        let file = matches!(self.item.kind, ItemKind::Song | ItemKind::Jingle | ItemKind::Spot | ItemKind::File | ItemKind::Overlay);
        if !self.current || self.role != Role::Main || !file || self.triggered_next || self.next_reached || self.fade.is_some() {
            return;
        }
        if !on {
            if self.over.take().is_some() {
                self.ends_at = self.item.marks.end;
            }
            return;
        }
        // Next tout proche et mesure pas encore faite : la durée du fichier suffit.
        if self.sound_end.is_none() && self.sink.is_some() && self.pos() >= self.item.marks.end - 0.5 {
            self.sound_end = Some(crate::length::of_file(&self.item.path).unwrap_or(0.0));
        }
        self.over = self.sound_end.filter(|e| *e > self.item.marks.end + 0.01);
        self.ends_at = self.end();
    }
    /// Suit un flux externe. Rend la raison de l'arrêter : titre attendu, ou plus de son.
    fn follow_live(&mut self, paused: bool) -> Option<String> {
        let live = self.live.as_ref()?;
        if paused {
            live.hold();
            return None;
        }
        let mut why = None;
        for t in live.fresh() {
            crate::logger::log("STREAM", &format!("« {} » : {t}", self.item.title));
            if crate::live::cuts(&self.cut_on, &t) {
                why = Some(tf!("titre « {t} »"));
            }
        }
        if live.cut() {
            why = Some(t!("signal DTMF").into());
        }
        if why.is_none() && live.silent() > self.patience {
            why = Some(match live.status() {
                crate::live::Status::Lost(e) => e,
                _ => t!("plus aucun son").into(),
            });
        }
        if !self.current || self.next_reached || self.fade.is_some() || self.triggered_next {
            return None;
        }
        // Son point Next est maintenant : la suite s'enchaîne comme après une chanson.
        if why.is_some() {
            self.item.marks.end = self.pos().max(self.item.marks.start + 0.01);
            self.ends_at = self.item.marks.end;
        }
        why
    }
    /// Secondes de silence en cours. Un fichier illisible n'a jamais donné de son.
    fn quiet_for(&self) -> f64 {
        if self.sink.is_some() { self.quiet.secs() } else { self.pos() - self.pos0 }
    }
    /// Une voix qui parle encore, sous laquelle la musique reste baissée.
    fn talking(&self) -> bool {
        self.role == Role::Voice && !self.waiting() && self.pos() < self.ends_at.min(self.item.talk_end())
    }
    /// « Répétition » : remet la chanson en tête, une seule fois par passage, avec tous ses points même si « Refrain » ou
    /// « Passer l'Intro » n'en a joué qu'une partie.
    fn again(&mut self, db: &mut Database, trimmed: &[(u64, Marks)]) {
        if self.item.kind != ItemKind::Song || std::mem::replace(&mut self.repeated, true) {
            return;
        }
        // Un nouveau passage : le même numéro désignerait deux lignes à la fois.
        let uid = db.new_id();
        let mut it = PlaylistItem { uid, ..self.item.clone() };
        if let Some((_, m)) = trimmed.iter().find(|t| t.0 == self.item.uid) {
            it.marks = m.clone();
        }
        db.queue.insert(0, it);
    }
    /// Actions de fin de l'objet, rendues une seule fois.
    fn end_actions(&mut self) -> Vec<Command> {
        if std::mem::replace(&mut self.ended, true) || matches!(self.role, Role::Cart | Role::Preview) {
            return vec![];
        }
        self.item.on_end.clone()
    }
    /// L'objet s'éteint-il en fondu une fois son point Next atteint ?
    fn fades_at_next(&self) -> bool {
        self.role == Role::Main && self.item.kind != ItemKind::Delay && self.item.mix != MixMode::NoMix
    }
    /// Durée de son fondu de sortie. Un refrain en a toujours un : sinon la chanson continuerait sous la suite.
    fn fade_len(&self, default_fade: f64) -> f64 {
        match fade_out_len(&self.item, default_fade) {
            f if f <= 0.05 && self.chorus => crate::refrain::FADE,
            f => f,
        }
    }
    pub fn remaining(&self) -> f64 {
        (self.ends_at.min(self.end()) - self.pos()).max(0.0) / self.item.speed
    }
}

pub enum Request {
    StartRecorder,
    StopRecorder,
    StartRec(RecRef),
    StopRec(RecRef),
    PauseRec(RecRef, bool),
    SetEncoder { index: Option<usize>, enabled: bool },
    /// Action qui ne regarde pas la playlist.
    Do(Command),
    Message(String),
}

/// Au-delà, un programme manqué n'est plus proposé (secondes).
const LATE_MAX: i64 = 2 * 3600;

pub struct Engine {
    pub mode: Mode,
    pub decks: Vec<Deck>,
    pub paused: bool,
    pub skip_intro: bool,
    pub loop_intro: bool,
    pub ignore_mix_end: bool,
    pub refrain: bool,
    pub repeat: bool,
    pub block: bool,
    pub current_playlist: String,
    /// Listes déjà en file dont le premier objet n'est pas encore passé : leur nom, et leurs lignes.
    pub(crate) coming: Vec<Coming>,
    pub requests: Vec<Request>,
    pub rng: Rng,
    pub picker: crate::random_file::Picker,
    /// Dernière publicité diffusée de chaque client, pour ne pas tirer deux fois de suite la même.
    last_ads: HashMap<u64, u64>,
    /// Dernière playlist en boucle (modèle original, ré-élaboré à chaque fin de boucle).
    nonstop_playlist: Option<SavedPlaylist>,
    /// Son nom à l'antenne.
    nonstop_name: String,
    /// La liste qui passe à l'antenne est une playlist en boucle.
    on_loop: bool,
    /// Passages sautés des événements réservés aux boucles : décidé une fois pour toutes à l'heure dite.
    held: HashMap<u64, String>,
    /// Dernière régénération de la boucle.
    last_turn: Option<Instant>,
    pub level: f32,
    /// Niveau du cartoucheur, qui peut sortir sur une autre carte que l'antenne.
    pub cart_level: f32,
    preload: Preloader,
    /// Dernier objet passé, pour « Éliminer si précédé par ».
    prev: Near,
    /// Le dernier élément entendu est un jingle ou un habillage.
    after_jingle: bool,
    /// Flux ouvert d'avance pour l'objet `uid` qui vient.
    next_live: Option<(u64, LiveStream)>,
    /// Passer tout de suite à la playlist qui vient d'être chargée.
    jump: bool,
    /// Dernier instant où autre chose que l'objet en cours s'entendait, ou sans surveillance du silence.
    other_sound: Instant,
    /// Points et fondu des fichiers joués par les événements, calculés d'avance.
    pub event_points: HashMap<String, (Marks, f64)>,
    /// Échéances (uid dans la file, instant limite) des événements à lancement forcé.
    pub forced_events: Vec<(u64, Instant)>,
    /// Time stretch en cours : les prochaines chansons sont ajustées pour finir à l'heure.
    pub stretch: Option<crate::stretch::Goal>,
    /// Demandé par une action ou un événement : changer la dernière chanson avant l'heure visée.
    pub fit_last: bool,
    /// Arrivés à leur heure en manuel : ils attendent une réponse.
    pub missed: Vec<crate::missed::Missed>,
    /// Bloc de chaque objet qui, en manuel, s'enchaîne sans l'automatique une fois démarré.
    pub chain: HashMap<u64, u64>,
    /// Bloc démarré.
    pub chain_on: Option<u64>,
    /// Dernier examen des agendas de la playlist (news.rs).
    pub news_at: Option<Instant>,
    /// Agendas ouverts dans la playlist : ce qui y a été mis, pour suivre les changements jusqu'au passage.
    pub news_told: crate::news::Told,
    /// Dans ce passage du programme, quelque chose vient de couper l'antenne : ce qui est prévu à la même seconde
    /// passe à sa suite, dans l'ordre, au lieu de le couper à son tour. Et nombre d'objets déjà placés ainsi.
    cut_now: bool,
    in_turn: usize,
    /// Lignes d'une playlist apportée par un événement, d'après la première : forcées, elles passent ensemble.
    forced_blocks: HashMap<u64, Vec<u64>>,
    /// Micro en direct (RT Link / MB Live) : baisse automatiquement la musique comme un voice track.
    pub live_talk: bool,
    /// Volumes demandés par une action (%), et ceux où l'on en est : ils changent en douceur.
    pub vol_voice: Option<u8>,
    pub vol_bed: Option<u8>,
    vol_now: Option<(f64, f64)>,
    last_tick: Option<Instant>,
    /// STOP est en train d'exécuter les actions de fin : une attente n'a alors pas de sens.
    stopping: bool,
    /// Publicités et fichiers superposés qui attendent la fin du précédent, et celui qui s'entend.
    over_line: std::collections::VecDeque<PlaylistItem>,
    over_now: Option<u64>,
    /// « Refrain » vu au dernier passage, et chanson qui avait déjà dépassé le sien quand il a été enclenché.
    refrain_was: bool,
    refrain_past: Option<u64>,
    /// « Boucle Intro » : la chanson dont l'intro a été entendue avec la fonction enclenchée.
    intro_heard: Option<u64>,
    /// Points complets des dernières chansons parties raccourcies, pour les répéter en entier.
    trimmed: Vec<(u64, Marks)>,
    /// Publicités appelées à cette seconde.
    together: Vec<u64>,
    /// « Charger ici » en cours : la place exacte, même dans un écran ou un agenda.
    just_here: bool,
    /// Dernier examen du programme (horodatage) : ce qui était prévu depuis, et n'a pas pu partir, est signalé.
    pub seen: Option<i64>,
    /// Seconde fois la même heure, au passage à l'heure d'hiver.
    hour_again: bool,
    /// Boucle mise de côté parce qu'aucun de ses fichiers n'est lisible, et dernière recherche de ses fichiers.
    lost_loop: Option<SavedPlaylist>,
    lost_ids: HashMap<u64, Instant>,
    lost_check: Option<Instant>,
    lost_found: Option<std::sync::mpsc::Receiver<bool>>,
}

/// Ouvre un programme, un fichier ou une adresse comme un double-clic, sans interpréteur de commandes :
/// un « & » ou un « % » dans le nom reste un simple caractère.
#[cfg(target_os = "windows")]
pub fn shell_open(target: &str) -> std::io::Result<()> {
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
    let wide = |s: &str| -> Vec<u16> { s.encode_utf16().filter(|c| *c != 0).chain([0]).collect() };
    let (target, open) = (wide(target.trim_matches('"')), wide("open"));
    // SAFETY : chaînes terminées par zéro, vivantes pendant l'appel.
    let r = unsafe { ShellExecuteW(std::ptr::null_mut(), open.as_ptr(), target.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL) };
    // Au-dessus de 32 : réussi. En dessous, c'est un numéro d'erreur Windows.
    match r as isize {
        n if n > 32 => Ok(()),
        n => Err(std::io::Error::from_raw_os_error(n as i32)),
    }
}

/// Découpe des arguments aux espaces, sauf entre guillemets : `--fichier "C:\Mes sons\a.mp3"`.
fn split_args(args: &str) -> Vec<String> {
    let (mut out, mut cur, mut quoted, mut any) = (vec![], String::new(), false, false);
    for c in args.chars() {
        match c {
            '"' => (quoted, any) = (!quoted, true),
            c if c.is_whitespace() && !quoted => {
                if any || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                any = false;
            }
            c => cur.push(c),
        }
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Lance un programme, ou ouvre un fichier ou une adresse avec l'application prévue par le système.
pub(crate) fn launch(path: &str, args: &str) -> std::io::Result<()> {
    let (target, args) = (path.trim(), args.trim());
    if target.is_empty() {
        return Ok(());
    }
    #[cfg(target_os = "windows")]
    use std::os::windows::process::CommandExt;
    #[cfg(target_os = "windows")]
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // Une application Mac est un dossier : seul « open » sait la lancer, avec ou sans paramètres.
    #[cfg(target_os = "macos")]
    if args.is_empty() || target.trim_end_matches('/').to_lowercase().ends_with(".app") {
        let mut cmd = std::process::Command::new("open");
        cmd.arg(target);
        if !args.is_empty() {
            cmd.arg("--args").args(split_args(args));
        }
        // « open » ne dit qu'à la fin qu'il n'a rien trouvé : attendu à côté, sans retenir l'antenne.
        let target = target.to_string();
        std::thread::spawn(move || match cmd.output() {
            Ok(o) if o.status.success() => {}
            Ok(o) => crate::logger::log("ERROR", &format!("Lancement de « {target} » : {}", String::from_utf8_lossy(&o.stderr).trim())),
            Err(e) => crate::logger::log("ERROR", &format!("Lancement de « {target} » : {e}")),
        });
        return Ok(());
    }
    #[cfg(not(target_os = "macos"))]
    if args.is_empty() {
        #[cfg(target_os = "windows")]
        return shell_open(target);
        #[cfg(not(target_os = "windows"))]
        return std::process::Command::new("xdg-open").arg(target).spawn().map(drop);
    }
    let mut cmd = std::process::Command::new(target);
    cmd.args(split_args(args));
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.spawn().map(drop)
}

/// Durée du fondu de sortie : uniquement si l'utilisateur en a défini un (pas de fondu d'office).
fn fade_out_len(item: &PlaylistItem, _default_fade: f64) -> f64 {
    // Un flux n'a pas de fin naturelle : il est toujours éteint, au moins par un fondu très court.
    if item.kind == ItemKind::Stream {
        return item.fade_out.max(0.3);
    }
    if item.fade_out > 0.05 {
        item.fade_out
    } else {
        0.0
    }
}

/// Point Next et fondu réellement jouables, connaissant la fin du son.
pub(crate) fn fit(item: &PlaylistItem, s: crate::preload::Sound) -> (f64, f64) {
    let (end, fade) = (item.marks.end, item.fade_out);
    if !matches!(item.kind, ItemKind::Song | ItemKind::Jingle | ItemKind::Spot | ItemKind::File | ItemKind::Overlay) || item.mix != MixMode::Standard || item.nothing_after || s.end <= item.marks.start + 0.5 {
        return (end, fade);
    }
    let mut next = end.min(s.end);
    // Un titre qui s'éteint de lui-même n'a pas besoin de place pour son fondu.
    let abrupt = s.end - s.loud < fade * 0.5;
    if fade <= 0.05 || !abrupt || s.end - next >= fade {
        return (next, fade);
    }
    if item.kind == ItemKind::Song {
        // Juste de quoi enchaîner sans blanc quand Next tombe sur la fin du son.
        next = next.min(s.end - 0.15);
    }
    // Le point Next est un choix : c'est le fondu qui raccourcit.
    (next, (s.end - next).max(0.15))
}

/// Position de départ, selon les boutons Refrain et Passer l'Intro.
fn start_of(item: &PlaylistItem, refrain: bool, skip_intro: bool) -> f64 {
    let m = &item.marks;
    if item.chorus(refrain) {
        m.refrain_in
    } else if skip_intro && m.intro > m.start && item.kind != ItemKind::Bed {
        m.intro
    } else {
        m.start
    }
}

/// Cet objet joue-t-il un fichier ?
pub fn needs_file(kind: ItemKind) -> bool {
    matches!(
        kind,
        ItemKind::Song | ItemKind::File | ItemKind::Overlay | ItemKind::Jingle | ItemKind::Spot | ItemKind::VoiceTrack | ItemKind::VoiceIntro | ItemKind::VoiceOutro | ItemKind::Bed
    )
}

/// Ouvre le son d'un objet qui va passer. Faux : le fichier existe mais rien ne peut en être lu (vide, coupé, abîmé).
/// Un point Next absent ou placé avant le Début est ramené à la fin du fichier.
fn readable(audio: &Audio, item: &mut PlaylistItem, media: &mut Option<Media>) -> bool {
    let Some(m) = media.as_mut().filter(|_| audio.available()) else { return true };
    if m.src.is_none() {
        m.src = crate::audio::open_at(&m.path, (item.kind == ItemKind::Bed).then(|| item.loop_back()), item.marks.start);
    }
    if m.src.is_some() && item.kind != ItemKind::Bed && item.marks.end <= item.marks.start + 0.01 {
        if let Some(d) = crate::audio::quick_duration(&m.path).filter(|d| *d > item.marks.start + 0.01) {
            item.marks.end = d;
        }
    }
    m.src.is_some()
}

/// Objets gardés prêts : de quoi enchaîner un tapis, une voix, sa chanson et la suivante.
const READY: usize = 4;

impl Engine {
    pub fn new() -> Self {
        Engine {
            mode: Mode::Manual,
            decks: vec![],
            paused: false,
            skip_intro: false,
            loop_intro: false,
            ignore_mix_end: false,
            refrain: false,
            repeat: false,
            block: false,
            current_playlist: String::new(),
            coming: vec![],
            requests: vec![],
            rng: Rng::seeded(),
            picker: Default::default(),
            last_ads: HashMap::new(),
            nonstop_playlist: None,
            nonstop_name: String::new(),
            on_loop: false,
            held: HashMap::new(),
            last_turn: None,
            level: 0.0,
            cart_level: 0.0,
            preload: Preloader::new(),
            prev: Near::default(),
            after_jingle: false,
            next_live: None,
            jump: false,
            other_sound: Instant::now(),
            event_points: HashMap::new(),
            forced_events: Vec::new(),
            stretch: None,
            fit_last: false,
            missed: vec![],
            chain: HashMap::new(),
            chain_on: None,
            news_at: None,
            news_told: Default::default(),
            cut_now: false,
            in_turn: 0,
            forced_blocks: HashMap::new(),
            live_talk: false,
            vol_voice: None,
            vol_bed: None,
            vol_now: None,
            last_tick: None,
            stopping: false,
            over_line: Default::default(),
            over_now: None,
            refrain_was: false,
            refrain_past: None,
            intro_heard: None,
            trimmed: vec![],
            together: vec![],
            just_here: false,
            seen: None,
            hour_again: false,
            lost_loop: None,
            lost_ids: HashMap::new(),
            lost_check: None,
            lost_found: None,
        }
    }

    /// Ouvre d'avance le flux qui passe juste après, pour qu'il parte sans blanc.
    fn prepare_live(&mut self, db: &Database, audio: &Audio) {
        let next = db.queue.iter().find(|i| !matches!(i.kind, ItemKind::Command | ItemKind::SequenceMarker));
        let Some(it) = next.filter(|i| i.kind == ItemKind::Stream && audio.available()) else {
            self.next_live = None;
            return;
        };
        let sheet = db.stream_of(it);
        let url = sheet.map_or(it.path.as_str(), |s| s.url.as_str()).trim();
        let signal = sheet.map_or("", |s| s.dtmf_stop.as_str());
        if let Some((_, l)) = &self.next_live {
            l.stop_signal(signal);
        }
        if url.is_empty() || self.next_live.as_ref().is_some_and(|(uid, l)| *uid == it.uid && l.url == url) {
            return;
        }
        let l = LiveStream::open(url, &db.webcast.ffmpeg);
        l.stop_signal(signal);
        self.next_live = Some((it.uid, l));
    }

    /// Prépare les prochains objets de la playlist.
    fn prepare(&mut self, db: &Database) {
        let (refrain, skip_intro) = (self.refrain, self.skip_intro);
        let own = |i: &PlaylistItem| needs_file(i.kind) && !i.path.trim().is_empty();
        let next = db.queue.iter().filter(|i| own(i) || crate::random_file::picks(i).next().is_some()).take(40);
        let points = &self.event_points;
        self.preload.plan(
            next.flat_map(|i| {
                let chosen = crate::random_file::picks(i).map(|p| Want { path: p.into(), start: chosen_item(db, points, p, 0.0).marks.start, back: None }).collect::<Vec<_>>();
                let carpet = (i.fit && !i.carpet.is_empty()).then(|| Want { path: i.carpet.clone(), start: 0.0, back: Some(db.loop_point(&i.carpet)) });
                own(i).then(|| Want { path: i.path.clone(), start: start_of(i, refrain, skip_intro), back: (i.kind == ItemKind::Bed).then(|| i.loop_back()) }).into_iter().chain(carpet).chain(chosen)
            }),
            READY,
            || db.settings.music_folders.iter().chain(Some(&db.settings.voice_folder).filter(|f| !f.is_empty())).cloned().collect(),
        );
    }

    /// Retrouve le fichier d'un objet, préparé d'avance si possible. `None` : introuvable.
    fn fetch(&mut self, db: &mut Database, item: &mut PlaylistItem) -> Option<Media> {
        if item.path.trim().is_empty() {
            return None;
        }
        let want = Want { path: item.path.clone(), start: item.marks.start, back: (item.kind == ItemKind::Bed).then(|| item.loop_back()) };
        let taken = self.preload.take(&want);
        let known = db.settings.music_folders.len();
        let media = match taken {
            Taken::Ready(m) => {
                touch_folder(&mut db.settings, &m.path);
                Some(m)
            }
            // Déjà cherché partout : seul son emplacement d'origine est revérifié.
            Taken::Missing if !crate::files::exists(&item.path) => None,
            _ => {
                let path = resolve_audio_path(&mut db.settings, &item.path);
                crate::files::exists(&path).then(|| Media { scan: self.preload.scan(&path), src: None, path })
            }
        };
        if db.settings.music_folders.len() != known {
            crate::audio::set_search_dirs(db.settings.music_folders.clone());
        }
        if let Some(m) = &media {
            item.path = m.path.clone();
        }
        media
    }

    /// Un enchaînement est-il en cours ou tout proche ? Rien de long ne doit alors bloquer la boucle.
    pub fn transition_near(&self) -> bool {
        self.decks.iter().any(|d| d.fade.is_some() || d.role == Role::Tail) || (self.current().is_some_and(|d| !d.item.open_ended()) && !self.paused && self.time_to_next() < 5.0)
    }

    /// Points calculés pendant que l'objet passe déjà : son Next suit, s'il est encore devant.
    pub fn set_points(&mut self, which: impl Fn(&PlaylistItem) -> bool, old: &Marks, new: &Marks, fade: f64) {
        for d in self.decks.iter_mut().filter(|d| d.current && d.role == Role::Main && which(&d.item)) {
            let free = !d.triggered_next && !d.next_reached && d.fade.is_none() && (d.ends_at - d.end()).abs() < 0.01;
            if free && crate::csv_io::same_marks(&d.item.marks, old) && new.end > d.pos() + 0.5 {
                d.item.marks.end = new.end;
                d.item.fade_out = fade;
                d.ends_at = d.end();
            }
        }
    }

    pub fn current(&self) -> Option<&Deck> {
        self.decks.iter().find(|d| d.current)
    }

    pub fn has_nonstop(&self) -> bool {
        self.nonstop_playlist.is_some()
    }

    /// Playlist en boucle active : celle qui revient quand la file se vide.
    pub fn looping(&self) -> Option<&SavedPlaylist> {
        self.nonstop_playlist.as_ref()
    }

    /// Une playlist en boucle est-elle en train de passer ? `looping` ne suffit pas : la boucle y reste pendant qu'une autre
    /// playlist, chargée par-dessus, passe à sa place.
    pub fn loop_on_air(&self) -> bool {
        self.on_loop && self.is_playing()
    }

    /// Cet événement a-t-il le droit de partir maintenant ?
    fn permits(&self, e: &Event) -> bool {
        !e.loop_only || self.loop_on_air()
    }

    /// Dit pourquoi un événement réservé aux playlists en boucle n'est pas parti.
    pub fn held_back(&mut self, e: &Event) {
        crate::logger::log("SCHEDULE", &format!("Événement « {} » sauté : aucune playlist en boucle à l'antenne", e.full_name()));
        self.requests.push(Request::Message(tf!("Événement « {} » sauté : aucune playlist en boucle à l'antenne", e.full_name())));
    }

    /// Même règle pour un événement déclenché par un autre. Faux : il est sauté.
    pub fn permits_or_tells(&mut self, e: &Event) -> bool {
        let ok = self.permits(e);
        if !ok {
            self.held_back(e);
        }
        ok
    }

    pub fn is_playing(&self) -> bool {
        self.decks.iter().any(|d| d.current)
    }

    /// Instant (en secondes à partir de maintenant) où l'objet suivant démarrera.
    pub fn time_to_next(&self) -> f64 {
        self.time_to(&[])
    }

    /// Même chose en tenant compte de ce qui suit : une voix part à l'Outro, une chanson sous la fin d'une voix.
    pub fn time_to(&self, queue: &[PlaylistItem]) -> f64 {
        match self.current() {
            // Fin inconnue : la suite peut partir à tout moment.
            Some(d) if d.item.open_ended() => 0.0,
            Some(d) => {
                let tp = self.trigger_point(d, crate::voice_track::ahead(Some(&d.item), queue));
                (tp - d.pos()).max(0.0) / d.item.speed + d.delay_until.map(|u| u.saturating_duration_since(Instant::now()).as_secs_f64()).unwrap_or(0.0)
            }
            None => 0.0,
        }
    }

    /// Le refrain de cette chanson était déjà passé quand « Refrain » a été enclenché : il ne vaut que pour les suivantes.
    fn refrain_gone(&self, d: &Deck) -> bool {
        let past = d.pos() >= d.item.marks.refrain_out;
        past && (self.refrain_past == Some(d.item.uid) || !self.refrain_was)
    }

    fn trigger_point(&self, d: &Deck, next_item: Option<&PlaylistItem>) -> f64 {
        if d.role == Role::Bed && d.item.marks.intro > d.item.marks.start {
            return d.item.marks.intro;
        }
        if d.item.open_ended() {
            return f64::INFINITY;
        }
        // Elle se répète d'abord : la voix qui l'attend ne part pas à son Outro.
        let next_item = if self.repeat && d.item.kind == ItemKind::Song { Some(&d.item) } else { next_item };
        if self.refrain && d.item.kind == ItemKind::Song && d.item.marks.refrain_out > d.item.marks.refrain_in && !self.refrain_gone(d) {
            return d.item.marks.refrain_out;
        }
        if self.ignore_mix_end && !d.item.refrain {
            return d.end();
        }
        if d.item.nothing_after {
            return d.item.marks.end;
        }
        if crate::voice_track::auto(&d.item) {
            // Une chanson qui saute son intro n'en laisse pas à la voix.
            let next = next_item.filter(|n| start_of(n, self.refrain, self.skip_intro) == n.marks.start);
            return d.item.marks.start + crate::voice_track::lead(&d.item, crate::voice_track::intro_of(next));
        }
        if matches!(next_item.map(|n| n.kind), Some(ItemKind::VoiceTrack | ItemKind::VoiceOutro)) {
            return d.item.voice_point();
        }
        d.item.mix_point()
    }

    // ------------------------------------------------------------ commandes

    pub fn set_mode(&mut self, m: Mode) {
        self.mode = m;
        self.chain_on = None;
        if m != Mode::Manual && self.paused {
            self.toggle_pause();
        }
    }

    pub fn toggle_pause(&mut self) {
        self.paused = !self.paused;
        for d in self.decks.iter_mut() {
            if matches!(d.role, Role::Cart | Role::Preview) {
                continue;
            }
            if self.paused {
                d.pause()
            } else {
                d.resume()
            }
        }
    }

    /// STOP : arrête l'objet en cours (fondu de sortie configuré) et passe en mode manuel.
    pub fn stop(&mut self, db: &mut Database) {
        // Ce qui a été changé au démarrage d'un objet est rétabli même s'il est interrompu.
        let acts: Vec<Command> = self.decks.iter_mut().flat_map(Deck::end_actions).collect();
        self.stopping = true;
        self.run_actions(db, &acts);
        self.stopping = false;
        self.mode = Mode::Manual;
        self.chain_on = None;
        self.over_line.clear();
        if let Some(d) = self.decks.iter().find(|d| d.current) {
            push_history(db, &d.item, d.started_wall);
        }
        self.decks.retain(|d| d.role != Role::Voice || !d.waiting());
        let fade = db.settings.default_fade;
        let has_current = self.decks.iter().any(|d| d.current);
        if !self.paused && fade > 0.05 && has_current {
            for d in self.decks.iter_mut() {
                if !matches!(d.role, Role::Cart | Role::Preview) {
                    d.current = false;
                    d.role = Role::Tail;
                    d.start_fade(fade);
                }
            }
        } else {
            self.decks.retain(|d| matches!(d.role, Role::Cart | Role::Preview));
        }
        self.paused = false;
    }

    /// Y a-t-il de quoi enchaîner ? Un repère, un commentaire ou un fichier absent ne donnent aucun son.
    fn has_next(&self, db: &Database) -> bool {
        let mut disk = DISK_CHECKS;
        // Une action de fin peut encore remplir la file.
        self.decks.iter().any(|d| d.current && !d.ended && !d.item.on_end.is_empty())
            || db.queue.iter().any(|i| match i.kind {
                ItemKind::SequenceMarker | ItemKind::Comment => false,
                k if needs_file(k) => i.undecided() || file_present(&i.path, &mut disk) || crate::files::exists(&i.path),
                _ => true,
            })
    }

    /// SUIVANT : éteint l'objet en cours avec le fondu par défaut des réglages, et lance le suivant.
    pub fn next(&mut self, db: &mut Database, audio: &Audio) {
        // Rien à lancer : ce qui passe continue, plutôt qu'un blanc à l'antenne.
        if self.is_playing() && !self.has_next(db) {
            self.requests.push(Request::Message(t!("Rien à diffuser ensuite : l'objet en cours continue").into()));
            return;
        }
        // Un son en pause ne revient pas le temps d'un long fondu.
        let long = if self.paused || db.settings.default_fade <= 0.05 { 0.4 } else { db.settings.default_fade };
        if self.paused {
            self.toggle_pause();
        }
        // Ce qui passait, avec sa fin d'avant le fondu.
        let was = self.decks.iter().find(|d| d.current && d.fade.is_none()).map(|d| (d.item.uid, d.started_wall, d.ends_at));
        for d in self.decks.iter_mut() {
            if d.role == Role::Voice {
                // Une voix ne traîne pas sur ce qui suit.
                d.start_fade(0.4);
            } else if d.current || d.role == Role::Tail {
                d.start_fade(long);
            }
        }
        self.trigger_next(db, audio, true);
        // Rien n'a pris sa place (fichier illisible, objet éliminé, action seule) : il continue, plutôt qu'un blanc.
        let Some((uid, at, end)) = was else { return };
        if let Some(d) = self.decks.iter_mut().find(|d| d.current && d.item.uid == uid && d.started_wall == at) {
            (d.fade, d.ends_at, d.triggered_next) = (None, end, false);
            self.requests.push(Request::Message(t!("Rien à diffuser ensuite : l'objet en cours continue").into()));
        }
    }

    /// Joue une cartouche. Faux si son fichier est illisible.
    pub fn play_cart(&mut self, audio: &Audio, c: &Cart, ram: Option<Arc<Ram>>) -> bool {
        let to = if c.cut() { c.end } else { f64::INFINITY };
        let item = PlaylistItem {
            uid: c.id,
            kind: ItemKind::Jingle,
            title: c.name.clone(),
            marks: Marks { start: c.start, end: if c.cut() { c.end } else { c.duration.max(c.start + 0.5) }, ..Default::default() },
            fade_out: if c.cut() { c.fade_out } else { 0.0 },
            volume: c.volume,
            lufs: c.lufs,
            peak: c.peak,
            ..Default::default()
        };
        // Sans chemin : le son est branché juste après.
        let mut d = Deck::new(item, Role::Cart, audio, c.start, 0.0);
        d.sink = audio.play_cart(&c.path, c.start, to, c.looped, ram, &d.quiet);
        d.run_since = Some(Instant::now());
        d.item.path = c.path.clone();
        d.cart_stop = c.stop_at();
        if c.looped {
            d.lap = Some(c.length());
            d.ends_at = f64::INFINITY;
        } else if !c.cut() {
            // La durée affichée peut être inexacte : c'est le son qui dit quand il est fini.
            d.ends_at = f64::INFINITY;
        }
        if d.sink.is_none() {
            if audio.available() {
                return false;
            }
            d.ends_at = d.item.marks.end;
        }
        self.decks.push(d);
        true
    }

    /// Lecture en cours d'une cartouche. Celle qui s'éteint ne compte plus.
    pub fn cart_deck(&self, id: u64) -> Option<&Deck> {
        self.decks.iter().rev().find(|d| d.role == Role::Cart && d.item.uid == id && !d.fading())
    }

    /// Appui sur une cartouche : la lance, ou l'arrête, la suspend, la reprend selon la banque.
    /// Faux si son fichier est illisible.
    pub fn press_cart(&mut self, audio: &Audio, c: &Cart, overlap: bool, again: Again, ram: Option<Arc<Ram>>) -> bool {
        let id = c.id;
        let on = |d: &&mut Deck| d.role == Role::Cart && d.item.uid == id && d.fade.is_none();
        if let Some(d) = self.decks.iter_mut().find(on) {
            if d.held() {
                d.resume();
            } else {
                match again {
                    Again::Stop => {
                        d.start_fade(CART_FADE);
                        return true;
                    }
                    Again::Pause => {
                        d.pause();
                        return true;
                    }
                    Again::Restart => {
                        d.start_fade(0.05);
                        if !self.play_cart(audio, c, ram) {
                            return false;
                        }
                    }
                }
            }
        } else if !self.play_cart(audio, c, ram) {
            return false;
        }
        if !overlap {
            // Les autres s'éteignent, celles en pause aussi.
            self.stop_carts(Some(id));
        }
        true
    }

    /// Réglages changés pendant la lecture. Une boucle qu'on retire va au bout de son tour ; une boucle qu'on ajoute
    /// commence à la fin de ce passage. Les points d'une boucle en cours, eux, valent pour le prochain appui.
    pub fn cart_changed(&mut self, c: &Cart) {
        for d in self.decks.iter_mut().filter(|d| d.role == Role::Cart && d.item.uid == c.id) {
            d.item.volume = c.volume;
            if d.fade.is_some() {
                continue;
            }
            // Lancée avant que sa durée soit mesurée : le tour se connaît maintenant.
            if d.lap.is_some_and(|l| l <= 0.05) && c.length() > 0.05 {
                d.lap = Some(c.length());
                d.cart_stop = c.stop_at();
            }
            match (d.lap, c.looped) {
                (Some(_), true) => d.ends_at = f64::INFINITY,
                (Some(l), false) if !d.ends_at.is_finite() && l > 0.05 => d.ends_at = d.pos0 + (((d.pos() - d.pos0) / l).floor() + 1.0) * l - 0.03,
                (Some(_), false) => {}
                (None, on) => {
                    d.redo = on.then(|| Box::new(c.clone()));
                    d.item.fade_out = if c.cut() && !on { c.fade_out } else { 0.0 };
                    d.ends_at = if c.cut() { c.end } else { f64::INFINITY };
                    d.item.marks.end = if c.cut() { c.end } else { c.duration.max(c.start + 0.5) };
                    d.cart_stop = c.stop_at();
                }
            }
        }
    }

    /// Éteint une seule cartouche.
    pub fn stop_cart(&mut self, id: u64) {
        let it = |d: &Deck| d.role == Role::Cart && d.item.uid == id;
        self.decks.retain(|d| !(it(d) && d.held()));
        self.decks.iter_mut().filter(|d| it(d) && d.fade.is_none()).for_each(|d| d.start_fade(CART_FADE));
    }

    /// Éteint les cartouches, sauf `keep`.
    pub fn stop_carts(&mut self, keep: Option<u64>) {
        let other = |d: &Deck| d.role == Role::Cart && Some(d.item.uid) != keep;
        self.decks.retain(|d| !(other(d) && d.held()));
        self.decks.iter_mut().filter(|d| other(d)).for_each(|d| d.start_fade(CART_FADE));
    }

    /// Se déplace dans l'objet en cours. La voix qui attend sur son intro suit, pour finir au même point ; elle est
    /// annulée si le saut ne lui laisse plus la place.
    pub fn jump_current(&mut self, db: &mut Database, audio: &Audio, pos: f64) {
        let Some(d) = self.decks.iter_mut().find(|d| d.current) else { return };
        let from = d.pos();
        d.seek(audio, pos);
        let moved = (d.pos() - from) / d.item.speed.max(0.01);
        if d.role != Role::Main {
            return;
        }
        let (mut acts, mut lost) = (vec![], vec![]);
        for v in self.decks.iter_mut().filter(|v| v.role == Role::Voice) {
            let Some(due) = v.delay_until else { continue };
            let now = v.delay_held.unwrap_or_else(Instant::now);
            let left = due.saturating_duration_since(now).as_secs_f64() - moved;
            if left < -0.05 {
                acts.extend(v.end_actions());
                lost.push((v.item.uid, v.item.title.clone()));
            } else {
                v.delay_until = Some(now + Duration::from_secs_f64(left.max(0.0)));
            }
        }
        self.decks.retain(|v| !(v.role == Role::Voice && v.waiting() && lost.iter().any(|l| l.0 == v.item.uid)));
        for (_, title) in lost {
            let t = tf!("Voix « {title} » annulée : plus assez de place avant le chant");
            crate::logger::log("VOICE", &t);
            self.requests.push(Request::Message(t));
        }
        self.run_actions(db, &acts);
    }

    // ------------------------------------------------------------ boucle

    pub fn tick(&mut self, db: &mut Database, audio: &Audio, peaks: &dyn Fn(&PlaylistItem, f64) -> f32) {
        self.advance(db, audio, peaks);
        self.follow_list();
    }

    /// « Playlist actuelle » change quand la première ligne d'une autre liste passe à l'antenne.
    fn follow_list(&mut self) {
        let Some((uid, in_loop)) = self.current().map(|d| (d.item.uid, d.item.in_loop)) else { return };
        // Publicité, événement, jingle ajouté : la liste en cours reste la même.
        self.on_loop = in_loop.unwrap_or(self.on_loop);
        if let Some(k) = self.coming.iter().position(|c| c.1.contains(&uid)) {
            self.current_playlist = self.coming.drain(..=k).next_back().unwrap_or_default().0;
        }
    }

    /// `items` vont entrer dans la file sous le nom `name`, affiché seulement quand l'un d'eux passe.
    /// `first` : ils passent avant ce qui attend déjà.
    pub fn announce(&mut self, queue: &[PlaylistItem], name: &str, items: &[PlaylistItem], first: bool) {
        if queue.is_empty() && self.current().is_none() {
            self.name_now(name.into());
            return;
        }
        let uids: Vec<u64> = items.iter().map(|i| i.uid).collect();
        if first {
            self.coming.insert(0, (name.into(), uids));
            return;
        }
        match self.coming.last_mut() {
            Some(c) if c.0 == name => c.1.extend(uids),
            None if self.current_playlist == name => {}
            _ => self.coming.push((name.into(), uids)),
        }
    }

    fn name_now(&mut self, name: String) {
        self.coming.clear();
        self.current_playlist = name;
    }

    fn advance(&mut self, db: &mut Database, audio: &Audio, peaks: &dyn Fn(&PlaylistItem, f64) -> f32) {
        if self.refrain != self.refrain_was {
            let past = |d: &&Deck| self.refrain && d.pos() >= d.item.marks.refrain_out;
            self.refrain_past = self.current().filter(past).map(|d| d.item.uid);
            self.refrain_was = self.refrain;
        }
        let st = db.settings.clone();
        let master = st.master_volume as f32 / 100.0;
        let now = Instant::now();
        let want = (self.vol_voice.unwrap_or(100) as f64 / 100.0, self.bed_volume(&st) as f64 / 100.0);
        // Temps réellement écoulé : une fenêtre réduite ou un bureau à distance donnent bien moins de 60 images par seconde.
        let dt = self.last_tick.replace(now).map_or(1.0 / 60.0, |t| (now - t).as_secs_f64().min(0.5));
        let step = dt / st.bg_fade.max(0.05);
        let near = |a: f64, b: f64| a + (b - a).clamp(-step, step);
        let (voice, bg) = self.vol_now.map_or(want, |v| (near(v.0, want.0), near(v.1, want.1)));
        self.vol_now = Some((voice, bg));
        let waiting = self.decks.iter().any(|d| d.current && d.until.is_some());
        for d in self.decks.iter_mut() {
            // L'heure fait foi, même après une pause.
            if let Some(u) = d.until {
                d.ends_at = d.pos() + (u - crate::ntp::now()).as_seconds_f64().max(0.0);
                d.item.marks.end = d.ends_at;
            }
            if d.full && !waiting && d.fade.is_none() {
                d.start_fade(st.bg_fade.max(0.6));
            }
        }

        // démarrage des objets différés (voice intro)
        for d in self.decks.iter_mut() {
            if let Some(u) = d.delay_until {
                if now >= u && !self.paused {
                    d.activate(audio);
                }
            }
        }
        self.picker.tick(db);
        self.news_tick(db);
        self.prepare(db);
        self.prepare_live(db, audio);
        if std::mem::take(&mut self.jump) {
            self.trigger_next(db, audio, true);
        }
        self.drop_double_jingles(db);
        for d in self.decks.iter_mut() {
            d.fit_next();
            // « Refrain » a choisi la fin de cette chanson, ou c'est un extrait : elle n'ira pas plus loin.
            let chorus = d.item.refrain || self.trimmed.iter().any(|(uid, m)| *uid == d.item.uid && (m.end - d.item.marks.end).abs() > 0.01 && d.item.marks.end == m.refrain_out);
            d.ignore_next(self.ignore_mix_end && !chorus);
            // Bouton « Refrain » enclenché pendant la chanson : ses points sont restés entiers, mais elle s'arrête là aussi.
            let (m, past) = (&d.item.marks, d.pos() >= d.item.marks.refrain_out);
            let button = self.refrain && d.item.kind == ItemKind::Song && m.refrain_out > m.refrain_in && !(past && self.refrain_past == Some(d.item.uid));
            d.chorus = chorus || button;
            if let Some(why) = d.follow_live(self.paused) {
                let t = tf!("Stream « {} » terminé : {why}", d.item.title);
                crate::logger::log("STREAM", &t);
                self.requests.push(Request::Message(t));
            }
        }
        let voice_active = self.decks.iter().any(Deck::talking) || self.live_talk;
        let mut level = 0f32;
        let mut cart_level = 0f32;
        for d in self.decks.iter_mut() {
            // Un fond sonore avec point d'intro reste à plein volume jusqu'à ce point, puis baisse au volume de fond.
            if d.role == Role::Bed && !d.bed_intro_done && d.pos() >= d.item.marks.intro {
                d.bed_intro_done = true;
            }
            // baisse du fond sonore pendant la voix
            // Une chanson qui finit reste baissée après la voix : elle ne remonte pas sur la suivante.
            let stays = d.role == Role::Tail && d.duck_t > 0.0;
            let duck_target = if d.role == Role::Bed {
                if d.bed_intro_done || (d.full && voice_active) || self.live_talk { 1.0 } else { 0.0 }
            } else if (voice_active || stays) && !matches!(d.role, Role::Voice | Role::Cart | Role::Preview) {
                1.0
            } else {
                0.0
            };
            if d.duck_t < duck_target {
                d.duck_t = (d.duck_t + step).min(1.0);
            } else if d.duck_t > duck_target {
                d.duck_t = (d.duck_t - step).max(0.0);
            }
            // Un tapis (Bed) reste au volume de fond configuré (bg_volume) une fois son éventuelle intro passée.
            let rise = if d.filler.is_some() { ((d.pos() - d.pos0) / st.bg_fade.max(0.05)).clamp(0.0, 1.0) } else { 1.0 };
            let duck_gain = if d.role == Role::Bed {
                (bg + (1.0 - bg) * st.duck_curve.gain(d.duck_t)) * rise
            } else {
                bg + (1.0 - bg) * st.duck_curve.gain(d.duck_t)
            };
            let fade_in_g = crate::model::fade_in_gain(d.pos() - d.item.marks.start, d.item.marks.fade_in);
            let fade_out_g = match d.fade {
                Some((p0, dur)) => st.fade_curve.gain((d.pos() - p0) / dur),
                None => 1.0,
            };
            let fade_gain = fade_out_g * fade_in_g;
            let norm = if db.settings.normalize_enabled {
                crate::loudness::compute_gain(db.settings.normalize_lufs, d.item.lufs, d.item.peak) as f64
            } else {
                1.0
            };
            // Sonie connue pendant le passage : le volume y glisse, 3 dB par seconde, au lieu de sauter.
            let norm = match d.norm.filter(|_| d.pos() > d.pos0 + 0.1) {
                Some(was) => norm.clamp(was * 10f64.powf(-3.0 * dt / 20.0), was * 10f64.powf(3.0 * dt / 20.0)),
                None => norm,
            };
            d.norm = Some(norm);
            let seek_gain = match d.seek_fade {
                Some(t0) => {
                    let p = (t0.elapsed().as_secs_f64() / 0.04).clamp(0.0, 1.0);
                    if p >= 1.0 {
                        d.seek_fade = None;
                    }
                    p
                }
                None => 1.0,
            };
            let vol = master as f64 * d.item.volume as f64 / 100.0 * norm * duck_gain * fade_gain * seek_gain * if d.role == Role::Voice { voice } else { 1.0 };
            let prev_sink_vol = d.sink.as_ref().map(|s| s.volume()).unwrap_or(-1.0);
            if let Some(s) = &d.sink {
                s.set_volume(vol as f32);
            }
            let in_fade_in = d.item.marks.fade_in > 0.05 && (d.pos() - d.item.marks.start) < d.item.marks.fade_in + 0.25;
            let in_duck = d.duck_t > 0.001 && d.duck_t < 0.999;
            let jump_up = d.diag_vol >= 0.0 && d.fade.is_some() && vol > d.diag_vol + 0.04;
            let diag_due = d.diag_at.is_none_or(|t| t.elapsed() >= Duration::from_millis(120));
            if crate::logger::diag() && (jump_up || ((d.fade.is_some() || in_fade_in || in_duck) && diag_due)) {
                d.diag_at = Some(now);
                crate::logger::log(
                    "AUDIO_DIAG",
                    &format!(
                        "VOL{} {:?} cur={} « {} » pos={:.2} voice={} duck_t={:.2} duck_g={:.3} fade_out_g={:.3} fade_in_g={:.3} seek_g={:.3} norm={:.3} prev_sv={prev_sink_vol:.3} -> vol={vol:.3} out={} preview={} cart={}",
                        if jump_up { " JUMP!" } else { "" },
                        d.role,
                        d.current,
                        d.item.title,
                        d.pos(),
                        voice_active,
                        d.duck_t,
                        duck_gain,
                        fade_out_g,
                        fade_in_g,
                        seek_gain,
                        norm,
                        st.output_device,
                        st.preview_device,
                        st.cart_device,
                    ),
                );
            }
            d.diag_vol = vol;
            if !d.waiting() && !matches!(d.role, Role::Preview) {
                let l = d.live.as_ref().map_or_else(|| peaks(&d.item, d.heard_at()), LiveStream::level) * vol as f32;
                if d.role == Role::Cart {
                    cart_level = cart_level.max(l);
                } else {
                    level = level.max(l);
                }
            }
        }
        self.cart_level = cart_level;
        if st.cart_device == st.output_device {
            level = level.max(cart_level);
        }
        self.level = if self.paused { 0.0 } else { level };

        // Boucle Intro
        if self.loop_intro {
            if let Some(d) = self.decks.iter_mut().find(|d| d.current && d.role != Role::Bed && d.item.marks.intro > d.item.marks.start) {
                let past = d.pos() - d.item.marks.intro;
                if past < 0.0 {
                    self.intro_heard = Some(d.item.uid);
                } else if self.intro_heard == Some(d.item.uid) {
                    // Une chanson déjà dans son couplet, ou avancée à la main, continue : la boucle vaut pour les suivantes.
                    if past < 1.0 {
                        let s = d.item.marks.start;
                        d.seek(audio, s);
                    } else {
                        self.intro_heard = None;
                    }
                }
            }
        } else {
            self.intro_heard = None;
        }

        // Point Next : l'objet en cours entame son fondu au lieu d'être retiré net. Sans cela il
        // disparaîtrait ci-dessous avant que `trigger_next` ait pu lancer le fondu.
        let mut acts = vec![];
        for d in self.decks.iter_mut() {
            if d.role == Role::Cart {
                if d.lap.is_none() && d.fade.is_none() && d.item.fade_out > 0.05 && d.ends_at.is_finite() && d.pos() >= d.ends_at {
                    d.start_fade(d.item.fade_out);
                }
                continue;
            }
            // Une voix va elle aussi au bout de son fichier : après Next restent la dernière syllabe
            // et la respiration. Sans son à jouer, elle s'arrête à Next.
            if d.role == Role::Voice {
                if !d.waiting() && d.fade.is_none() && d.sink.is_some() && d.item.mix != MixMode::NoMix && d.pos() >= d.ends_at {
                    if d.item.fade_out > 0.05 {
                        d.start_fade(d.item.fade_out);
                    } else {
                        d.ends_at = f64::INFINITY;
                    }
                }
                continue;
            }
            if !d.current || d.waiting() || d.fade.is_some() || !d.fades_at_next() || d.pos() < d.ends_at {
                continue;
            }
            let f = d.fade_len(st.default_fade);
            if f > 0.05 {
                crate::logger::log("FADE", &format!("Point Next : fade out ({f:.2}s) sur « {} » à pos={:.2}", d.item.title, d.pos()));
                d.start_fade(f);
            } else if d.sink.is_some() {
                // Sans fondu défini : le titre continue à plein volume jusqu'à la fin réelle du fichier.
                // Fichier illisible : aucune fin de son à attendre, il s'arrête à Next.
                d.ends_at = f64::INFINITY;
            }
            // Déjà atteint avant un retour en arrière : la répétition est déjà dans la file.
            d.next_reached = true;
            acts.extend(d.end_actions());
            if self.repeat {
                d.again(db, &self.trimmed);
            }
        }

        self.fill_voice_gap(&st, &db.queue, audio);

        // fins d'objets
        let mut finished_current = false;
        let mut i = 0;
        let mut redo = vec![];
        while i < self.decks.len() {
            let d = &self.decks[i];
            let real_done = d.sink.as_ref().map(|s| s.empty()).unwrap_or(false) && d.pos() > d.pos0 + 0.5f64.min((d.item.marks.end - d.pos0).max(0.05) * 0.9);
            let done = !d.waiting() && (d.pos() >= d.ends_at || real_done);
            if done {
                let mut d = self.decks.remove(i);
                redo.extend(d.redo.take().filter(|_| d.fade.is_none()));
                acts.extend(d.end_actions());
                if d.current {
                    finished_current = true;
                    if self.repeat {
                        d.again(db, &self.trimmed);
                    }
                }
                if matches!(d.role, Role::Main | Role::Voice | Role::Tail | Role::Overlay) && d.current {
                    push_history(db, &d.item, d.started_wall);
                }
            } else {
                i += 1;
            }
        }
        let _ = finished_current;
        for c in redo {
            self.play_cart(audio, &c, None);
        }
        self.run_actions(db, &acts);
        if self.watch_silence(&st, !db.queue.is_empty(), audio) {
            self.next(db, audio);
            return;
        }

        self.over_next(db, audio);
        // Même en manuel ou en pause : une ligne ajoutée ou retirée change la vitesse à prévoir.
        self.plan_stretch(db, false);
        if std::mem::take(&mut self.fit_last) {
            self.fit_last_song(db);
        }
        let manual = self.mode == Mode::Manual;
        if self.paused || (manual && !self.chained(db)) {
            return;
        }

        // Playlist en rotation (nonstop) : dès qu'il ne reste plus que 2 fichiers dans la file,
        // on régénère toute la rotation à la suite de ces fichiers restants.
        if let Some(loop_pl) = self.nonstop_playlist.clone().filter(|_| !manual) {
            let threshold = if loop_pl.items.len() > 2 { 2 } else { 0 };
            // Une boucle dont rien n'est jouable se vide aussitôt : ne pas la refaire à chaque image.
            let rest = self.last_turn.is_none_or(|t| t.elapsed().as_secs() >= 2);
            if rest && !loop_pl.items.is_empty() && db.queue.len() <= threshold {
                // Le tour précédent s'est vidé aussitôt sans rien donner : aucun de ses fichiers n'est lisible.
                let barren = db.queue.is_empty() && self.current().is_none() && self.last_turn.is_some_and(|t| t.elapsed().as_secs() < 6);
                self.last_turn = Some(Instant::now());
                if barren {
                    self.park_loop(loop_pl);
                } else {
                    self.append_nonstop_rotation(db, &loop_pl);
                }
            }
        }
        if !manual {
            self.find_loop(db);
        }

        // déclenchement du suivant au point de mix (Outro uniquement pour un VoiceTrack/VoiceOutro, sinon Next)
        let next_item = crate::voice_track::ahead(self.current().map(|d| &d.item), &db.queue);
        let need = match self.decks.iter().find(|d| d.current) {
            Some(d) => !d.triggered_next && !d.waiting() && d.pos() >= self.trigger_point(d, next_item),
            None => true,
        };
        if need {
            if !db.queue.is_empty() {
                self.trigger_next(db, audio, false);
            } else if self.current().is_none() {
                // en attente d'objets ou d'événements programmés
            }
        }
    }

    /// Traite tout de suite ce qui sépare une voix de la chanson qu'elle annonce et n'occupe pas l'antenne.
    fn clear_way(&mut self, db: &mut Database) {
        let light = |i: &PlaylistItem| matches!(i.kind, ItemKind::Command | ItemKind::Comment | ItemKind::SequenceMarker | ItemKind::Bed);
        let n = db.queue.iter().take_while(|i| light(i)).count();
        if n == 0 || db.queue.get(n).is_none_or(|i| i.kind != ItemKind::Song) {
            return;
        }
        for it in db.queue.drain(..n).collect::<Vec<_>>() {
            match it.kind {
                ItemKind::Command => {
                    self.run_actions(db, &it.commands());
                    push_history(db, &it, crate::ntp::now().timestamp());
                }
                // La chanson qui suit l'arrêterait à peine parti.
                ItemKind::Bed => {
                    self.run_actions(db, &it.on_start);
                    self.run_actions(db, &it.on_end);
                    crate::logger::log("VOICE", &format!("Fond sonore « {} » sauté : la chanson part avec la voix", it.title));
                }
                _ => {}
            }
        }
    }

    /// Sous une voix calée, ou sous toute voix pour un refrain : éteint la chanson d'avant à son Next, puis comble le blanc avec le tapis.
    fn fill_voice_gap(&mut self, st: &Settings, queue: &[PlaylistItem], audio: &Audio) {
        let fitted = |d: &Deck| d.current && d.role == Role::Voice && d.item.fit;
        let next_on = self.decks.iter().any(|d| d.current && !fitted(d));
        let talk_over = self.decks.iter().any(|d| d.current && d.role == Role::Voice);
        for d in self.decks.iter_mut().filter(|d| d.under) {
            let early = d.pos() < d.item.marks.end - 0.05;
            if early && (!next_on || (d.item.refrain && talk_over)) {
                continue;
            }
            d.under = false;
            // La suivante part avant son Next : deux musiques ne restent pas l'une sur l'autre.
            let f = d.fade_len(st.default_fade).max(if early { st.bg_fade.max(1.0) } else { 0.0 });
            if f > 0.05 {
                crate::logger::log("FADE", &format!("Sous la voix : fade out ({f:.2}s) sur « {} » à pos={:.2}", d.item.title, d.pos()));
                d.start_fade(f);
            }
        }
        // Un tapis de blanc s'éteint avec la voix qui l'a demandé, sauf si la suivante veut le même
        // ou pendant un fichier de superposition (virgule sonore sur le tapis).
        let overlay_on = self.decks.iter().any(|d| d.item.on_bed() && d.fade.is_none());
        let wanted = if overlay_on {
            self.decks.iter().find_map(|d| d.filler.clone())
        } else {
            self.decks.iter().find(|d| fitted(d)).map(|d| d.item.carpet.clone())
        };
        for d in self.decks.iter_mut().filter(|d| d.fade.is_none() && d.filler.is_some() && d.filler != wanted) {
            d.start_fade(st.bg_fade.max(0.6));
        }
        if self.paused {
            return;
        }
        let Some(i) = self.decks.iter().position(|d| fitted(d) && d.carpet.is_some() && d.fade.is_none() && !d.waiting()) else { return };
        let v = &self.decks[i];
        let left = self.trigger_point(v, crate::voice_track::ahead(Some(&v.item), queue)) - v.pos();
        let music = self.decks.iter().any(|d| matches!(d.role, Role::Main | Role::Tail | Role::Bed | Role::Overlay) && d.fade.is_none());
        if music || left < crate::voice_track::MIN_GAP {
            return;
        }
        if let Some((bed, media)) = self.decks[i].carpet.take() {
            crate::logger::log("VOICE", &format!("Tapis « {} » pendant {left:.1} s de blanc", bed.title));
            let mut d = Deck::with(bed, Role::Bed, audio, 0.0, 0.0, media);
            // Au volume de fond dès le départ : son Intro ne sert qu'à la reprise.
            (d.bed_intro_done, d.duck_t) = (true, 1.0);
            d.filler = wanted;
            self.decks.push(d);
        }
    }

    /// Détecteur de silence : faut-il quitter l'objet en cours, qui ne donne plus de son ?
    fn watch_silence(&mut self, st: &Settings, has_next: bool, audio: &Audio) -> bool {
        // Un tapis, une voix, une queue de mix ou une cartouche occupe aussi l'antenne.
        let other = self.decks.iter().any(|d| {
            let on_air = match d.role {
                Role::Preview => false,
                Role::Cart => st.cart_device == st.output_device && !d.held(),
                _ => true,
            };
            !d.current && on_air && !d.waiting() && d.sink.is_some() && d.quiet_for() < 0.5
        });
        if other || self.live_talk || self.paused || self.mode == Mode::Manual || !st.silence_enabled || !audio.available() {
            self.other_sound = Instant::now();
            return false;
        }
        let limit = st.silence_secs.max(1) as f64;
        let Some(d) = self.current().filter(|d| has_next && !d.triggered_next && !d.waiting() && (needs_file(d.item.kind) || d.item.kind == ItemKind::Stream)) else {
            return false;
        };
        if d.quiet_for().min(self.other_sound.elapsed().as_secs_f64()) < limit {
            return false;
        }
        let t = tf!("Silence de {limit:.0} s sur « {} » : passage au suivant", d.item.title);
        crate::logger::log("SILENCE", &t);
        // Si rien ne peut suivre, la prochaine alerte attend le même délai.
        self.other_sound = Instant::now();
        self.requests.push(Request::Message(t));
        true
    }

    /// Option « jamais deux jingles de suite » : d'où qu'il vienne, le jingle en trop quitte la file.
    fn drop_double_jingles(&mut self, db: &mut Database) {
        if !db.settings.no_double_jingles {
            return;
        }
        let after = self.after_jingle && self.is_playing();
        for i in crate::model::double_jingles(&db.queue, after).into_iter().rev() {
            let it = db.queue.remove(i);
            let t = tf!("Jingle de suite retiré : {}", it.title);
            crate::logger::log("JINGLE", &t);
            self.requests.push(Request::Message(t));
        }
    }

    /// Lance l'objet suivant de la playlist selon son type.
    pub fn trigger_next(&mut self, db: &mut Database, audio: &Audio, forced: bool) {
        if forced && self.paused {
            // Ce qui doit passer maintenant met fin à la pause : sinon l'automatique resterait arrêté derrière lui.
            // L'objet en pause était déjà muet : il ne se rallume pas le temps d'un fondu.
            for d in self.decks.iter_mut().filter(|d| !matches!(d.role, Role::Cart | Role::Preview) && !d.waiting()) {
                d.item.volume = 0;
                if let Some(s) = &d.sink {
                    s.set_volume(0.0);
                }
                d.start_fade(0.05);
            }
            self.toggle_pause();
        }
        let mut acts = vec![];
        for d in self.decks.iter_mut() {
            if d.current {
                // Partie avant son Next, comme avec « Refrain » : c'est elle qui se répète, pas la suivante.
                if self.repeat && !forced {
                    d.again(db, &self.trimmed);
                }
                d.triggered_next = true;
                acts.extend(d.end_actions());
            }
        }
        if forced {
            // Une voix qui attendait sur la chanson coupée ne passe pas sur la suivante.
            for d in self.decks.iter_mut().filter(|d| d.role == Role::Voice && d.waiting()) {
                acts.extend(d.end_actions());
            }
            self.decks.retain(|d| d.role != Role::Voice || !d.waiting());
        }
        let auto = self.mode == Mode::Automatic && !forced;
        self.run_actions(db, &acts);
        if auto && self.mode == Mode::Manual {
            // « Passer en manuel » à la fin de cet objet : la suite attend l'animateur.
            return;
        }
        // La vitesse d'une chanson se décide à son départ, et ne change plus.
        self.plan_stretch(db, true);
        let st = db.settings.clone();
        let mut guard = 0;
        let mut bed_before = false;
        // En manuel, un bloc qui finit ne déborde pas sur ce qui le suit.
        self.chain_on = db.queue.first().and_then(|i| self.chain.get(&i.uid)).copied();
        let block = self.mode == Mode::Manual && self.chain_on.is_some();
        while !db.queue.is_empty() && guard < 64 && (!block || self.chained(db)) {
            guard += 1;
            let mut item = db.queue.remove(0);
            if item.kind == ItemKind::Template {
                self.insert_template(db, 0, &item);
                continue;
            }
            if self.eliminated(db, &item) {
                continue;
            }
            self.picker.settle(db, &mut item);
            // Une action n'est pas un voisin : elle ne sépare pas deux objets.
            if item.kind != ItemKind::Command {
                self.prev = item.near();
            }
            crate::logger::log(
                "TRIGGER",
                &format!(
                    "Déclenchement {:?} « {} » (forced={}, start={:.2}, intro={:.2}, outro={:.2}, end={:.2}, fade_in={:.2}, fade_out={:.2}, queue_restante={})",
                    item.kind, item.title, forced, item.marks.start, item.marks.intro, item.marks.outro, item.marks.end, item.marks.fade_in, item.fade_out, db.queue.len()
                ),
            );
            // Avant le calcul du refrain : « Activer les refrains » vaut dès cette chanson.
            let acts = item.on_start.clone();
            if item.kind != ItemKind::Command {
                self.run_actions(db, &acts);
            }
            let whole = item.marks.clone();
            if item.chorus(self.refrain) {
                item.marks = item.chorus_marks();
            }
            if self.skip_intro && item.marks.intro > item.marks.start && item.kind != ItemKind::Bed {
                item.marks.start = item.marks.intro;
                item.marks.fade_in = 0.0;
            }
            if item.kind == ItemKind::Song && !crate::csv_io::same_marks(&whole, &item.marks) {
                self.trimmed.push((item.uid, whole));
                self.trimmed.drain(..self.trimmed.len().saturating_sub(4));
            }
            let mut until = None;
            if let (ItemKind::Delay, Some(c)) = (item.kind, item.command.clone()) {
                let Some(left) = self.wait_left(&c) else {
                    self.run_actions(db, &item.on_end);
                    continue;
                };
                (item.marks.start, item.marks.end) = (0.0, left);
                until = Some(crate::ntp::now() + chrono::Duration::milliseconds((left * 1000.0) as i64));
                if let Command::Wait { bed, .. } = &c {
                    self.start_wait_bed(db, audio, &st, bed);
                }
            }
            // Ne jamais jouer un fichier introuvable : on le journalise et on passe immédiatement au suivant.
            let mut media = None;
            if needs_file(item.kind) {
                media = self.fetch(db, &mut item);
                if media.is_none() {
                    if item.undecided() {
                        crate::logger::log("INFO", &format!("« {} » ({}) ignoré : aucun son permis à ce moment", item.title, item.note));
                    } else {
                        crate::logger::log(
                            "ERROR",
                            &format!("Fichier introuvable ignoré : {:?} « {} » (path={})", item.kind, item.title, item.path),
                        );
                    }
                    // Un fichier absent ne doit pas laisser une coupure ou un enregistrement en suspens.
                    self.run_actions(db, &item.on_end);
                    continue;
                }
                if !readable(audio, &mut item, &mut media) {
                    self.unreadable(&item);
                    self.run_actions(db, &item.on_end);
                    continue;
                }
            }
            let mut live = None;
            if item.kind == ItemKind::Stream {
                if let Some(s) = db.stream_of(&item) {
                    item.path = s.url.trim().to_string();
                }
                live = self.next_live.take().filter(|(uid, l)| *uid == item.uid && l.url == item.path).map(|(_, l)| l);
                if live.is_none() && audio.available() && !item.path.is_empty() {
                    live = Some(LiveStream::open(&item.path, &db.webcast.ffmpeg));
                }
                let failed = if item.path.is_empty() { Some(t!("aucune adresse").to_string()) } else { live.as_ref().and_then(LiveStream::failed) };
                if let Some(e) = failed {
                    let t = tf!("Stream « {} » ignoré : {e}", item.title);
                    crate::logger::log("ERROR", &t);
                    self.requests.push(Request::Message(t));
                    self.run_actions(db, &item.on_end);
                    continue;
                }
            }
            crate::airlog::aired(db, &item);
            if !item.keeps_neighbours() {
                self.after_jingle = item.kind == ItemKind::Jingle;
            }
            // Un fond sonore s'arrête à la prochaine chanson, au prochain jingle... mais pas sous une voix ni une superposition.
            // Une voix qui suit directement le sien ne le coupe pas à peine parti.
            let own = item.kind.is_voice() && (bed_before || self.decks.iter().any(|d| d.current && d.role == Role::Bed));
            if item.ends_bed() || (item.stop_bed && !own) {
                self.stop_beds(&st, &item.title);
            }
            if !matches!(item.kind, ItemKind::Command | ItemKind::Comment | ItemKind::SequenceMarker) {
                bed_before = item.kind == ItemKind::Bed;
            }
            match item.kind {
                ItemKind::Command => {
                    self.run_actions(db, &item.commands());
                    push_history(db, &item, crate::ntp::now().timestamp());
                    if auto && self.mode == Mode::Manual {
                        return;
                    }
                    continue;
                }
                ItemKind::SequenceMarker | ItemKind::Comment => continue,
                ItemKind::Bed => {
                    let has_intro = item.marks.intro > item.marks.start;
                    let mut d = Deck::with(item.clone(), Role::Bed, audio, item.marks.start, 0.0, media.take());
                    d.ends_at = f64::INFINITY;
                    if has_intro {
                        // Joue à plein volume jusqu'au point d'intro, puis baisse au volume de fond et lance la suite.
                        d.current = true;
                        d.bed_intro_done = false;
                        d.duck_t = 0.0;
                        self.hand_over(db, forced, |_| false);
                        self.decks.push(d);
                        break;
                    }
                    self.decks.push(d);
                    push_history(db, &item, crate::ntp::now().timestamp());
                    continue;
                }
                _ => {}
            }
            if item.mix == MixMode::Superpose && !matches!(item.kind, ItemKind::Delay | ItemKind::Stream) {
                // joue par-dessus et enchaîne immédiatement l'objet suivant
                let start = item.marks.start;
                self.decks.push(Deck::with(item.clone(), Role::Overlay, audio, start, 0.0, media.take()));
                push_history(db, &item, crate::ntp::now().timestamp());
                continue;
            }
            // La chanson suivante part la première : la voix attend son tour, et la boucle continue avec elle.
            let wait = crate::voice_track::wait(&item, &db.queue);
            if wait > 0.0 && (!block || self.chained(db)) {
                crate::logger::log("VOICE", &format!("Voix « {} » {wait:.2} s après le départ de la chanson suivante", item.title));
                let start = item.marks.start;
                self.decks.push(Deck::with(item.clone(), Role::Voice, audio, start, wait, media.take()));
                push_history(db, &item, crate::ntp::now().timestamp());
                continue;
            }
            // l'objet en cours devient une « queue » de mix
            let (voice, fit) = (matches!(item.kind, ItemKind::VoiceTrack | ItemKind::VoiceOutro), item.fit);
            self.hand_over(db, forced, |d| voice && (fit || d.refrain));
            // Refrain ou « Passer l'Intro » : la chanson part après son intro, il n'y a plus rien sur quoi parler.
            let no_intro = db.queue.first().is_some_and(|n| start_of(n, self.refrain, self.skip_intro) != n.marks.start);
            let alone = no_intro || crate::voice_track::starts_alone(&item, crate::voice_track::intro_of(crate::voice_track::ahead(Some(&item), &db.queue)));
            match item.kind {
                ItemKind::VoiceIntro if !alone => {
                    // la voix se termine sur le point Intro de la chanson suivante
                    let mut song = None;
                    // Commentaires, actions et fonds sonores entre les deux ne les séparent pas.
                    self.clear_way(db);
                    while db.queue.first().is_some_and(|n| n.kind == ItemKind::Song) {
                        let n = db.queue.remove(0);
                        if !self.eliminated(db, &n) {
                            db.queue.insert(0, n);
                            break;
                        }
                    }
                    if db.queue.first().is_some_and(|n| n.kind == ItemKind::Song) {
                        let mut s = db.queue.remove(0);
                        self.picker.settle(db, &mut s);
                        song = Some(s);
                    }
                    // Chanson introuvable : la voix passe seule, plutôt que sur un long silence.
                    let mut song_media = None;
                    if let Some(s) = song.as_mut().filter(|s| s.intro_len() > 0.05) {
                        song_media = self.fetch(db, s);
                        let bad = song_media.is_some() && !readable(audio, s, &mut song_media);
                        if song_media.is_none() || bad {
                            if bad {
                                self.unreadable(s);
                            } else {
                                crate::logger::log("ERROR", &format!("Fichier introuvable ignoré : Song « {} » (path={})", s.title, s.path));
                            }
                            self.run_actions(db, &s.on_start.clone());
                            self.run_actions(db, &s.on_end.clone());
                            song = None;
                        }
                    }
                    if let Some(song) = song {
                        let intro = song.intro_len();
                        if intro <= 0.05 {
                            // « Change Voice Intro to Voice Track »
                            db.queue.insert(0, song);
                            let mut d = Deck::with(item.clone(), Role::Voice, audio, item.marks.start, 0.0, media.take());
                            d.current = true;
                            self.decks.push(d);
                        } else {
                            let delay = (intro / song.speed - item.length()).max(0.0); // « Voice Intro delayed »
                            self.prev = song.near();
                            self.run_actions(db, &song.on_start);
                            crate::airlog::aired(db, &song);
                            crate::logger::log(
                                "VOICE_INTRO",
                                &format!("Chanson « {} » (intro={:.2}s) + Voix « {} » (dur={:.2}s, delay={:.2}s)", song.title, intro, item.title, item.length(), delay),
                            );
                            if song.ends_bed() || song.stop_bed {
                                self.stop_beds(&st, &song.title);
                            }
                            let mut sd = Deck::with(song.clone(), Role::Main, audio, song.marks.start, 0.0, song_media);
                            sd.current = true;
                            self.decks.push(sd);
                            // Elle n'est jamais « l'objet en cours » : c'est ici qu'elle entre dans l'histoire.
                            push_history(db, &item, crate::ntp::now().timestamp() + delay.round() as i64);
                            let vd = Deck::with(item.clone(), Role::Voice, audio, item.marks.start, delay, media.take());
                            self.decks.push(vd);
                        }
                    } else {
                        let mut d = Deck::with(item.clone(), Role::Voice, audio, item.marks.start, 0.0, media.take());
                        d.current = true;
                        self.decks.push(d);
                    }
                }
                ItemKind::VoiceTrack | ItemKind::VoiceIntro | ItemKind::VoiceOutro => {
                    // joue depuis le point outro de la chanson précédente, fond sonore baissé
                    crate::logger::log(
                        "VOICE",
                        &format!("Démarrage {:?} « {} » (dur={:.2}s, path={})", item.kind, item.title, item.length(), item.path),
                    );
                    let carpet = if item.fit && !item.carpet.trim().is_empty() {
                        let mut bed = PlaylistItem { kind: ItemKind::Bed, title: crate::model::short_name(&item.carpet), path: item.carpet.clone(), ..Default::default() };
                        bed.marks.intro = db.loop_point(&item.carpet);
                        let m = self.fetch(db, &mut bed);
                        if m.is_none() {
                            crate::logger::log("ERROR", &format!("Tapis introuvable : {}", item.carpet));
                        }
                        m.map(|m| (bed, Some(m)))
                    } else {
                        None
                    };
                    let mut d = Deck::with(item.clone(), Role::Voice, audio, item.marks.start, 0.0, media.take());
                    d.current = true;
                    d.carpet = carpet;
                    self.decks.push(d);
                }
                _ => {
                    let start = item.marks.start;
                    let voice_on = self.decks.iter().any(Deck::talking) || self.live_talk;
                    let mut d = Deck::with(item.clone(), Role::Main, audio, start, 0.0, media.take());
                    d.current = true;
                    d.until = until;
                    if let Some(l) = live.take() {
                        if let Some(s) = db.stream_of(&item) {
                            l.stop_signal(&s.dtmf_stop);
                            d.cut_on = s.stop_on.clone();
                            d.patience = s.patience.max(2) as f64;
                        } else {
                            d.patience = 10.0;
                        }
                        d.sink = audio.play_live(d.quiet.watch(l.source()));
                        if let Some(s) = &d.sink {
                            s.set_volume(0.0);
                        }
                        d.live = Some(l);
                    }
                    // L'intro qui démarre sous une voix est baissée dès la première seconde.
                    if voice_on {
                        d.duck_t = 1.0;
                    }
                    self.decks.push(d);
                }
            }
            break;
        }
        // ne garder la journalisation qu'une fois
        for d in self.decks.iter_mut() {
            if d.started_wall == i64::MIN {
                d.started_wall = 0;
            }
        }
    }

    fn unreadable(&mut self, item: &PlaylistItem) {
        let t = tf!("Fichier illisible ignoré : {}", item.title);
        crate::logger::log("ERROR", &format!("{t} ({:?}, path={})", item.kind, item.path));
        self.requests.push(Request::Message(t));
    }

    /// L'objet en cours devient une « queue » de mix. `over` : une voix calée démarre dessus.
    /// `over` : l'objet en cours continue-t-il sous la voix qui démarre ? Un refrain le fait toujours.
    fn hand_over(&mut self, db: &mut Database, forced: bool, over: impl Fn(&PlaylistItem) -> bool) {
        for d in self.decks.iter_mut() {
            if d.current {
                d.current = false;
                if d.role == Role::Main {
                    d.role = Role::Tail;
                }
                if d.role == Role::Bed {
                    // Le fond sonore continue sous la voix : il baisse simplement au volume de fond.
                    d.bed_intro_done = true;
                } else if forced {
                    // Il ne peut pas aller au bout, mais s'éteint comme à son Next. SUIVANT a déjà lancé son propre fondu.
                    let own = fade_out_len(&d.item, db.settings.default_fade);
                    let f = match d.role {
                        _ if own > 0.05 => own,
                        Role::Voice => 0.4,
                        _ => db.settings.default_fade.max(0.4),
                    };
                    if d.fade.is_none() {
                        crate::logger::log("FADE", &format!("Démarrage forcé : fade out ({f:.2}s) sur {:?} « {} » à pos={:.2}", d.role, d.item.title, d.pos()));
                    }
                    d.start_fade(f);
                } else if over(&d.item) && d.role == Role::Tail && d.fade.is_none() && d.item.mix != MixMode::NoMix {
                    // Elle continue, baissée sous la voix : `fill_voice_gap` l'éteindra.
                    d.under = true;
                    if d.sink.is_some() {
                        d.ends_at = f64::INFINITY;
                    }
                } else if d.role != Role::Voice {
                    let f = d.fade_len(db.settings.default_fade);
                    if f > 0.05 && d.fade.is_none() {
                        crate::logger::log("FADE", &format!("Fade out ({f:.2}s) sur {:?} « {} » à pos={:.2}", d.role, d.item.title, d.pos()));
                        d.start_fade(f);
                    } else if d.fade.is_none() && d.sink.is_some() {
                        // Sans fondu défini : superposition pure à plein volume jusqu'à la fin réelle du fichier.
                        d.ends_at = f64::INFINITY;
                    }
                } else {
                    crate::logger::log("VOICE", &format!("Voix conservée pendant la suite : « {} » (pos={:.2}/{:.2})", d.item.title, d.pos(), d.ends_at));
                }
                push_history(db, &d.item, d.started_wall);
                d.started_wall = i64::MIN; // déjà journalisé
            }
        }
    }

    /// Tapis d'une attente : il joue en boucle, à plein volume, jusqu'à l'heure dite.
    fn start_wait_bed(&mut self, db: &mut Database, audio: &Audio, st: &Settings, path: &str) {
        if path.trim().is_empty() {
            return;
        }
        let mut bed = PlaylistItem { kind: ItemKind::Bed, title: short_name(path), path: path.trim().into(), ..Default::default() };
        bed.marks.intro = db.loop_point(path);
        let Some(m) = self.fetch(db, &mut bed) else {
            let t = tf!("Tapis de l'attente introuvable : {}", bed.title);
            crate::logger::log("ERROR", &t);
            self.requests.push(Request::Message(t));
            return;
        };
        self.stop_beds(st, &bed.title);
        // Aucun point ne le fait baisser : seule une voix le fait.
        bed.marks.intro = f64::INFINITY;
        let mut d = Deck::with(bed, Role::Bed, audio, 0.0, 0.0, Some(m));
        d.full = true;
        self.decks.push(d);
    }

    /// Éteint le fond sonore en cours.
    fn stop_beds(&mut self, st: &Settings, by: &str) {
        for d in self.decks.iter_mut().filter(|d| d.role == Role::Bed && d.fade.is_none()) {
            let f = if d.item.fade_out > 0.05 { d.item.fade_out } else { st.bg_fade.max(0.6) };
            crate::logger::log("FADE", &format!("Fondu tapis « {} » ({f:.2}s) à l'entrée de « {by} »", d.item.title));
            d.start_fade(f);
        }
    }

    /// Fond sonore qui passe à l'antenne, hors tapis de comblement.
    pub fn music_bed(&self) -> Option<&PlaylistItem> {
        self.decks.iter().find(|d| d.role == Role::Bed && d.fade.is_none() && d.filler.is_none() && !d.full).map(|d| &d.item)
    }

    /// L'objet qui allait passer est-il écarté par ses voisins ? Le journal en garde la raison.
    fn eliminated(&mut self, db: &Database, item: &PlaylistItem) -> bool {
        if item.skip_if == SkipIf::default() {
            return false;
        }
        let next = self.next_near(db, item);
        let Some(why) = item.skip_if.reason(self.prev, next) else { return false };
        crate::logger::log("ACTION", &format!("« {} » éliminé : {why}", item.title));
        self.requests.push(Request::Message(tf!("« {} » éliminé : {why}", item.title)));
        true
    }

    /// Ce qui suivra `item` : la publicité ou l'événement prévu pendant sa diffusion, qui se placera
    /// juste derrière lui, sinon l'objet suivant de la playlist.
    fn next_near(&self, db: &Database, item: &PlaylistItem) -> Near {
        let now = crate::ntp::now();
        let sod = now.num_seconds_from_midnight() as i64;
        let mut near = db.queue.iter().find(|i| i.kind != ItemKind::Command).map(PlaylistItem::near).unwrap_or_default();
        let end = sod + air_time(item);
        // Autour de minuit, la veille ou le lendemain comptent aussi.
        for shift in [0, -1, 1] {
            let (from, to) = (sod - 90 - shift * 86400, end - shift * 86400);
            if from >= 86400 || to <= 0 {
                continue;
            }
            let day = now.date_naive() + chrono::Duration::days(shift);
            let (ad, event) = self.near_on(db, day, from, to);
            if ad || event {
                near = Near { ad, event, random: false };
                break;
            }
        }
        near
    }

    /// Une publicité, un événement qui joue un fichier : prévus ce jour-là entre `from` et `end` (secondes), pas encore partis ?
    fn near_on(&self, db: &Database, day: NaiveDate, from: i64, end: i64) -> (bool, bool) {
        let today = day.format("%Y-%m-%d").to_string();
        let wd = day.weekday().num_days_from_monday() as usize;
        let on = |days: &[bool]| days.get(wd).copied().unwrap_or(true);
        // Comme `schedule_tick` : encore à venir, ou en retard de moins de 90 s.
        let due = |time: u32, last: &str| from < time as i64 && (time as i64) < end && last != fired(&today, time as i64);
        let event_due = |e: &Event| {
            (from.max(0)..end.min(86400)).step_by(3600).chain([(end - 1).clamp(0, 86399)]).any(|t| {
                let (at, key) = e.slot(&today, t);
                from < at && at < end && e.last_fired != key
            })
        };
        let ad = db.settings.sequences_enabled
            && db.sequences.iter().any(|s| {
                s.enabled
                    && on(&s.days)
                    && date_in(&today, &s.start_date, &s.end_date)
                    && due(s.time, &s.last_fired)
                    && {
                        // Les jours d'alternance, son contenu est celui d'une autre.
                        let src = db.sequence_source(s, day);
                        !db.sequence_spots(src, &db.placed_in(src.id, &today), &today, wd, s.time as usize / 3600).is_empty()
                    }
            });
        let event = db.settings.events_enabled
            && db.events.iter().any(|e| {
                let plays = |e: Event| e.timing != EventTiming::Overlay && matches!(e.action, EventAction::PlayFile(_) | EventAction::DatedFile(_));
                e.enabled && self.permits(e) && e.on_day(&today, wd) && event_due(e) && plays(event_on(&db.events, e, day))
            });
        (ad, event)
    }

    /// Exécute des actions, dans l'ordre. Une attente prend la suite avec elle : elle s'exécutera à l'heure dite.
    pub fn run_actions(&mut self, db: &mut Database, list: &[Command]) {
        self.run_actions_at(db, list, 0);
    }

    /// Actions qui ne viennent pas d'un objet de la file (bouton, événement) : « ici » est la première place libre.
    pub fn run_actions_next(&mut self, db: &mut Database, list: &[Command]) {
        let here = self.next_place(&db.queue);
        self.run_actions_at(db, list, here);
    }

    /// `here` : où se place « ici ». Juste derrière l'action, puis derrière ce qu'elle vient d'insérer.
    fn run_actions_at(&mut self, db: &mut Database, list: &[Command], mut here: usize) {
        let mut todo: std::collections::VecDeque<(Command, u8)> = list.iter().map(|c| (c.clone(), 0)).collect();
        while let Some((c, depth)) = todo.pop_front() {
            let now = crate::ntp::now();
            match &c {
                Command::If { when, run } => {
                    if when.ok(now.weekday().num_days_from_monday() as usize, now.num_seconds_from_midnight(), self.mode == Mode::Automatic) {
                        todo.push_front(((**run).clone(), depth));
                    } else {
                        crate::logger::log("ACTION", &format!("{} : condition non remplie", c.label()));
                    }
                    continue;
                }
                Command::Saved { id, name } => {
                    let set = db.settings.action_sets.iter().find(|s| s.id == *id);
                    match set {
                        // Deux actions qui s'appellent l'une l'autre ne tournent pas sans fin.
                        Some(_) if depth >= 5 => crate::logger::log("ERROR", &format!("Action « {name} » : trop d'actions enregistrées l'une dans l'autre")),
                        Some(s) => {
                            crate::logger::log("ACTION", &c.label());
                            s.list.iter().rev().for_each(|x| todo.push_front((x.clone(), depth + 1)));
                        }
                        None => {
                            crate::logger::log("ERROR", &format!("Action « {name} » : supprimée de la configuration"));
                            self.requests.push(Request::Message(tf!("L'action « {} » n'existe plus dans la configuration", name)));
                        }
                    }
                    continue;
                }
                Command::Wait { .. } => {
                    let left = self.wait_left(&c);
                    if let Some(left) = left {
                        crate::logger::log("ACTION", &c.label());
                        let on_end = todo.into_iter().map(|x| x.0).collect();
                        let it = PlaylistItem { uid: db.new_id(), kind: ItemKind::Delay, title: c.label(), command: Some(c), marks: Marks { end: left, ..Default::default() }, on_end, ..Default::default() };
                        db.queue.insert(here.min(db.queue.len()), it);
                        return;
                    }
                    let t = tf!("{} : sans attendre (heure passée, trop lointaine, ou mode manuel)", c.label());
                    crate::logger::log("ACTION", &t);
                    self.requests.push(Request::Message(t));
                    continue;
                }
                _ => {}
            }
            if let Some(l) = c.lack() {
                let t = tf!("Action « {} » ignorée. {l}", c.label());
                crate::logger::log("ERROR", &t);
                self.requests.push(Request::Message(t));
                continue;
            }
            crate::logger::log("ACTION", &c.label());
            // Les enregistreurs et ce qui sort du programme annoncent eux-mêmes leur résultat.
            if !matches!(c, Command::StartRec(_) | Command::StopRec(_) | Command::PauseRec { .. } | Command::FitLast | Command::Http { .. } | Command::Message { .. } | Command::Marker(_) | Command::Midi { .. } | Command::Download { .. } | Command::RandomFile { .. } | Command::DatedFile { .. }) {
                self.requests.push(Request::Message(tf!("Action : {}", c.label())));
            }
            self.apply_command(db, &c, &mut here);
        }
    }

    /// Secondes d'une attente. `None` : la playlist continue sans attendre.
    fn wait_left(&self, c: &Command) -> Option<f64> {
        let Command::Wait { hourly, at, max_min, .. } = c else { return None };
        if self.mode != Mode::Automatic || self.stopping {
            return None;
        }
        let now = crate::ntp::now();
        crate::command::wait_secs(*hourly, *at, *max_min, now.num_seconds_from_midnight() as f64 + now.nanosecond() as f64 / 1e9)
    }

    fn apply_command(&mut self, db: &mut Database, c: &Command, here: &mut usize) {
        match c {
            Command::Playlists(on) => db.settings.playlists_enabled = *on,
            Command::Events(on) => db.settings.events_enabled = *on,
            Command::Forcing { what, on } => {
                if *what != Forced::Ads {
                    db.settings.force_events = *on;
                }
                if *what != Forced::Events {
                    db.settings.force_ads = *on;
                }
            }
            Command::Refrain(on) => self.refrain = *on,
            Command::StartRec(r) => self.requests.push(Request::StartRec(r.clone())),
            Command::StopRec(r) => self.requests.push(Request::StopRec(r.clone())),
            Command::PauseRec { rec, on } => self.requests.push(Request::PauseRec(rec.clone(), *on)),
            // Fait une fois la file à jour : l'objet qui part maintenant n'y est plus.
            Command::FitLast => self.fit_last = true,
            Command::DisableSequences => db.settings.sequences_enabled = false,
            Command::EnableSequences => db.settings.sequences_enabled = true,
            Command::StopBed => {
                let fallback = db.settings.bg_fade.max(1.0);
                for d in self.decks.iter_mut() {
                    if d.role == Role::Bed {
                        let bed_fade = if d.item.fade_out > 0.05 { d.item.fade_out } else { fallback };
                        crate::logger::log("FADE", &format!("StopBed : fondu tapis « {} » ({bed_fade:.2}s)", d.item.title));
                        d.start_fade(bed_fade);
                    }
                }
            }
            Command::StartAutomation => self.set_mode(Mode::Automatic),
            Command::StopAutomation => (self.mode, self.chain_on) = (Mode::Manual, None),
            Command::LoadPlaylist(name) => {
                // Ancienne commande, qui n'a que le titre : une playlist utilisable passe avant la corbeille et les archives.
                let same: Vec<_> = db.playlists.iter().filter(|p| &p.title == name).collect();
                let live = |p: &&&SavedPlaylist| !matches!(p.kind, PlaylistKind::Trashed | PlaylistKind::Archived);
                if same.iter().filter(live).count() > 1 {
                    self.requests.push(Request::Message(tf!("Plusieurs playlists s'appellent « {name} » : la première est chargée")));
                }
                match same.iter().find(live).or(same.first()).map(|p| (*p).clone()) {
                    Some(p) => self.load_playlist(db, &p, false),
                    None => self.gone(name),
                }
            }
            Command::Load { id, name, at } => {
                let Some(p) = db.playlists.iter().find(|p| p.id == *id).cloned() else {
                    self.gone(name);
                    return;
                };
                let p = SavedPlaylist { append_previous: *at != Place::Replace, stop_current: false, ..p };
                let before = db.queue.len();
                match at {
                    Place::Here => {
                        let tail = db.queue.split_off((*here).min(before));
                        let mut head = std::mem::replace(&mut db.queue, tail);
                        // « Ici » est la place exacte, même au milieu d'un écran ou d'un agenda : c'est lui qui porte l'action.
                        self.just_here = true;
                        self.load_playlist_at(db, &p, QueueInsert::Front);
                        self.just_here = false;
                        head.append(&mut db.queue);
                        db.queue = head;
                        *here += db.queue.len().saturating_sub(before);
                    }
                    Place::Front => {
                        let base = self.next_place(&db.queue);
                        self.load_playlist_at(db, &p, QueueInsert::Front);
                        if base <= *here {
                            *here += db.queue.len().saturating_sub(before);
                        }
                    }
                    Place::Back => self.load_playlist_at(db, &p, QueueInsert::Back),
                    Place::Replace => {
                        self.load_playlist_at(db, &p, QueueInsert::Replace);
                        *here = 0;
                    }
                }
            }
            Command::Playlist { id, name, on } => match db.playlists.iter_mut().find(|p| p.id == *id) {
                Some(p) => p.scheduled = *on,
                None => self.gone(name),
            },
            Command::Encoder { index, on, .. } => self.requests.push(Request::SetEncoder { index: *index, enabled: *on }),
            Command::Stretch { hourly, at } => self.start_stretch(db, *hourly, *at),
            Command::RandomFile { folder, sub, file, .. } => {
                // Déjà choisi dans la playlist ; pas dans une action enregistrée, ni si le dossier ne répondait pas.
                let ready = !file.is_empty() && crate::files::exists(file);
                let found = if ready { Some(file.clone()) } else { self.picker.random_now(db, folder, *sub) };
                let Some(file) = found else {
                    let t = tf!("Aucun fichier audio à lire dans « {} »", folder.trim());
                    crate::logger::log("ERROR", &t);
                    self.requests.push(Request::Message(t));
                    return;
                };
                crate::logger::log("ACTION", &format!("Fichier aléatoire choisi : {file}"));
                self.add_chosen(db, &file, true, here);
            }
            Command::DatedFile { what, .. } => match self.picker.dated_now(db, what) {
                Ok(file) => {
                    crate::logger::log("ACTION", &format!("Fichier du moment : {file}"));
                    self.add_chosen(db, &file, false, here);
                }
                Err(want) => self.no_dated(&want),
            },
            Command::News { id, name, .. } => self.play_news(db, *id, name, here),
            Command::ClearQueue => {
                // Comme « Vider la playlist » : l'option qui protège les publicités est respectée.
                let keep = db.settings.ads_lock_delete;
                db.queue.retain(|i| keep && (matches!(i.kind, ItemKind::Spot | ItemKind::SequenceMarker) || i.sequence_id.is_some()));
                self.forced_events.retain(|(uid, _)| db.queue.iter().any(|i| i.uid == *uid));
                *here = 0;
            }
            Command::Launch { path, args } => {
                if let Err(e) = launch(path, args) {
                    let t = tf!("Impossible de lancer « {} » : {e}", path.trim());
                    crate::logger::log("ERROR", &t);
                    self.requests.push(Request::Message(t));
                }
            }
            Command::Volumes { voice, bed } => (self.vol_voice, self.vol_bed) = (*voice, *bed),
            Command::Silence(on) => db.settings.silence_enabled = *on,
            // Le cartoucheur, le web, les fichiers et les appareils sont tenus par la fenêtre principale.
            Command::Cart { .. } | Command::CartStop | Command::CartBank { .. } | Command::WebTitle(_) | Command::Http { .. } | Command::Message { .. } | Command::Download { .. } | Command::Marker(_) | Command::Midi { .. } | Command::AskAi { .. } => {
                self.requests.push(Request::Do(c.clone()))
            }
            // Traitées par `run_actions`.
            Command::Wait { .. } | Command::Saved { .. } | Command::If { .. } => {}
        }
    }

    /// Place le fichier choisi par une action à la suite de ce qu'elle a déjà inséré.
    fn add_chosen(&mut self, db: &mut Database, file: &str, random: bool, here: &mut usize) {
        let len = crate::audio::quick_duration(file).unwrap_or(10.0);
        let it = PlaylistItem { uid: db.new_id(), drawn: random, note: if random { t!("Fichier aléatoire") } else { t!("Fichier du moment") }.into(), ..chosen_item(db, &self.event_points, file, len) };
        self.requests.push(Request::Message(tf!("Action : {}", it.title)));
        let at = (*here).min(db.queue.len());
        db.queue.insert(at, it);
        *here = at + 1;
    }

    fn no_dated(&mut self, want: &str) {
        let t = tf!("Fichier du moment introuvable : « {} »", want);
        crate::logger::log("ERROR", &t);
        self.requests.push(Request::Message(t));
    }

    fn gone(&mut self, name: &str) {
        let t = tf!("La playlist « {} » n'existe plus", name);
        crate::logger::log("ERROR", &t);
        self.requests.push(Request::Message(t));
    }

    /// Volume de fond en vigueur : celui d'une action, sinon celui de la configuration.
    pub fn bed_volume(&self, st: &Settings) -> u8 {
        self.vol_bed.unwrap_or(st.bg_volume)
    }

    pub fn insert_playlist_or_template(&mut self, db: &mut Database, p: &SavedPlaylist, insert: QueueInsert, is_template: bool) -> Vec<u64> {
        let mut items = if is_template && !p.template_items.is_empty() {
            p.template_items.clone()
        } else {
            p.items.clone()
        };
        if p.shuffle {
            for i in (1..items.len()).rev() {
                let j = self.rng.range(i + 1);
                items.swap(i, j);
            }
        }
        let Some(mut items) = self.open_templates(db, p.id, items) else {
            self.requests.push(Request::Message(tf!("{} {} : aucun élément à diffuser", if is_template { t!("Modèle") } else { t!("Playlist") }, p.title)));
            return vec![];
        };
        if is_template {
            let gid = crate::nested::next_template_group();
            for it in &mut items {
                it.from_template = Some(gid);
            }
        }
        if p.cancel_if_missing && items.iter().any(|i| i.kind != ItemKind::Stream && !i.path.is_empty() && !file_present(&i.path, &mut u32::MAX.clone())) {
            self.requests.push(Request::Message(tf!("{} {} annulé : fichier manquant", if is_template { t!("Modèle") } else { t!("Playlist") }, p.title)));
            return vec![];
        }
        // Comme une playlist arrivée à son heure : celle qui est protégée se termine d'abord.
        let kept = insert == QueueInsert::Replace && self.protected(db);
        for it in items.iter_mut() {
            it.uid = db.new_id();
            it.guarded = p.no_cut;
            // Une liste insérée dans une autre ne change pas ce qui tourne.
            it.in_loop = (insert == QueueInsert::Replace).then_some(p.nonstop && !is_template);
        }
        let now = crate::ntp::now().timestamp();
        let queue: &[PlaylistItem] = if insert == QueueInsert::Replace && !kept { &[] } else { &db.queue };
        let (queued, times) = planned_plays(db, queue, now);
        let start = times.last().copied().unwrap_or(now);
        let items = self.expand_seq_markers(db, items, start);
        let mut played = plays_on_air(db, start + air_length(&items));
        played.extend(queued);
        let items = resolve_items(db, &mut self.rng, items, start, played, p.ignore_distance);
        let uids = items.iter().map(|i| i.uid).collect();
        match insert {
            QueueInsert::Replace => {
                if kept {
                    crate::logger::log("SCHEDULE", &format!("« {} » passera après la playlist protégée", p.title));
                    self.announce(&db.queue, &list_name(p), &items, false);
                } else {
                    self.make_room(&mut db.queue);
                    self.name_now(list_name(p));
                }
                db.queue.extend(items);
                if p.nonstop && !is_template {
                    self.nonstop_playlist = Some(p.clone());
                    self.nonstop_name = list_name(p);
                    self.lost_loop = None;
                }
            }
            QueueInsert::Front => {
                let base = self.next_place(&db.queue);
                let mut tail = db.queue.split_off(base);
                db.queue.extend(items);
                db.queue.append(&mut tail);
            }
            QueueInsert::Back => {
                db.queue.extend(items);
            }
        }
        uids
    }

    pub fn load_playlist(&mut self, db: &mut Database, p: &SavedPlaylist, replace: bool) {
        self.load_playlist_at(db, p, if replace { QueueInsert::Replace } else { QueueInsert::Back });
    }

    /// Une playlist arrive à son heure. Elle remplace celle en cours, sauf si elle doit attendre sa fin
    /// (« Enchaîner après la playlist active ») ou si celle en cours est protégée contre les interruptions.
    pub fn load_scheduled(&mut self, db: &mut Database, p: &SavedPlaylist) {
        let kept = self.protected(db);
        if !kept && !p.append_previous {
            self.load_playlist(db, p, true);
            return;
        }
        if kept {
            crate::logger::log("SCHEDULE", &format!("« {} » passera après la playlist protégée", p.title));
        }
        self.load_playlist(db, &SavedPlaylist { append_previous: true, stop_current: false, ..p.clone() }, false);
    }

    pub fn load_playlist_at(&mut self, db: &mut Database, p: &SavedPlaylist, insert: QueueInsert) {
        self.load_list(db, p, insert, None);
    }

    /// `late` : heure prévue et heure réelle du départ ; ce qui aurait déjà dû passer est sauté. Faux si rien n'a été chargé.
    pub(crate) fn load_list(&mut self, db: &mut Database, p: &SavedPlaylist, insert: QueueInsert, late: Option<(i64, i64)>) -> bool {
        let mut items = p.items.clone();
        if p.shuffle {
            for i in (1..items.len()).rev() {
                let j = self.rng.range(i + 1);
                items.swap(i, j);
            }
        }
        // Le contenu des modèles intégrés est généré maintenant, et pas avant.
        let Some(mut items) = self.open_templates(db, p.id, items) else {
            self.requests.push(Request::Message(tf!("Playlist {} : aucun modèle à diffuser", p.title)));
            return false;
        };
        if p.kind == PlaylistKind::Template {
            let gid = crate::nested::next_template_group();
            for it in &mut items {
                it.from_template = Some(gid);
            }
        }
        if p.cancel_if_missing && items.iter().any(|i| i.kind != ItemKind::Stream && !i.path.is_empty() && !file_present(&i.path, &mut u32::MAX.clone())) {
            self.requests.push(Request::Message(tf!("Playlist {} annulée : fichier manquant", p.title)));
            return false;
        }
        for it in items.iter_mut() {
            it.uid = db.new_id();
            it.guarded = p.no_cut;
            it.in_loop = Some(p.nonstop);
        }
        // Élabore automatiquement tout créneau aléatoire (chanson ou jingle) lors du chargement à l'antenne
        let now = crate::ntp::now().timestamp();
        let mut queued = vec![];
        let mut start = late.map_or(now, |l| l.0);
        if insert != QueueInsert::Replace && p.append_previous {
            let (plays, times) = planned_plays(db, &db.queue, now);
            queued = plays;
            start = times.last().copied().unwrap_or(now);
        }
        let items = self.expand_seq_markers(db, items, start);
        let mut played = plays_on_air(db, start + air_length(&items));
        played.extend(queued);
        let mut items = resolve_items(db, &mut self.rng, items, start, played, p.ignore_distance);
        if items.is_empty() {
            // Rien à mettre à la place : ce qui attend reste.
            let t = tf!("Playlist « {} » vide : la file n'a pas changé", p.title);
            crate::logger::log("ERROR", &t);
            self.requests.push(Request::Message(t));
            return false;
        }
        if late.is_some_and(|(planned, from)| crate::catch_up::skip_past(db, &mut items, planned, from).is_none()) {
            return false;
        }
        if insert != QueueInsert::Replace && p.append_previous {
            self.announce(&db.queue, &list_name(p), &items, insert == QueueInsert::Front);
        } else {
            self.name_now(list_name(p));
        }
        match insert {
            QueueInsert::Replace => {
                self.make_room(&mut db.queue);
                db.queue.extend(items);
            }
            QueueInsert::Front if p.append_previous => {
                let base = if self.just_here { locked_head_len(&db.queue) } else { self.next_place(&db.queue) };
                let mut tail = db.queue.split_off(base);
                db.queue.extend(items);
                db.queue.append(&mut tail);
            }
            QueueInsert::Front => {
                self.make_room(&mut db.queue);
                db.queue.extend(items);
            }
            QueueInsert::Back => {
                if !p.append_previous {
                    self.make_room(&mut db.queue);
                }
                db.queue.extend(items);
            }
        }
        // Conserve toujours le modèle original de la dernière playlist en boucle (nonstop)
        // pour la régénérer fidèlement dès que la playlist en cours (ou un modèle) est terminée.
        if p.nonstop {
            self.nonstop_playlist = Some(p.clone());
            self.nonstop_name = list_name(p);
            self.lost_loop = None;
        }
        if p.stop_current {
            // Au prochain passage de la boucle, qui connaît la sortie son.
            self.jump = true;
        }
        true
    }

    /// Nom de la playlist en cours et boucle active, à retrouver au prochain lancement.
    pub fn on_air_list(&self) -> OnAirList<'_> {
        (&self.current_playlist, self.looping().map(|p| p.id), &self.coming)
    }

    /// Au lancement, la file reprise : la playlist en cours garde son nom, et sa boucle si elle en est toujours une.
    pub fn resume_list(&mut self, db: &Database, name: String, looping: Option<u64>, coming: Vec<Coming>) {
        self.current_playlist = name;
        self.coming = coming;
        let found = db
            .playlists
            .iter()
            .find(|p| Some(p.id) == looping && p.kind != PlaylistKind::Trashed && (p.nonstop || db.settings.fallback_loop == looping));
        self.nonstop_name = found.map(|p| if p.nonstop { list_name(p) } else { p.title.clone() }).unwrap_or_default();
        self.on_loop = found.is_some() && self.current_playlist == self.nonstop_name;
        self.nonstop_playlist = found.map(|p| SavedPlaylist { nonstop: true, ..p.clone() });
    }

    /// Met en boucle la rotation de secours, à la suite de la file. Faux si elle n'a rien donné.
    pub fn start_fallback(&mut self, db: &mut Database, p: &SavedPlaylist) -> bool {
        let p = SavedPlaylist { nonstop: true, ..p.clone() };
        let before = db.queue.len();
        self.nonstop_playlist = Some(p.clone());
        self.nonstop_name = p.title.clone();
        self.append_nonstop_rotation(db, &p);
        if db.queue.len() == before {
            self.nonstop_playlist = None;
            return false;
        }
        self.last_turn = Some(Instant::now());
        crate::logger::log("INFO", &format!("Rotation de secours : {}", p.title));
        self.requests.push(Request::Message(tf!("Rotation de secours : {}", p.title)));
        true
    }

    /// Boucle sans aucun fichier lisible : la rotation de secours ou le générateur prend sa place en attendant.
    fn park_loop(&mut self, p: SavedPlaylist) {
        let t = tf!("Playlist en boucle « {} » : aucun fichier lisible. Le secours prend le relais, elle reviendra avec ses fichiers", p.title);
        crate::logger::log("ERROR", &t);
        self.requests.push(Request::Message(t));
        self.nonstop_playlist = None;
        self.lost_ids.insert(p.id, Instant::now());
        // La rotation de secours elle-même ne remplace pas la boucle que l'opérateur avait choisie.
        self.lost_loop.get_or_insert(p);
        self.lost_check = Some(Instant::now());
        self.lost_found = None;
    }

    /// Cette boucle vient-elle d'être écartée faute de fichiers ?
    pub fn loop_lost(&self, id: u64) -> bool {
        self.lost_ids.get(&id).is_some_and(|t| t.elapsed().as_secs() < 60)
    }

    /// Cherche, toutes les 30 s et hors du fil de l'antenne, si les fichiers de la boucle écartée sont revenus.
    fn find_loop(&mut self, db: &Database) {
        let Some(p) = &self.lost_loop else { return };
        if let Some(rx) = &self.lost_found {
            let found = match rx.try_recv() {
                Ok(f) => f,
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                // La recherche s'est arrêtée en route : elle sera refaite.
                Err(_) => false,
            };
            self.lost_found = None;
            self.lost_check = Some(Instant::now());
            // Supprimée ou mise à la corbeille entre-temps : elle ne revient pas.
            let now = db.playlists.iter().find(|x| x.id == p.id && x.kind != PlaylistKind::Trashed);
            match (found, now) {
                (_, None) => self.lost_loop = None,
                (true, Some(x)) => {
                    let t = tf!("Playlist en boucle « {} » : ses fichiers sont revenus, elle reprend", x.title);
                    crate::logger::log("INFO", &t);
                    self.requests.push(Request::Message(t));
                    self.nonstop_name = list_name(x);
                    self.nonstop_playlist = Some(SavedPlaylist { nonstop: true, ..x.clone() });
                    self.lost_loop = None;
                }
                _ => {}
            }
            return;
        }
        if self.lost_check.is_some_and(|t| t.elapsed().as_secs() < 30) {
            return;
        }
        let paths: Vec<String> = p.items.iter().filter(|i| !i.path.is_empty() && i.kind != ItemKind::Stream).map(|i| i.path.clone()).take(40).collect();
        let (tx, rx) = std::sync::mpsc::channel();
        self.lost_found = Some(rx);
        // Une boucle de modèles n'a pas de fichier à elle : on la réessaie.
        std::thread::spawn(move || _ = tx.send(paths.is_empty() || paths.iter().any(|p| file_present(p, &mut 80))));
    }

    /// Régénère une rotation complète d'une playlist en boucle (`nonstop`) et l'ajoute
    /// à la suite de la file d'antenne sans supprimer les fichiers restants.
    pub fn append_nonstop_rotation(&mut self, db: &mut Database, p: &SavedPlaylist) {
        let mut items = p.items.clone();
        if p.shuffle {
            for i in (1..items.len()).rev() {
                let j = self.rng.range(i + 1);
                items.swap(i, j);
            }
        }
        let Some(mut items) = self.open_templates(db, p.id, items) else {
            self.requests.push(Request::Message(tf!("Playlist {} : aucun modèle à diffuser", p.title)));
            self.nonstop_playlist = None;
            return;
        };
        if p.cancel_if_missing {
            // Une boucle continue sans le titre absent : l'arrêter viderait l'antenne pour toute la nuit.
            let before = items.len();
            items.retain(|i| i.kind == ItemKind::Stream || i.path.is_empty() || file_present(&i.path, &mut u32::MAX.clone()));
            let gone = before - items.len();
            if gone > 0 {
                self.requests.push(Request::Message(tf!("Playlist {} : {gone} fichier(s) manquant(s) sauté(s), la boucle continue", p.title)));
            }
        }
        for it in items.iter_mut() {
            it.uid = db.new_id();
            it.guarded = p.no_cut;
            it.in_loop = Some(true);
        }
        let now = crate::ntp::now().timestamp();
        let (queued, times) = planned_plays(db, &db.queue, now);
        let start = times.last().copied().unwrap_or(now);
        let items = self.expand_seq_markers(db, items, start);
        let mut played = plays_on_air(db, start + air_length(&items));
        played.extend(queued);
        let items = resolve_items(db, &mut self.rng, items, start, played, p.ignore_distance);
        let name = self.nonstop_name.clone();
        self.announce(&db.queue, &name, &items, false);
        db.queue.extend(items);
    }

    /// Développe les repères de séquence pub isolés (sans spots enfants déjà présents juste après)
    /// avec la programmation et l'habillage du jour. `start` : quand la liste commence, pour que chaque séquence prenne
    /// ses spots du jour où elle passera, à l'heure de sa fiche.
    fn expand_seq_markers(&mut self, db: &mut Database, items: Vec<PlaylistItem>, start: i64) -> Vec<PlaylistItem> {
        if !(0..items.len()).any(|i| crate::ads::is_standalone_seq_marker(&items, i)) {
            return items;
        }
        let mut at = start;
        let mut out = Vec::with_capacity(items.len());
        for i in 0..items.len() {
            if crate::ads::is_standalone_seq_marker(&items, i) {
                if let Some(seq) = items[i].sequence_id.and_then(|sid| db.sequences.iter().find(|s| s.id == sid)).cloned() {
                    let day = day_of(at);
                    let wd = day.weekday().num_days_from_monday() as usize;
                    let ads = self.build_sequence_items(db, &seq, &day.format("%Y-%m-%d").to_string(), seq.time as usize / 3600, wd);
                    at += air_length(&ads);
                    out.extend(ads);
                    continue;
                }
            }
            at += air_time(&items[i]);
            out.push(items[i].clone());
        }
        out
    }

    // ------------------------------------------------------------ horaires

    /// Séquences horaires, playlists à horaire fixe et événements.
    pub fn schedule_tick(&mut self, db: &mut Database, audio: &Audio) {
        let now = crate::ntp::now();
        let sod = now.num_seconds_from_midnight();
        self.overdue(db, now);
        self.hour_again = autumn_again(now);
        // Juste après minuit : ce qui était prévu à 23:59 et n'a pas encore pu partir appartient à la veille.
        if sod < 90 {
            if let Some(eve) = now.date_naive().pred_opt() {
                self.schedule_day(db, audio, eve, sod + 86400, false);
            }
        }
        self.schedule_day(db, audio, now.date_naive(), sod, false);
        // Passage à l'heure d'été : ce qui était prévu pendant l'heure qui n'existe pas passe une heure plus tard.
        let skipped = spring_gap(now);
        if skipped > 0 && sod >= skipped {
            self.schedule_day(db, audio, now.date_naive(), sod - skipped, true);
        }
    }

    /// Ce qui était prévu pendant que RT One ne regardait pas l'heure (arrêté, en veille, bloqué) et dont le délai de
    /// 90 s est passé : la question est posée, au lieu de le perdre en silence.
    fn overdue(&mut self, db: &mut Database, now: chrono::DateTime<Local>) {
        let t = now.timestamp();
        self.missed.retain(|m| !m.late || t - m.at < LATE_MAX * 2);
        let Some(seen) = self.seen.replace(t) else { return };
        let (from, to) = (seen.max(t - LATE_MAX), t - 90);
        if to <= from {
            return;
        }
        self.catch_up(db, t, Some(seen), None, self.mode == Mode::Automatic);
        let at = |t: i64| chrono::DateTime::from_timestamp(t, 0).map(|d| d.with_timezone(&Local));
        let (Some(first), Some(last)) = (at(from), at(to)) else { return };
        let mut found: Vec<(i64, crate::missed::What, String, usize)> = vec![];
        let mut day = first.date_naive();
        while day <= last.date_naive() {
            let today = day.format("%Y-%m-%d").to_string();
            let wd = day.weekday().num_days_from_monday() as usize;
            let a = if day == first.date_naive() { first.num_seconds_from_midnight() as i64 } else { -1 };
            let b = if day == last.date_naive() { last.num_seconds_from_midnight() as i64 } else { 86_399 };
            let due = |time: i64, done: &str| time > a && time <= b && done != fired(&today, time);
            if db.settings.sequences_enabled {
                for s in &mut db.sequences {
                    if s.enabled && s.days.get(wd).copied().unwrap_or(true) && date_in(&today, &s.start_date, &s.end_date) && due(s.time as i64, &s.last_fired) {
                        s.last_fired = fired(&today, s.time as i64);
                        found.push((s.time as i64, crate::missed::What::Ad(s.clone()), today.clone(), wd));
                    }
                }
            }
            if db.settings.playlists_enabled {
                for p in &mut db.playlists {
                    let time = (p.start_minute * 60 + p.start_second) as i64;
                    if !p.items.is_empty() && p.airs_on(&today, wd) && due(time, &p.last_fired) {
                        p.last_fired = fired(&today, time);
                        // La dernière aurait remplacé les précédentes.
                        found.retain(|f| !matches!(f.1, crate::missed::What::Playlist(_)));
                        found.push((time, crate::missed::What::Playlist(p.clone()), today.clone(), wd));
                    }
                }
            }
            if db.settings.events_enabled {
                for i in 0..db.events.len() {
                    let e = &db.events[i];
                    let (mut time, _) = e.slot(&today, b);
                    if e.hourly && time > b {
                        time -= 3600;
                    }
                    if e.enabled && e.on_day(&today, wd) && self.permits(e) && due(time, &e.last_fired) {
                        let real = event_on(&db.events, e, day);
                        db.events[i].last_fired = fired(&today, time);
                        found.push((time, crate::missed::What::Event(real), today.clone(), wd));
                    }
                }
            }
            let Some(next) = day.succ_opt() else { break };
            day = next;
        }
        for (time, what, today, wd) in found {
            let title = what.title();
            let t = tf!("Prévu à {}, non diffusé : {title}", fmt_hms(time));
            crate::logger::log("SCHEDULE", &t);
            self.requests.push(Request::Message(t));
            self.ask_late(db, what, time as u32, (&today, wd));
        }
    }

    /// Coupe ce qui passe, au nom du programme.
    fn cut_to_next(&mut self, db: &mut Database, audio: &Audio) {
        self.trigger_next(db, audio, true);
        (self.cut_now, self.in_turn) = (true, 0);
    }

    /// L'agenda commencé, dont la suite est en tête de file.
    fn news_on_air(&self) -> Option<u64> {
        self.decks.iter().filter(|d| !matches!(d.role, Role::Cart | Role::Preview | Role::Overlay)).find_map(|d| d.item.news).map(|r| r.block)
    }

    /// L'écran publicitaire commencé.
    pub fn ads_on_air(&self) -> Option<u64> {
        self.current().and_then(|d| d.item.sequence_id)
    }

    /// Première place libre : derrière ce qui est verrouillé, l'écran publicitaire et l'agenda déjà commencés.
    pub fn next_place(&self, queue: &[PlaylistItem]) -> usize {
        let at = after_ads(queue);
        let Some(block) = self.news_on_air() else { return at };
        at + queue[at..].iter().take_while(|i| i.news.is_some_and(|r| r.block == block)).count()
    }

    /// La place demandée, ou la première ensuite qui ne coupe ni écran publicitaire ni agenda.
    pub fn free_place(&self, queue: &[PlaylistItem], at: usize) -> usize {
        let mut at = at.max(self.next_place(queue)).min(queue.len());
        while inside_ads(queue, at) || inside_news(queue, at) {
            at += 1;
        }
        at
    }

    /// Une playlist prend la place de la précédente : restent le verrouillé, les publicités et l'agenda commencé.
    fn make_room(&self, queue: &mut Vec<PlaylistItem>) {
        let block = self.news_on_air();
        queue.retain(|i| stays_on_replace(i) || i.news.is_some_and(|r| Some(r.block) == block));
    }

    /// Ce qui passe ou attend est-il protégé contre les interruptions ?
    fn protected(&self, db: &Database) -> bool {
        db.queue.iter().any(|i| i.guarded) || self.current().is_some_and(|d| d.item.guarded)
    }

    /// Place en tête de `n` objets à diffuser tout de suite : derrière ce qui est prévu à la même seconde et vient de partir.
    /// `cuts` : l'objet en cours est coupé pour eux ; sinon ils attendent la fin d'un écran ou d'un agenda commencé.
    fn front_place(&mut self, queue: &[PlaylistItem], n: usize, cuts: bool) -> usize {
        if !self.cut_now {
            return if cuts { locked_head_len(queue) } else { self.next_place(queue) };
        }
        let at = (self.next_place(queue) + self.in_turn).min(queue.len());
        self.in_turn += n;
        at
    }

    /// Programme du jour `day`. `sod` : secondes depuis son début, au-delà de 86400 une fois minuit passé.
    /// `skipped` : heure sautée au passage à l'heure d'été ; les événements de chaque heure n'y ont pas de rattrapage.
    fn schedule_day(&mut self, db: &mut Database, audio: &Audio, day: NaiveDate, sod: u32, skipped: bool) {
        (self.cut_now, self.in_turn) = (false, 0);
        self.together.clear();
        let today = day.format("%Y-%m-%d").to_string();
        let wd = day.weekday().num_days_from_monday() as usize;
        // Pour les événements de toutes les heures : la dernière heure du jour, pas la première du lendemain.
        let slot_at = sod.min(86399) as i64;
        let hour = slot_at as usize / 3600;
        let window = 90u32;
        let fires = |time: u32, last: &str| sod >= time && sod < time + window && last != fired(&today, time as i64);

        let ask = self.asks(db, |e| {
            let (at, _) = e.slot(&today, slot_at);
            e.enabled && self.permits(e) && e.on_day(&today, wd) && fires(at as u32, &e.last_fired) && event_on(&db.events, e, day).action == EventAction::StartAutomation
        });

        // Expiration automatique des Rotation Hits après leur durée configurée
        for s in db.songs.iter_mut() {
            if s.hitlist && !s.hit_until.is_empty() && today > s.hit_until {
                s.hitlist = false;
                let until = std::mem::take(&mut s.hit_until);
                crate::logger::log("HIT", &format!("Fin de Rotation Hits pour « {} - {} » (expiré le {until})", s.artist, s.title));
            }
        }

        // Séquences horaires (publicité) — contrôlé par l'interrupteur Publicité
        if db.settings.sequences_enabled {
            let mut to_fire = vec![];
            for (i, s) in db.sequences.iter().enumerate() {
                if s.enabled && s.days.get(wd).copied().unwrap_or(true) && date_in(&today, &s.start_date, &s.end_date) && fires(s.time, &s.last_fired) {
                    to_fire.push(i);
                }
            }
            for i in to_fire {
                db.sequences[i].last_fired = fired(&today, db.sequences[i].time as i64);
                let seq = db.sequences[i].clone();
                if ask && self.ask(db, crate::missed::What::Ad(seq.clone()), seq.time, (&today, wd)) {
                    continue;
                }
                // Aucun spot à diffuser aujourd'hui : ni jingle seul, ni coupure de la chanson.
                // Prévues ensemble, elles passent ensemble, celle d'un événement de la même seconde aussi.
                let mut together = std::mem::take(&mut self.together);
                let called = self.call_ads(db, &seq, (&today, hour, wd), &mut together);
                self.together = together;
                let Some(mut items) = called else { continue };
                let cut = self.may_cut(db, true) && !self.cut_now;
                let (first_uid, count) = (items.first().map(|it| it.uid), items.len());
                let mut schedule_force = false;
                match seq.timing {
                    EventTiming::Overlay => {
                        self.overlay_ads(db, audio, items);
                    }
                    EventTiming::Last => {
                        db.queue.extend(items);
                        schedule_force = !seq.forced && seq.max_wait_secs > 0;
                    }
                    EventTiming::AtPosition => {
                        let idx = self.free_place(&db.queue, seq.position.saturating_sub(1));
                        let mut tail = db.queue.split_off(idx);
                        db.queue.append(&mut items);
                        db.queue.append(&mut tail);
                        schedule_force = !seq.forced && seq.max_wait_secs > 0;
                    }
                    EventTiming::Immediate => {
                        let base = self.front_place(&db.queue, items.len(), cut && (seq.forced || seq.max_wait_secs == 0));
                        let mut tail = db.queue.split_off(base);
                        db.queue.append(&mut items);
                        db.queue.append(&mut tail);
                        if !seq.forced && seq.max_wait_secs > 0 {
                            schedule_force = true;
                        } else if cut {
                            self.cut_to_next(db, audio);
                        }
                    }
                    EventTiming::First => {
                        let base = self.front_place(&db.queue, items.len(), cut && seq.forced);
                        for (k, it) in items.into_iter().enumerate() {
                            db.queue.insert(base + k, it);
                        }
                        if seq.forced && cut {
                            self.cut_to_next(db, audio);
                        } else if seq.max_wait_secs > 0 {
                            schedule_force = true;
                        }
                    }
                }
                if seq.forced && cut && !matches!(seq.timing, EventTiming::Overlay | EventTiming::Immediate | EventTiming::First) {
                    // Tout le bloc passe maintenant, derrière ce qui est verrouillé en tête, et non ce qui se trouvait avant lui.
                    if let Some(at) = first_uid.and_then(|u| db.queue.iter().position(|i| i.uid == u)) {
                        let base = locked_head_len(&db.queue).min(at);
                        db.queue[base..at + count].rotate_right(count);
                    }
                    self.cut_to_next(db, audio);
                } else if schedule_force {
                    if let Some(uid) = first_uid {
                        self.forced_events.push((uid, Instant::now() + std::time::Duration::from_secs(seq.max_wait_secs as u64)));
                    }
                }
                self.requests.push(Request::Message(tf!("Publicité chargée : {}", seq.title)));
            }
        }

        // Playlists à horaire fixe — contrôlé par l'interrupteur Playlist
        if db.settings.playlists_enabled {
            let mut to_fire = vec![];
            for (i, p) in db.playlists.iter().enumerate() {
                let fire_sec = p.start_minute * 60 + p.start_second;
                if p.airs_on(&today, wd) && fires(fire_sec, &p.last_fired) {
                    to_fire.push(i);
                }
            }
            if !to_fire.is_empty() {
                // Marque toutes les playlists candidates comme déclenchées aujourd'hui
                // pour éviter qu'une playlist secondaire n'écrase la prioritaire au tick suivant.
                for &i in &to_fire {
                    let p = &mut db.playlists[i];
                    p.last_fired = fired(&today, (p.start_minute * 60 + p.start_second) as i64);
                }
                // Une playlist vide ne prend pas la place d'une autre, prévue à la même heure.
                if to_fire.iter().any(|i| !db.playlists[*i].items.is_empty()) {
                    to_fire.retain(|i| !db.playlists[*i].items.is_empty());
                }
                // Prévues à des heures différentes et traitées ensemble après un blocage : dans l'ordre, comme sans lui.
                let clock = |i: &usize| db.playlists[*i].start_minute * 60 + db.playlists[*i].start_second;
                let mut groups: std::collections::BTreeMap<u32, Vec<usize>> = Default::default();
                to_fire.iter().for_each(|i| groups.entry(clock(i)).or_default().push(*i));
                for same in groups.into_values() {
                    // Priorité : date de début précise > date de fin précise > jours de diffusion seuls.
                    let winner = *same
                        .iter()
                        .max_by_key(|&&i| {
                            let p = &db.playlists[i];
                            p.date_prio()
                        })
                        .unwrap();
                    let p = db.playlists[winner].clone();
                    let clock = |p: &SavedPlaylist| p.start_minute * 60 + p.start_second;
                    for l in same.iter().filter(|i| **i != winner).map(|i| &db.playlists[*i]).filter(|l| clock(l) == clock(&p)) {
                        let t = tf!("Playlist « {} » non diffusée : « {} » est prévue à la même heure", l.title, p.title);
                        crate::logger::log("SCHEDULE", &t);
                        self.requests.push(Request::Message(t));
                    }
                    // Remplace la playlist précédente (les séquences pub en attente restent en tête)
                    if !(ask && self.ask(db, crate::missed::What::Playlist(p.clone()), p.start_minute * 60 + p.start_second, (&today, wd))) {
                        if !p.items.is_empty() {
                            self.requests.push(Request::Message(tf!("Playlist chargée : {}", p.title)));
                        }
                        self.load_scheduled(db, &p);
                    }
                }
            }
        }

        // Lancement forcé des événements ayant dépassé leur délai d'attente maximal.
        if !self.forced_events.is_empty() {
            let now = Instant::now();
            let mut due_uid: Option<u64> = None;
            let mut keep = Vec::new();
            for (uid, deadline) in self.forced_events.drain(..) {
                if !db.queue.iter().any(|it| it.uid == uid) {
                    continue;
                }
                if due_uid.is_none() && now >= deadline {
                    due_uid = Some(uid);
                } else {
                    keep.push((uid, deadline));
                }
            }
            self.forced_events = keep;
            self.forced_blocks.retain(|u, _| Some(*u) == due_uid || self.forced_events.iter().any(|f| f.0 == *u));
            let block = due_uid.and_then(|u| self.forced_blocks.remove(&u)).unwrap_or_default();
            if let Some(uid) = due_uid {
                if let Some(pos) = db.queue.iter().position(|it| it.uid == uid) {
                    let ad = db.queue[pos].sequence_id.is_some();
                    // Un agenda ou une séquence publicitaire passe devant en entier.
                    let first = &db.queue[pos];
                    let n = 1 + db.queue[pos + 1..].iter().take_while(|x| x.news.is_some_and(|r| r.block_of(first)) || block.contains(&x.uid) || (ad && x.sequence_id == first.sequence_id)).count();
                    if self.may_cut(db, ad) {
                        // Un objet verrouillé en première place garde la sienne : le reste passe juste derrière lui.
                        let to = locked_head_len(&db.queue).min(pos);
                        db.queue[to..pos + n].rotate_right(n);
                        self.cut_to_next(db, audio);
                    } else if !(if ad { db.settings.force_ads } else { db.settings.force_events }) {
                        // Forçage désactivé : le suivant, sans couper ce qui passe.
                        let to = self.next_place(&db.queue).min(pos);
                        db.queue[to..pos + n].rotate_right(n);
                        crate::logger::log("SCHEDULE", &format!("Forçage désactivé : « {} » passera à la fin de l'objet en cours", db.queue[to].title));
                    } else {
                        // Mode manuel : pas de forçage automatique — affiche le même pop-up que pour un événement programmé.
                        let it = db.queue[pos].clone();
                        // Tout le bloc de la publicité, ou l'objet seul.
                        let queued = db.queue[pos..].iter().take_while(|x| x.uid == uid || block.contains(&x.uid) || (x.sequence_id.is_some() && x.sequence_id == it.sequence_id) || x.news.is_some_and(|r| r.block_of(&it))).map(|x| x.uid).collect();
                        let now_dt = crate::ntp::now();
                        let day = (now_dt.format("%Y-%m-%d").to_string(), now_dt.weekday().num_days_from_monday() as usize, now_dt.hour() as usize);
                        let what = if let Some(seq) = it.sequence_id.and_then(|sid| db.sequences.iter().find(|s| s.id == sid)).cloned() {
                            crate::missed::What::Ad(seq)
                        } else {
                            crate::missed::What::Event(Event {
                                name: it.title.clone(),
                                action: match (it.news, &it.command) {
                                    (Some(r), _) => EventAction::LoadNews(r.news),
                                    (_, Some(Command::News { id, .. })) => EventAction::LoadNews(*id),
                                    _ => EventAction::PlayFile(it.path.clone()),
                                },
                                timing: EventTiming::Immediate,
                                ..Default::default()
                            })
                        };
                        crate::logger::log("SCHEDULE", &format!("Mode manuel : forçage ignoré pour « {} », attente d'une réponse", it.title));
                        self.missed.push(crate::missed::Missed {
                            what,
                            title: it.title,
                            at: now_dt.timestamp(),
                            day,
                            queued,
                            late: false,
                        });
                    }
                }
            }
        }

        // Événements précis
        if db.settings.events_enabled {
            let mut to_fire = vec![];
            for (i, e) in db.events.iter().enumerate() {
                let (at, key) = e.slot(&today, slot_at);
                // La seconde fois la même heure est un autre passage.
                let key = if self.hour_again && e.hourly { format!("{key} bis") } else { key };
                if e.enabled && !(skipped && e.hourly) && e.on_day(&today, wd) && fires(at as u32, "") && e.last_fired != key && self.held.get(&e.id) != Some(&key) {
                    to_fire.push((i, key));
                }
            }
            for (i, key) in to_fire {
                if !self.permits(&db.events[i]) {
                    // Pas noté comme exécuté, mais pas rattrapé non plus si la boucle reprend une minute plus tard.
                    self.held.insert(db.events[i].id, key);
                    self.held_back(&event_on(&db.events, &db.events[i], day));
                    continue;
                }
                db.events[i].last_fired = key;
                let e = event_on(&db.events, &db.events[i], day);
                if e.alternate {
                    crate::logger::log("SCHEDULE", &format!("Alternance : « {} » de {} diffuse « {} » ({})", e.name, fmt_at(e.hourly, e.time), e.comment, e.action.label()));
                }
                let at = e.slot(&today, slot_at).0 as u32;
                if !(ask && self.ask(db, crate::missed::What::Event(e.clone()), at, (&today, wd))) {
                    self.run_event(db, audio, &e);
                }
            }
        }
        // « Couper la diffusion en cours » d'une playlist de la même heure : c'est déjà fait.
        if self.cut_now {
            self.jump = false;
        }
        (self.cut_now, self.in_turn) = (false, 0);
    }

    pub fn run_event(&mut self, db: &mut Database, audio: &Audio, e: &Event) {
        self.run_event_from(db, audio, e, &mut vec![]);
    }

    /// `trail` : les événements déjà déclenchés par celui-ci, pour que deux renvois croisés ne tournent pas sans fin.
    fn run_event_from(&mut self, db: &mut Database, audio: &Audio, e: &Event, trail: &mut Vec<u64>) {
        let cut = self.may_cut(db, false) && !self.cut_now;
        // Le fichier daté se cherche maintenant ; il passe ensuite comme un fichier choisi à la main.
        let found = match &e.action {
            EventAction::DatedFile(what) => match self.picker.dated_now(db, what) {
                Ok(f) => Some(EventAction::PlayFile(f)),
                Err(want) => {
                    self.no_dated(&want);
                    return;
                }
            },
            _ => None,
        };
        let item = match found.as_ref().unwrap_or(&e.action) {
            EventAction::Nothing | EventAction::DatedFile(_) => None,
            EventAction::PlayFile(p) => {
                let d = crate::audio::quick_duration(p).unwrap_or(10.0);
                Some(PlaylistItem {
                    note: t!("Evénement").into(),
                    event: true,
                    lock_first: e.lock_first && e.timing != EventTiming::Overlay,
                    ..chosen_item(db, &self.event_points, p, d)
                })
            }
            EventAction::LoadPlaylist { id, insert } => {
                self.event_list(db, audio, e, (*id, *insert, false), cut);
                None
            }
            EventAction::LoadTemplate { id, insert } => {
                self.event_list(db, audio, e, (*id, *insert, true), cut);
                None
            }
            EventAction::LoadSequence(_) if !db.settings.sequences_enabled => {
                self.requests.push(Request::Message(tf!("Événement « {} » sauté : la publicité est désactivée", e.name)));
                None
            }
            EventAction::LoadSequence(id) => {
                if let Some(seq) = db.sequences.iter().find(|s| s.id == *id).cloned() {
                    let now_dt = crate::ntp::now();
                    let today = now_dt.format("%Y-%m-%d").to_string();
                    let wd = now_dt.weekday().num_days_from_monday() as usize;
                    let hour = now_dt.hour() as usize;
                    let mut together = std::mem::take(&mut self.together);
                    let called = self.call_ads(db, &seq, (&today, hour, wd), &mut together);
                    self.together = together;
                    if let Some(mut items) = called {
                        let first_uid = items.first().map(|it| it.uid);
                        let mut schedule_force = false;
                        match e.timing {
                            EventTiming::Overlay => self.overlay_ads(db, audio, items),
                            EventTiming::Last => {
                                db.queue.extend(items);
                                schedule_force = e.max_wait_secs > 0;
                            }
                            EventTiming::AtPosition => {
                                let idx = self.free_place(&db.queue, e.position.saturating_sub(1));
                                let mut tail = db.queue.split_off(idx);
                                db.queue.append(&mut items);
                                db.queue.append(&mut tail);
                                schedule_force = e.max_wait_secs > 0;
                            }
                            EventTiming::Immediate => {
                                let base = self.front_place(&db.queue, items.len(), cut && e.max_wait_secs == 0);
                                let mut tail = db.queue.split_off(base);
                                db.queue.append(&mut items);
                                db.queue.append(&mut tail);
                                if e.max_wait_secs > 0 {
                                    schedule_force = true;
                                } else if cut {
                                    self.cut_to_next(db, audio);
                                }
                            }
                            _ => {
                                let base = self.next_place(&db.queue);
                                let mut tail = db.queue.split_off(base);
                                db.queue.append(&mut items);
                                db.queue.append(&mut tail);
                                schedule_force = e.max_wait_secs > 0;
                            }
                        }
                        if schedule_force {
                            if let Some(uid) = first_uid {
                                self.forced_events.push((uid, Instant::now() + std::time::Duration::from_secs(e.max_wait_secs as u64)));
                            }
                        }
                    }
                } else {
                    self.no_target(e);
                }
                None
            }
            EventAction::LoadNews(id) => {
                let row = db.news_row(*id).filter(|_| db.news_open(*id, crate::ntp::now().naive_local()));
                if row.is_none() {
                    let name = db.bulletin(*id).map_or(e.name.clone(), |b| b.name.clone());
                    self.no_news(db, *id, &name);
                }
                row.map(|it| PlaylistItem { event: true, ..it })
            }
            EventAction::TriggerEvent(target_id) => {
                trail.push(e.id);
                if trail.contains(target_id) {
                    crate::logger::log("ERROR", &format!("Événement « {} » : les événements se déclenchent en rond, arrêt", e.name));
                    self.requests.push(Request::Message(tf!("Événement « {} » : il se déclenche lui-même en boucle", e.name)));
                } else if let Some(other) = db.events.iter().find(|ev| ev.id == *target_id).cloned() {
                    if self.permits_or_tells(&other) {
                        self.run_event_from(db, audio, &other, trail);
                    }
                } else {
                    self.no_target(e);
                }
                None
            }
            EventAction::StartAutomation => {
                self.set_mode(Mode::Automatic);
                None
            }
            EventAction::StopAutomation => {
                (self.mode, self.chain_on) = (Mode::Manual, None);
                None
            }
            EventAction::StartRecorder(r) => {
                if r.name.trim().is_empty() && r.id.is_none() {
                    self.requests.push(Request::StartRecorder);
                } else {
                    self.requests.push(Request::StartRec(r.clone()));
                }
                None
            }
            EventAction::StopRecorder(r) => {
                if r.name.trim().is_empty() && r.id.is_none() {
                    self.requests.push(Request::StopRecorder);
                } else {
                    self.requests.push(Request::StopRec(r.clone()));
                }
                None
            }
            EventAction::SetEnabled { target, id, enabled } => {
                match target {
                    ToggleTarget::Playlist => {
                        if let Some(p) = db.playlists.iter_mut().find(|p| p.id == *id) {
                            p.scheduled = *enabled;
                        } else {
                            self.no_target(e);
                        }
                    }
                    ToggleTarget::Sequence => {
                        if *id == 0 {
                            db.settings.sequences_enabled = *enabled;
                        } else if let Some(s) = db.sequences.iter_mut().find(|s| s.id == *id) {
                            s.enabled = *enabled;
                        } else {
                            self.no_target(e);
                        }
                    }
                    ToggleTarget::Event => {
                        if let Some(ev) = db.events.iter_mut().find(|ev| ev.id == *id) {
                            ev.enabled = *enabled;
                        } else {
                            self.no_target(e);
                        }
                    }
                }
                None
            }
            EventAction::SetEncoder { index, enabled } => {
                self.requests.push(Request::SetEncoder { index: *index, enabled: *enabled });
                None
            }
            EventAction::ClearQueue => {
                self.apply_command(db, &Command::ClearQueue, &mut 0);
                None
            }
            EventAction::FitLast => {
                self.fit_last = true;
                None
            }
            EventAction::LaunchProgram { path, args } => {
                if let Err(err) = launch(path, args) {
                    self.requests.push(Request::Message(tf!("Événement « {} » : impossible de lancer « {} » ({err})", e.name, path.trim())));
                }
                None
            }
            EventAction::Run(list) => {
                self.run_actions_next(db, list);
                None
            }
            EventAction::TimeStretch { hourly, at } => {
                self.start_stretch(db, *hourly, *at);
                None
            }
        };
        if let Some(mut it) = item {
            let uid = db.new_id();
            it.uid = uid;
            // Un agenda a plusieurs objets : il ne se superpose pas.
            let timing = if it.kind == ItemKind::Command && e.timing == EventTiming::Overlay { EventTiming::First } else { e.timing };
            match timing {
                EventTiming::Overlay => {
                    it.mix = MixMode::Superpose;
                    self.start_overlay(db, audio, it);
                }
                EventTiming::First => {
                    let pos = if it.lock_first { 0 } else { self.next_place(&db.queue) };
                    db.queue.insert(pos, it);
                    if e.max_wait_secs > 0 {
                        self.forced_events.push((uid, Instant::now() + std::time::Duration::from_secs(e.max_wait_secs as u64)));
                    }
                }
                EventTiming::Last => {
                    if it.lock_first {
                        db.queue.insert(0, it);
                    } else {
                        db.queue.push(it);
                    }
                    if e.max_wait_secs > 0 {
                        self.forced_events.push((uid, Instant::now() + std::time::Duration::from_secs(e.max_wait_secs as u64)));
                    }
                }
                EventTiming::AtPosition => {
                    let pos = if it.lock_first {
                        0
                    } else {
                        self.free_place(&db.queue, e.position.saturating_sub(1))
                    };
                    db.queue.insert(pos, it);
                    if e.max_wait_secs > 0 {
                        self.forced_events.push((uid, Instant::now() + std::time::Duration::from_secs(e.max_wait_secs as u64)));
                    }
                }
                EventTiming::Immediate => {
                    let pos = if it.lock_first { 0 } else { self.front_place(&db.queue, 1, cut && e.max_wait_secs == 0) };
                    db.queue.insert(pos, it);
                    if e.max_wait_secs > 0 {
                        self.forced_events.push((uid, Instant::now() + std::time::Duration::from_secs(e.max_wait_secs as u64)));
                    } else if cut {
                        self.cut_to_next(db, audio);
                    }
                }
            }
        }
        db.history.push(LogEntry {
            when: crate::ntp::now().timestamp(),
            title: tf!("Evénement : {}", e.name),
            kind: ItemKind::Command,
            props: e.action.label(),
            song_id: None,
            path: String::new(),
            ad: None,
        });
        trim_history(db);
    }

    /// Playlist ou modèle appelé par un événement, avec son mode et son délai avant forçage.
    fn event_list(&mut self, db: &mut Database, audio: &Audio, e: &Event, (id, insert, template): (u64, QueueInsert, bool), cut: bool) {
        let Some(p) = db.playlists.iter().find(|p| p.id == id).cloned() else {
            self.no_target(e);
            return;
        };
        let now = e.timing == EventTiming::Immediate;
        // À diffuser tout de suite ou à une place précise : « à la fin » n'aurait pas de sens.
        let placed = e.timing == EventTiming::AtPosition && insert != QueueInsert::Replace;
        let to = match insert {
            QueueInsert::Back if now => QueueInsert::Front,
            _ if placed || (e.timing == EventTiming::Last && insert != QueueInsert::Replace) => QueueInsert::Back,
            i => i,
        };
        // Celle en cours est protégée : la nouvelle attend sa fin, sans rien couper.
        let waits = to == QueueInsert::Replace && self.protected(db);
        let uids = self.insert_playlist_or_template(db, &p, to, template);
        // Rien n'a été chargé : rien n'est coupé.
        let Some(first) = uids.first().copied() else { return };
        if waits {
            self.requests.push(Request::Message(tf!("« {} » passera après la playlist protégée", p.title)));
            return;
        }
        if placed {
            let n = uids.len();
            let at = self.free_place(&db.queue[..db.queue.len() - n], e.position.saturating_sub(1));
            db.queue[at..].rotate_right(n);
        }
        if self.cut_now && to == QueueInsert::Front {
            // Derrière ce qui est parti à la même seconde, sans le couper en deux.
            let base = db.queue.iter().position(|i| i.uid == first).unwrap_or(0);
            let block: Vec<PlaylistItem> = db.queue.drain(base..base + uids.len()).collect();
            let at = self.front_place(&db.queue, block.len(), true);
            db.queue.splice(at..at, block);
        }
        if e.max_wait_secs > 0 {
            self.forced_events.push((first, Instant::now() + Duration::from_secs(e.max_wait_secs as u64)));
            self.forced_blocks.insert(first, uids);
        } else if now && cut {
            self.cut_to_next(db, audio);
            // Le reste de la playlist passe avant ce qui est prévu à la même seconde.
            let end = db.queue.iter().rposition(|i| uids.contains(&i.uid)).map_or(0, |i| i + 1);
            self.in_turn = end.saturating_sub(self.next_place(&db.queue));
        }
    }

    fn no_target(&mut self, e: &Event) {
        let t = tf!("Événement « {} » sans effet : ce qu'il vise a été supprimé", e.name);
        crate::logger::log("ERROR", &t);
        self.requests.push(Request::Message(t));
    }

    /// Un écran publicitaire par-dessus ce qui passe.
    fn overlay_ads(&mut self, db: &mut Database, audio: &Audio, items: Vec<PlaylistItem>) {
        for mut it in items {
            if matches!(it.kind, ItemKind::SequenceMarker | ItemKind::Command | ItemKind::Comment) {
                continue;
            }
            it.mix = MixMode::Superpose;
            self.over_line.push_back(it);
        }
        self.over_next(db, audio);
    }

    /// Les objets superposés passent l'un après l'autre. Un passage n'est noté que si le son est vraiment parti.
    fn over_next(&mut self, db: &mut Database, audio: &Audio) {
        let busy = |d: &Deck, uid: u64| d.role == Role::Overlay && d.item.uid == uid && d.fade.is_none() && d.pos() < d.item.marks.end;
        while !self.paused && !self.over_line.is_empty() {
            if self.over_now.is_some_and(|u| self.decks.iter().any(|d| busy(d, u))) {
                return;
            }
            let Some(it) = self.over_line.pop_front() else { return };
            self.over_now = self.start_overlay(db, audio, it);
        }
    }

    /// Lance un objet par-dessus ce qui passe. `None` : son fichier manque ou ne se lit pas, et l'opérateur est prévenu.
    fn start_overlay(&mut self, db: &mut Database, audio: &Audio, mut it: PlaylistItem) -> Option<u64> {
        let mut media = self.fetch(db, &mut it);
        if media.is_none() || !readable(audio, &mut it, &mut media) {
            let t = tf!("« {} » non diffusé : fichier introuvable ou illisible", it.title);
            crate::logger::log("ERROR", &format!("{t} (path={})", it.path));
            self.requests.push(Request::Message(t));
            return None;
        }
        let s = it.marks.start;
        self.decks.push(Deck::with(it.clone(), Role::Overlay, audio, s, 0.0, media));
        crate::airlog::aired(db, &it);
        push_history(db, &it, crate::ntp::now().timestamp());
        Some(it.uid)
    }

    /// Tire au sort un fichier valable du client. Écarte, tant qu'il en reste d'autres, les fichiers
    /// introuvables, ceux au maximum quotidien, ceux déjà dans l'écran et le dernier diffusé.
    fn draw_ad(&mut self, db: &Database, client: u64, taken: &[u64], (today, wd, hour): (&str, usize, usize)) -> Option<u64> {
        let mut files = db.open_files(client, today, wd, hour);
        let last = self.last_ads.get(&client).copied();
        let mut prefer = |ok: &dyn Fn(&Spot) -> bool| {
            if files.iter().any(|s| ok(s)) {
                files.retain(|s| ok(s));
            }
        };
        prefer(&|s| file_present(&s.path, &mut u32::MAX.clone()));
        prefer(&|s| s.max_per_day == 0 || s.plays_date != today || s.plays_today < s.max_per_day);
        prefer(&|s| !taken.contains(&s.id));
        prefer(&|s| Some(s.id) != last);
        let k = self.rng.range(files.len());
        files.get(k).map(|s| s.id)
    }

    /// Ce qui est forcé peut-il couper l'objet en cours ? Jamais en manuel, ni quand une action l'a désactivé.
    fn may_cut(&self, db: &Database, ad: bool) -> bool {
        self.mode == Mode::Automatic && if ad { db.settings.force_ads } else { db.settings.force_events }
    }

    /// Bloc d'une séquence appelée à son heure, par un événement ou par une réponse. Il prend la place des blocs
    /// appelés avant lui et pas encore commencés, sauf ceux de `together`. `None` : aucune publicité à diffuser.
    pub fn call_ads(&mut self, db: &mut Database, seq: &Sequence, (today, hour, wd): (&str, usize, usize), together: &mut Vec<u64>) -> Option<Vec<PlaylistItem>> {
        // Retirés d'abord : une publicité qui attendait compte dans son maximum quotidien.
        let before = (db.queue.clone(), db.called_ads.clone());
        db.called_ads.retain(|u| db.queue.iter().any(|i| i.uid == *u));
        let mut gone = vec![];
        if db.settings.ads_single {
            for uid in db.called_ads.iter().filter(|u| !together.contains(u)) {
                let Some(s) = db.queue.iter().position(|i| i.uid == *uid) else { continue };
                let sid = db.queue[s].sequence_id;
                let n = db.queue[s + 1..].iter().take_while(|i| i.sequence_id.is_some() && i.sequence_id == sid && i.kind != ItemKind::SequenceMarker).count();
                gone.push(db.queue[s].title.clone());
                db.queue.drain(s..=s + n);
            }
        }
        let items = self.build_sequence_items(db, seq, today, hour, wd);
        if !items.iter().any(|i| i.kind == ItemKind::Spot) {
            (db.queue, db.called_ads) = before;
            return None;
        }
        for t in gone {
            crate::logger::log("SCHEDULE", &format!("Publicité « {t} » retirée sans être diffusée : « {} » la remplace", seq.title));
        }
        db.called_ads.push(items[0].uid);
        together.push(items[0].uid);
        Some(items)
    }

    pub fn build_sequence_items(&mut self, db: &mut Database, seq: &Sequence, today: &str, hour: usize, wd: usize) -> Vec<PlaylistItem> {
        let mut out = vec![];
        let uid = db.new_id();
        out.push(PlaylistItem {
            uid,
            kind: ItemKind::SequenceMarker,
            title: format!("{} {}", fmt_hms(seq.time as i64), seq.title),
            sequence_id: Some(seq.id),
            ..Default::default()
        });
        let mut spots: Vec<Spot> = vec![];
        // Alternance quotidienne entre les séquences actives portant le même nom.
        let source_seq: Sequence = match chrono::NaiveDate::parse_from_str(today, "%Y-%m-%d") {
            Ok(d) => db.sequence_source(seq, d).clone(),
            Err(_) => seq.clone(),
        };
        let placed = db.placed_in(source_seq.id, today);
        let ids = db.sequence_spots(&source_seq, &placed, today, wd, hour);
        let mut taken: Vec<u64> = ids.iter().copied().filter(|id| random_client(*id).is_none()).collect();
        for id in ids {
            // « Fichier au hasard » : choisi maintenant, à chaque passage de la séquence.
            let sid = match random_client(id) {
                Some(client) => match self.draw_ad(db, client, &taken, (today, wd, hour)) {
                    Some(drawn) => drawn,
                    None => continue,
                },
                None => id,
            };
            taken.push(sid);
            if let Some(sp) = db.spots.iter().find(|s| s.id == sid) {
                // Diffusées aujourd'hui, plus celles qui attendent déjà. Le compteur avance au passage à l'antenne.
                let aired = if sp.plays_date == today { sp.plays_today } else { 0 };
                let waiting = db.queue.iter().filter(|i| i.spot_id == Some(sid)).count() + spots.iter().filter(|s| s.id == sid).count();
                // Un passage programmé à la main est dû au client : le maximum quotidien ne l'écarte pas.
                let ok = placed.contains(&id) || sp.max_per_day == 0 || aired + (waiting as u32) < sp.max_per_day;
                if ok {
                    self.last_ads.insert(sp.client_id, sid);
                    spots.push(sp.clone());
                }
            }
        }
        // positions : Premier / Dernier / Aléatoire
        spots.sort_by_key(|s| match s.position {
            0 => 0,
            1 => 3,
            _ => 1,
        });
        // « Premier » et « Dernier » gardent leur place : la rotation et le hasard se font entre eux.
        let from = spots.iter().take_while(|s| s.position == 0).count();
        let to = spots.len() - spots.iter().rev().take_while(|s| s.position == 1).count();
        let mid = &mut spots[from..to];
        if seq.rotation && mid.len() > 1 {
            mid.rotate_left(self.rng.range(mid.len()));
        }
        let free: Vec<usize> = (0..mid.len()).filter(|i| mid[*i].position == 2).collect();
        for k in (1..free.len()).rev() {
            mid.swap(free[k], free[self.rng.range(k + 1)]);
        }
        let jingle = |db: &mut Database, name: &str| {
            let uid = db.new_id();
            PlaylistItem {
                uid,
                kind: ItemKind::Jingle,
                title: name.to_string(),
                marks: Marks { end: 4.0, ..Default::default() },
                ..Default::default()
            }
        };
        let has_spots = !spots.is_empty();
        let pkg = db.packaging_by_id(seq.packaging_id).clone();
        let expand_pkg = |db: &mut Database, rng: &mut Rng, items: &[PlaylistItem]| -> Vec<PlaylistItem> {
            if items.is_empty() {
                return vec![];
            }
            let now_ts = crate::ntp::now().timestamp();
            let mut resolved = resolve_items(db, rng, items.to_vec(), now_ts, plays_on_air(db, now_ts + air_length(items)), false);
            for it in &mut resolved {
                it.uid = db.new_id();
            }
            resolved
        };
        if has_spots {
            if !pkg.before.is_empty() {
                out.extend(expand_pkg(db, &mut self.rng, &pkg.before));
            } else if !seq.jingle_before.is_empty() {
                out.push(jingle(db, &seq.jingle_before));
            }
        }
        let n_spots = spots.len();
        for (idx, sp) in spots.into_iter().enumerate() {
            out.push(PlaylistItem { uid: db.new_id(), ..spot_item(db, &sp) });
            if idx + 1 < n_spots && !pkg.between.is_empty() {
                out.extend(expand_pkg(db, &mut self.rng, &pkg.between));
            }
        }
        if has_spots {
            if !pkg.after.is_empty() {
                out.extend(expand_pkg(db, &mut self.rng, &pkg.after));
            } else if !seq.jingle_after.is_empty() && out.len() > 1 {
                out.push(jingle(db, &seq.jingle_after));
            }
        }
        // Jingles compris : tout le bloc compte comme publicité pour ses voisins.
        out.iter_mut().for_each(|i| i.sequence_id = Some(seq.id));
        out
    }
}

/// Un spot, prêt à être diffusé.
pub fn spot_item(db: &Database, sp: &Spot) -> PlaylistItem {
    let client = db.client_name(sp.client_id);
    PlaylistItem {
        kind: ItemKind::Spot,
        title: format!("{client} - {}", sp.title),
        path: sp.path.clone(),
        marks: sp.air_marks(),
        fade_out: sp.fade_out,
        points: sp.points,
        note: client,
        spot_id: Some(sp.id),
        ..Default::default()
    }
}

/// Reste en tête quand une playlist remplace la précédente : le verrouillé et les blocs de publicité, habillage compris.
pub(crate) fn stays_on_replace(i: &PlaylistItem) -> bool {
    i.lock_first || matches!(i.kind, ItemKind::Spot | ItemKind::SequenceMarker) || i.sequence_id.is_some()
}

/// Première place derrière ce qui est verrouillé et derrière une publicité déjà commencée.
fn after_ads(queue: &[PlaylistItem]) -> usize {
    let at = locked_head_len(queue);
    let running = |i: &&PlaylistItem| i.sequence_id.is_some() && i.kind != ItemKind::SequenceMarker;
    at + queue[at..].iter().take_while(running).count()
}

/// La place `at` est-elle entre deux objets d'un même écran publicitaire ?
fn inside_ads(queue: &[PlaylistItem], at: usize) -> bool {
    at > 0 && at < queue.len() && queue[at].sequence_id.is_some() && queue[at].kind != ItemKind::SequenceMarker && queue[at - 1].sequence_id == queue[at].sequence_id
}

/// La place `at` est-elle entre deux objets d'un même agenda ?
fn inside_news(queue: &[PlaylistItem], at: usize) -> bool {
    at > 0 && at < queue.len() && queue[at].news.is_some_and(|r| r.block_of(&queue[at - 1]))
}

/// Remet derrière son écran ce qui a été posé entre deux publicités, et dans son écran une publicité qui en est sortie.
/// `on_air` : l'écran déjà commencé, dont le repère est passé.
pub fn gather_ads(queue: &mut Vec<PlaylistItem>, on_air: Option<u64>) {
    let is_mark = |i: &PlaylistItem| i.kind == ItemKind::SequenceMarker;
    let marks: Vec<(usize, Option<u64>)> = queue.iter().enumerate().filter(|(_, i)| is_mark(i)).map(|(k, i)| (k, i.sequence_id)).collect();
    let mut out: Vec<PlaylistItem> = Vec::with_capacity(queue.len());
    let mut early: Vec<PlaylistItem> = vec![];
    for (k, it) in std::mem::take(queue).into_iter().enumerate() {
        let id = it.sequence_id;
        if id.is_none() || is_mark(&it) {
            out.push(it);
            if id.is_some() {
                let (mine, others): (Vec<_>, Vec<_>) = early.into_iter().partition(|e| e.sequence_id == id);
                out.extend(mine);
                early = others;
            }
        } else if let Some(j) = out.iter().rposition(|o| o.sequence_id == id) {
            out.insert(j + 1, it);
        } else if on_air != id && marks.iter().any(|m| m.0 > k && m.1 == id) {
            early.push(it);
        } else {
            out.push(it);
        }
    }
    *queue = out;
}

/// Secondes sautées par l'horloge au passage à l'heure d'été, pendant l'heure qui suit ce passage ; zéro sinon.
fn spring_gap(now: chrono::DateTime<Local>) -> u32 {
    use chrono::Offset;
    let shift = |t: chrono::DateTime<Local>| t.offset().fix().local_minus_utc();
    (shift(now) - shift(now - chrono::Duration::hours(1))).max(0) as u32
}

/// Au passage à l'heure d'hiver, l'heure que l'horloge affiche pour la seconde fois.
fn autumn_again(now: chrono::DateTime<Local>) -> bool {
    use chrono::Offset;
    let shift = |t: chrono::DateTime<Local>| t.offset().fix().local_minus_utc();
    shift(now) < shift(now - chrono::Duration::hours(1))
}

/// Nombre d'éléments verrouillés en première position en tête de file.
pub fn locked_head_len(queue: &[PlaylistItem]) -> usize {
    queue.iter().take_while(|i| i.lock_first).count()
}

pub fn push_history(db: &mut Database, item: &PlaylistItem, when: i64) {
    if when == i64::MIN {
        return;
    }
    if item.kind == ItemKind::SequenceMarker {
        return;
    }
    let when = if when == 0 { crate::ntp::now().timestamp() } else { when };
    if !item.path.is_empty() {
        let before_len = db.settings.music_folders.len();
        touch_folder(&mut db.settings, &item.path);
        if db.settings.music_folders.len() != before_len {
            crate::audio::set_search_dirs(db.settings.music_folders.clone());
        }
    }
    db.history.push(LogEntry {
        when,
        title: item.title.clone(),
        kind: item.kind,
        props: item.properties(),
        song_id: item.song_id,
        path: item.path.clone(),
        ad: None,
    });
    trim_history(db);
}

/// Le journal affiché garde au plus 2000 lignes.
fn trim_history(db: &mut Database) {
    if db.history.len() > 2000 {
        db.history.drain(0..500);
    }
}

pub fn fmt_hm(min: u32) -> String {
    format!("{:02}:{:02}", min / 60 % 24, min % 60)
}

pub fn date_in(today: &str, from: &str, to: &str) -> bool {
    let (from, to) = (from.trim(), to.trim());
    (from.is_empty() || today >= from) && (to.is_empty() || today <= to)
}

// ---------------------------------------------------------------- Générateur

/// Une diffusion passée ou prévue, pour les règles Day part.
pub struct Played {
    pub when: i64,
    pub artist: String,
    pub title: String,
    pub album: String,
    pub song: u64,
    /// Ligne de la liste en cours, à partir de 1, ou playlist programmée. Ni l'une ni l'autre : déjà diffusée.
    pub line: Option<usize>,
    pub list: Option<Arc<str>>,
}

/// Nom d'une liste en file, et ses lignes.
pub type Coming = (String, Vec<u64>);
/// Playlist en cours, boucle active, et listes à venir.
pub type OnAirList<'a> = (&'a str, Option<u64>, &'a [Coming]);

/// Nom d'une playlist à l'antenne.
pub fn list_name(p: &SavedPlaylist) -> String {
    format!("{} {}", fmt_hm(p.start_minute), p.title)
}

impl Played {
    fn new(s: &Song, when: i64) -> Self {
        Played { song: s.id, line: None, list: None, when, artist: main_artist(&s.artist), title: plain(&s.title), album: plain(&s.album) }
    }
}

/// Passages déjà diffusés : le dernier de chaque chanson, et tous ceux des trois derniers jours.
pub fn recent_plays(db: &Database) -> Vec<Played> {
    let last = db.songs.iter().filter(|s| s.last_play > 0).map(|s| Played::new(s, s.last_play));
    let log = db.play_log.iter().filter_map(|p| db.song(p.song).filter(|s| s.last_play != p.when).map(|s| Played::new(s, p.when)));
    last.chain(log).collect()
}

/// Pour tirer une chanson à l'antenne, dans une file qui finit vers `end` : les passages déjà diffusés, et ceux
/// des playlists programmées qui restent à lancer, jusqu'au lendemain compris. La file elle-même n'y est pas.
pub fn plays_on_air(db: &Database, end: i64) -> Vec<Played> {
    let now = crate::ntp::now().timestamp();
    let mut played = recent_plays(db);
    // Une playlist lancée à cette seconde est celle qu'on est en train de charger.
    played.extend(launched_plays(db, &db.playlists, now + 1, end.max(now) + rules_reach(&db.settings), None));
    played
}

/// Durée d'antenne approximative d'une liste, en secondes.
pub fn air_length(items: &[PlaylistItem]) -> i64 {
    items.iter().map(air_time).sum()
}

/// Temps d'antenne approximatif d'un objet, en secondes.
fn air_time(it: &PlaylistItem) -> i64 {
    match it.kind {
        ItemKind::SequenceMarker | ItemKind::Command => 0,
        ItemKind::Bed => {
            if it.marks.intro > it.marks.start {
                ((it.marks.intro - it.marks.start).max(0.0) / it.speed) as i64
            } else {
                0
            }
        }
        _ if it.chorus(false) => ((it.marks.refrain_out - it.marks.refrain_in) / it.speed) as i64,
        _ => ((it.mix_point() - it.marks.start).max(0.0) / it.speed) as i64,
    }
}

/// Chansons prévues dans `items` à partir de `start`, et heure de chaque ligne (la dernière valeur
/// est l'heure de fin).
pub fn planned_plays(db: &Database, items: &[PlaylistItem], start: i64) -> (Vec<Played>, Vec<i64>) {
    let mut t = start;
    let mut plays = vec![];
    let mut times = vec![];
    for (i, it) in items.iter().enumerate() {
        times.push(t);
        if let Some(s) = it.song_id.and_then(|id| db.song(id)) {
            plays.push(Played { line: Some(i + 1), ..Played::new(s, t) });
        }
        t += air_time(it);
    }
    times.push(t);
    (plays, times)
}

/// Horodatage de `sec` secondes après minuit, ce jour-là.
pub fn local_at(day: NaiveDate, sec: u32) -> i64 {
    let t = day.and_time(NaiveTime::from_num_seconds_from_midnight_opt(sec, 0).unwrap_or_default());
    // Heure sautée au passage à l'heure d'été : une heure plus tard.
    let local = |t: chrono::NaiveDateTime| t.and_local_timezone(Local).earliest();
    local(t).or_else(|| local(t + chrono::Duration::hours(1))).map_or(0, |d| d.timestamp())
}

pub fn day_of(at: i64) -> NaiveDate {
    chrono::DateTime::from_timestamp(at, 0).map(|d| d.with_timezone(&Local)).unwrap_or_else(Local::now).date_naive()
}

/// Heure de lancement de `p` ce jour-là, s'il est programmé.
pub(crate) fn airing_on(p: &SavedPlaylist, day: NaiveDate) -> Option<i64> {
    p.airs_on(&day.format("%Y-%m-%d").to_string(), day.weekday().num_days_from_monday() as usize)
        .then(|| local_at(day, p.start_minute * 60 + p.start_second))
}

/// Prochain lancement de `p` d'après ses dates et ses jours. `None` : modèle, archive ou période finie.
pub fn next_airing(p: &SavedPlaylist, now: i64) -> Option<i64> {
    let today = day_of(now);
    let first = NaiveDate::parse_from_str(p.start_date.trim(), "%Y-%m-%d").map_or(today, |d| d.max(today));
    // Huit jours : l'heure d'aujourd'hui peut être passée.
    first.iter_days().take(8).filter_map(|d| airing_on(p, d)).find(|&at| at >= now)
}

/// Pour élaborer `p` à l'avance : l'heure de son prochain passage, et les diffusions à comparer, passées
/// ou prévues par les autres playlists programmées, avant comme après.
pub fn plays_around(db: &Database, playlists: &[SavedPlaylist], p: &SavedPlaylist, now: i64) -> (i64, Vec<Played>) {
    let mut played = recent_plays(db);
    let Some(at) = next_airing(p, now) else {
        let sec = p.start_minute * 60 + p.start_second;
        let today = local_at(day_of(now), sec);
        return (if today < now { today + 86_400 } else { today }, played);
    };
    let reach = rules_reach(&db.settings);
    let from = (at - reach).max(now);
    let to = at + p.items.iter().map(air_time).sum::<i64>() + reach;
    played.extend(launched_plays(db, playlists, from, to, Some((p, at))));
    (at, played)
}

/// Écart au-delà duquel aucune règle Day part ne joue plus, en secondes.
fn rules_reach(st: &Settings) -> i64 {
    let reach = st.artist_sep_min.max(st.title_sep_min).max(st.album_sep_min) as i64 * 60;
    if st.eve_before_min > 0 || st.eve_after_min > 0 {
        return reach.max(86_400 + st.eve_before_min.max(st.eve_after_min) as i64 * 60);
    }
    reach
}

/// Chansons prévues par les playlists programmées entre `from` et `to`. `own` : celle qu'on prépare et son
/// heure, dont ce passage ne compte pas. Sans elle, on prépare la file à l'antenne : ce qui a été lancé avant
/// `from` y est déjà.
fn launched_plays(db: &Database, playlists: &[SavedPlaylist], from: i64, to: i64, own: Option<(&SavedPlaylist, i64)>) -> Vec<Played> {
    let mut played = vec![];
    // Lancements dans l'ordre. Au même horaire, un seul a lieu : même choix que `schedule_tick`.
    let mut launches: BTreeMap<i64, &SavedPlaylist> = BTreeMap::new();
    let last_day = day_of(to);
    for day in day_of(from - 86_400).iter_days().take_while(|d| *d <= last_day) {
        for q in playlists.iter().filter(|q| own.is_none_or(|(p, _)| q.id != p.id)).chain(own.map(|o| o.0)) {
            let Some(t) = airing_on(q, day).filter(|t| own.is_some() || *t >= from) else { continue };
            if launches.get(&t).is_none_or(|old| q.date_prio() >= old.date_prio()) {
                launches.insert(t, q);
            }
        }
    }
    if let Some((p, at)) = own {
        launches.insert(at, p);
    }

    let songs: HashMap<u64, &Song> = db.songs.iter().map(|s| (s.id, s)).collect();
    let starts: Vec<(i64, &SavedPlaylist)> = launches.into_iter().collect();
    for (i, &(start, q)) in starts.iter().enumerate() {
        if own.is_some_and(|(p, _)| std::ptr::eq(q, p)) {
            continue;
        }
        let name: Arc<str> = q.title.as_str().into();
        // Une playlist remplace ce qui reste de la précédente.
        let end = starts.get(i + 1).map_or(i64::MAX, |n| n.0).min(to);
        let mut t = start;
        loop {
            let turn = t;
            for it in &q.items {
                if t >= end {
                    break;
                }
                if let Some(s) = it.song_id.and_then(|id| songs.get(&id)).filter(|_| t >= from) {
                    played.push(Played { list: Some(name.clone()), ..Played::new(s, t) });
                }
                t += air_time(it);
            }
            // En boucle jusqu'à la suivante ; moins d'une minute par tour : rien d'utile à prévoir.
            if !q.nonstop || t >= end || t - turn < 60 {
                break;
            }
        }
    }
    played
}

/// Règle de la veille : vrai si `at` tombe autour de l'heure du passage `when`, un jour plus tard.
fn same_time_as_eve(st: &Settings, at: i64, when: i64, relax: f64) -> bool {
    if st.eve_before_min == 0 && st.eve_after_min == 0 {
        return false;
    }
    let mut d = (at - when - 86_400) as f64;
    let reach = (st.eve_before_min.max(st.eve_after_min) as f64) * 60.0;
    if d.abs() > reach + 3600.0 {
        return false;
    }
    // La même heure à la pendule : un jour de changement d'heure dure 23 ou 25 heures.
    if let (Some(w), Some(next)) = (chrono::DateTime::from_timestamp(when, 0).map(|d| d.with_timezone(&Local)), day_of(when).succ_opt()) {
        d = (at - local_at(next, w.num_seconds_from_midnight())) as f64;
    }
    d >= -(st.eve_before_min as f64) * 60.0 * relax && d <= st.eve_after_min as f64 * 60.0 * relax
}

/// La même règle dans les deux sens : `when` peut être un passage prévu le lendemain de `at`.
fn same_time_next_day(st: &Settings, at: i64, when: i64, relax: f64) -> bool {
    same_time_as_eve(st, at, when, relax) || same_time_as_eve(st, when, at, relax)
}

/// Les seuls passages qui peuvent gêner une diffusion à `at`.
fn plays_near<'a>(st: &Settings, played: &'a [Played], at: i64) -> Vec<&'a Played> {
    let reach = st.artist_sep_min.max(st.title_sep_min).max(st.album_sep_min) as i64 * 60;
    played.iter().filter(|p| (at - p.when).abs() < reach || same_time_next_day(st, at, p.when, 1.0)).collect()
}

/// Vrai si les règles Day part interdisent la chanson à `at`. `relax` (0 à 1) réduit les délais.
fn too_close(st: &Settings, near: &[&Played], s: &Song, at: i64, relax: f64) -> bool {
    let (a, t, al) = (main_artist(&s.artist), plain(&s.title), plain(&s.album));
    let sep = |min: u32| (min as f64 * 60.0 * relax) as i64;
    let (a_sep, t_sep, al_sep) = (sep(st.artist_sep_min), sep(st.title_sep_min), sep(st.album_sep_min));
    near.iter().any(|p| {
        let gap = (at - p.when).abs();
        let artist = !a.is_empty() && p.artist == a;
        let title = !t.is_empty() && p.title == t;
        (artist && gap < a_sep)
            || (title && gap < t_sep)
            || (!al.is_empty() && p.album == al && gap < al_sep)
            || (title && p.artist == a && same_time_next_day(st, at, p.when, relax))
    })
}

/// Pour chaque chanson qui passerait trop tôt à `at`, les raisons : au plus une par règle, le passage le
/// plus proche, et jamais deux fois le même. Mêmes règles que `too_close`, sans relâchement ; en plus, une
/// chanson déjà dans la liste compte toujours, comme pour `resolve_items`.
fn clashes(db: &Database, played: &[Played], at: i64) -> HashMap<u64, Vec<Clash>> {
    let st = &db.settings;
    let near = plays_near(st, played, at);
    let index = |key: fn(&Played) -> &str| {
        let mut m: HashMap<&str, Vec<&Played>> = HashMap::new();
        near.iter().filter(|p| !key(p).is_empty()).for_each(|p| m.entry(key(p)).or_default().push(p));
        m
    };
    let (titles, artists, albums) = (index(|p| &p.title), index(|p| &p.artist), index(|p| &p.album));
    let mut here: HashMap<u64, &Played> = HashMap::new();
    for p in played.iter().filter(|p| p.line.is_some()) {
        let old = here.entry(p.song).or_insert(p);
        if (at - p.when).abs() < (at - old.when).abs() {
            *old = p;
        }
    }
    let songs: HashMap<u64, &Song> = db.songs.iter().map(|s| (s.id, s)).collect();
    let mut out = HashMap::new();
    for s in &db.songs {
        let (t, a, al) = (plain(&s.title), main_artist(&s.artist), plain(&s.album));
        let gap = |p: &Played| (at - p.when).abs();
        let first = |l: Option<&Vec<&Played>>, min: u32| l.and_then(|l| l.iter().copied().filter(|p| gap(p) < min as i64 * 60).min_by_key(|p| gap(p)).map(|p| (p.when, p.song, p.line, p.list.clone())));
        let eve = titles.get(t.as_str()).and_then(|l| l.iter().find(|p| p.artist == a && same_time_next_day(st, at, p.when, 1.0)));
        let found = [
            (Rule::Here, 0, here.get(&s.id).map(|p| (p.when, p.song, p.line, None))),
            (Rule::Title, st.title_sep_min, first(titles.get(t.as_str()), st.title_sep_min)),
            (Rule::Artist, st.artist_sep_min, first(artists.get(a.as_str()), st.artist_sep_min)),
            (Rule::Album, st.album_sep_min, first(albums.get(al.as_str()), st.album_sep_min)),
            (Rule::Eve, 0, eve.map(|p| (p.when, p.song, p.line, p.list.clone()))),
        ];
        let mut l: Vec<Clash> = vec![];
        let mut seen = vec![];
        for (rule, min, hit) in found {
            let Some((when, song, line, list)) = hit else { continue };
            if seen.contains(&(when, song)) {
                continue;
            }
            seen.push((when, song));
            let song = if song == s.id { String::new() } else { songs.get(&song).map(|s| s.display()).unwrap_or_default() };
            l.push(Clash { rule, when, song, line, list: list.map(|n| n.to_string()), min });
        }
        if !l.is_empty() {
            out.insert(s.id, l);
        }
    }
    out
}

/// Chansons trop proches pour la place `at` de `items`, qui commencent à `start` (sans place : à la fin).
/// `replace` : la ligne qui s'y trouve va partir.
fn report(db: &Database, items: &[PlaylistItem], start: i64, at: Option<usize>, replace: bool, mut played: Vec<Played>) -> Report {
    let (mut own, times) = planned_plays(db, items, start);
    let i = at.unwrap_or(items.len()).min(items.len());
    own.retain(|p| !replace || p.line != Some(i + 1));
    played.extend(own);
    Report { at: times[i], dated: true, off: false, songs: clashes(db, &played, times[i]) }
}

/// Ce qui serait trop proche dans la playlist `p`, par rapport à elle-même, aux diffusions passées et aux
/// playlists programmées autour d'elle.
pub fn report_list(db: &Database, playlists: &[SavedPlaylist], p: &SavedPlaylist, at: Option<usize>, replace: bool, now: i64) -> Report {
    if p.ignore_distance {
        return Report { off: true, ..Default::default() };
    }
    let dated = next_airing(p, now).is_some();
    let (start, mut played) = plays_around(db, playlists, p, now);
    if !dated {
        // Un modèle n'a pas de date : ce qui passe aujourd'hui ne le concerne pas.
        played.clear();
    }
    Report { dated, ..report(db, &p.items, start, at, replace, played) }
}

/// La même chose dans la file à l'antenne, dont la première ligne part à `start`.
pub fn report_air(db: &Database, start: i64, at: Option<usize>, replace: bool) -> Report {
    let mut played = recent_plays(db);
    let end = start + db.queue.iter().map(air_time).sum::<i64>() + rules_reach(&db.settings);
    played.extend(launched_plays(db, &db.playlists, start, end, None));
    report(db, &db.queue, start, at, replace, played)
}

/// Vérifie que le fichier audio existe sur le disque avant de le proposer au générateur.
/// Évite de placer un « FICHIER INTROUVABLE » dans une playlist ou à l'antenne.
pub(crate) fn file_present(path: &str, disk: &mut u32) -> bool {
    if cfg!(test) {
        return !path.starts_with("absent");
    }
    crate::files::present(path, disk)
}

/// Coût d'une chanson pour le but en cours (time stretch) : la plus basse est préférée. Sans but : tirage normal.
pub type Aim<'a> = Option<&'a dyn Fn(&Song) -> u64>;

/// Accès disque permis pour un seul tirage.
const DISK_CHECKS: u32 = 200;

/// Tire une chanson pondérée en ignorant celles dont le fichier n'existe pas sur le disque.
/// Vérifie paresseusement (1 seul accès disque dans le cas normal).
/// Avec `aim`, la chanson au coût le plus bas passe d'abord ; le tirage départage les ex æquo.
struct Draw<'a> {
    songs: &'a [Song],
    /// Pas encore sorties, la prochaine en tête.
    heap: std::collections::BinaryHeap<std::cmp::Reverse<(u64, usize)>>,
    /// Peut-elle être tirée ici ? Demandé seulement aux chansons sorties.
    fits: Box<dyn Fn(&Song) -> bool + 'a>,
    /// Sorties et permises, dans l'ordre du tirage ; vrai : fichier introuvable.
    out: Vec<(&'a Song, bool)>,
}

impl<'a> Draw<'a> {
    fn new(songs: &'a [Song], rng: &mut Rng, at: i64, aim: Aim, fits: impl Fn(&Song) -> bool + 'a) -> Self {
        let keys = songs.iter().enumerate().map(|(i, s)| {
            let k = -(1.0 - rng.f64()).ln() / odds(s, at).max(1e-6);
            // Positif : ses bits se rangent dans le même ordre que lui.
            std::cmp::Reverse((k.max(0.0).to_bits(), i))
        });
        let mut d = Draw { songs, heap: keys.collect::<Vec<_>>().into(), fits: Box::new(fits), out: vec![] };
        if let Some(cost) = aim {
            while d.next() {}
            d.out.sort_by_cached_key(|c| cost(c.0));
        }
        d
    }

    /// Sort la chanson suivante. Faux s'il n'en reste pas.
    fn next(&mut self) -> bool {
        while let Some(std::cmp::Reverse((_, i))) = self.heap.pop() {
            if (self.fits)(&self.songs[i]) {
                self.out.push((&self.songs[i], false));
                return true;
            }
        }
        false
    }

    /// La première du tirage qui convient à `ok` et dont le fichier existe.
    fn pick(&mut self, ok: impl Fn(&Song) -> bool) -> Option<&'a Song> {
        let (mut i, mut disk) = (0, DISK_CHECKS);
        while i < self.out.len() || self.next() {
            let (s, gone) = &mut self.out[i];
            i += 1;
            if !*gone && ok(s) {
                if file_present(&s.path, &mut disk) {
                    return Some(s);
                }
                *gone = true;
            }
        }
        None
    }
}

/// Choisit une chanson selon catégorie, appréciation, horaires, distances et poids.
pub fn pick_song(db: &Database, rng: &mut Rng, category: Option<&str>, at: i64, played: &[Played], ignore_distance: bool) -> Option<u64> {
    pick_song_for(db, rng, category, at, played, ignore_distance, None, &[])
}

/// Chances d'une chanson au tirage. Priorité 0 à 10 : plus proche de 10, plus de chances ; bonus de variété pour les titres peu joués.
fn odds(s: &Song, at: i64) -> f64 {
    let since = if s.last_play > 0 { ((at - s.last_play) as f64 / 3600.0).clamp(0.0, 72.0) } else { 72.0 };
    (s.weight as f64).max(0.2) * (1.0 + since / 36.0)
}

fn pick_song_for(db: &Database, rng: &mut Rng, category: Option<&str>, at: i64, played: &[Played], ignore_distance: bool, aim: Aim, avoid: &[u64]) -> Option<u64> {
    let st = &db.settings;
    let moment = Moment::at(at);
    let base = |s: &Song| s.enabled && s.category != "Jingle" && !avoid.contains(&s.id) && s.rating >= st.gen_rating_min && s.rating <= st.gen_rating_max && s.airs(&moment);
    let mut draw = Draw::new(&db.songs, rng, at, aim, base);
    let near = plays_near(st, played, at);
    // La catégorie voulue d'abord, puis toutes ; à chaque fois, les délais se relâchent peu à peu si rien ne passe.
    let mut steps: Vec<(Option<&str>, f64)> = category.map(Some).into_iter().chain([None]).flat_map(|c| [1.0, 0.5, 0.25, 0.0].map(|r| (c, r))).collect();
    if st.rescue_on {
        // La solution de repli passe avant l'abandon des délais, dans toutes les catégories.
        steps.sort_by_key(|s| s.1 == 0.0);
    }
    let wanted = || format!("générateur, {}appréciation {} à {}", category.map(|c| format!("catégorie « {c} » d'abord, ")).unwrap_or_default(), st.gen_rating_min, st.gen_rating_max);
    // La chanson à remplacer, s'il y en a une, vient en dernier.
    let old = avoid.last().copied();
    let mut rescued = false;
    for (cat, relax) in steps {
        let free = relax == 0.0 && !ignore_distance;
        if free && st.rescue_on && !std::mem::replace(&mut rescued, true) {
            if let Some(s) = rescue_song(db, rng, at, played, aim, avoid, old) {
                note_no_draw(st, at, &wanted(), &draw.out, ignore_distance, Way::Rescue(s));
                return Some(s.id);
            }
        }
        let ok = |s: &Song| cat.is_none_or(|c| s.category == c) && (ignore_distance || relax == 0.0 || !too_close(st, &near, s, at, relax));
        // Sans délai possible, celles qui ne sont pas passées depuis longtemps d'abord : jamais la même deux fois de suite
        // tant qu'il y en a une autre.
        let far = |s: &Song, min: i64| played.iter().all(|p| p.song != s.id || (at - p.when).abs() >= min);
        let late = if free { [3600, 1800, 900, 420].into_iter().find_map(|min| draw.pick(|s| ok(s) && far(s, min))) } else { None };
        let last = if free { played.iter().min_by_key(|p| (at - p.when).abs()).map(|p| p.song) } else { None };
        if let Some(s) = late.or_else(|| draw.pick(|s| ok(s) && Some(s.id) != last)).or_else(|| draw.pick(ok)) {
            if free {
                note_no_draw(st, at, &wanted(), &draw.out, ignore_distance, Way::NoDelay(s));
            }
            return Some(s.id);
        }
    }
    let saved = if rescued { None } else { rescue_song(db, rng, at, played, aim, avoid, old) };
    // Avec d'autres chansons à éviter que celle qu'on remplace, l'appelant essaie encore sans elles.
    if saved.is_some() || avoid.len() < 2 {
        note_no_draw(st, at, &wanted(), &draw.out, ignore_distance, saved.map_or(Way::Nothing, Way::Rescue));
    }
    saved.map(|s| s.id)
}

/// Solution de repli (Configuration > Musique) : une chanson du style et de l'appréciation choisis, sans délai ni règle
/// de la veille. Celles de `skip` et de la dernière heure ne reviennent que s'il n'y en a pas d'autre ; `old`, jamais.
fn rescue_song<'a>(db: &'a Database, rng: &mut Rng, at: i64, played: &[Played], aim: Aim, skip: &[u64], old: Option<u64>) -> Option<&'a Song> {
    let st = &db.settings;
    if !st.rescue_on {
        return None;
    }
    let moment = Moment::at(at);
    let gap = |p: &&Played| (at - p.when).abs();
    let last = played.iter().min_by_key(gap).map(|p| p.song);
    let hour: Vec<u64> = played.iter().filter(|p| gap(p) < 3600).map(|p| p.song).collect();
    let mut draw = Draw::new(&db.songs, rng, at, aim, move |s| s.category != "Jingle" && Some(s.id) != old && s.airs(&moment) && st.rescue.accepts(&s.traits()));
    draw.pick(|s| !skip.contains(&s.id) && !hour.contains(&s.id)).or_else(|| draw.pick(|s| Some(s.id) != last)).or_else(|| draw.pick(|_| true))
}

/// Ce qui a pris la place d'une chanson qu'on n'a pas pu tirer selon les règles.
enum Way<'a> {
    Rescue(&'a Song),
    NoDelay(&'a Song),
    Nothing,
}

/// Note au journal qu'aucune chanson n'a pu être tirée selon les règles : pour quand, pourquoi, et ce qui a été fait.
/// `found` : les chansons qui répondent aux critères, délais à part ; vrai : fichier introuvable.
fn note_no_draw(st: &Settings, at: i64, wanted: &str, found: &[(&Song, bool)], ignore_distance: bool, way: Way) {
    use std::sync::Mutex;
    static SAID: Mutex<Vec<(String, Instant)>> = Mutex::new(vec![]);
    let msg = no_draw_text(st, at, wanted, found, ignore_distance, &way);
    // Un tirage impossible est retenté sans arrêt : la même panne ne se répète que toutes les dix minutes.
    let key = if matches!(way, Way::Nothing) { wanted.to_string() } else { msg.clone() };
    if let Ok(mut said) = SAID.lock() {
        said.retain(|s| s.1.elapsed().as_secs() < 600);
        if said.iter().any(|s| s.0 == key) {
            return;
        }
        said.push((key, Instant::now()));
    }
    crate::logger::log("WARN", &msg);
}

fn no_draw_text(st: &Settings, at: i64, wanted: &str, found: &[(&Song, bool)], ignore_distance: bool, way: &Way) -> String {
    let t = chrono::DateTime::from_timestamp(at, 0).map(|d| d.with_timezone(&Local)).unwrap_or_else(Local::now);
    let day = ["lundi", "mardi", "mercredi", "jeudi", "vendredi", "samedi", "dimanche"][t.weekday().num_days_from_monday() as usize];
    let span = |min: u32| match (min / 60, min % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m:02}"),
    };
    let mut rules: Vec<String> = [("même artiste", st.artist_sep_min), ("même album", st.album_sep_min), ("même titre", st.title_sep_min)]
        .into_iter()
        .filter(|r| r.1 > 0)
        .map(|r| format!("{} {}", r.0, span(r.1)))
        .collect();
    if st.eve_before_min > 0 || st.eve_after_min > 0 {
        rules.push(format!("veille {} avant et {} après", span(st.eve_before_min), span(st.eve_after_min)));
    }
    let rules = if ignore_distance { "ignorés pour cette liste".into() } else if rules.is_empty() { "aucun".into() } else { rules.join(", ") };
    let here = found.iter().filter(|f| !f.1).count();
    let why = match (found.len(), here) {
        (0, _) => "aucune chanson ne répond à ces critères à cette heure-là".to_string(),
        (n, 0) => format!("{n} chanson(s) répondent à ces critères, mais leurs fichiers sont introuvables"),
        (_, n) => format!("{n} chanson(s) répondent à ces critères, mais toutes passent trop près d'une autre diffusion, même avec les délais réduits au quart"),
    };
    let done = match way {
        Way::Rescue(s) => format!("Solution de repli ({}) : « {} »", st.rescue.describe(ItemKind::Song), s.display()),
        Way::NoDelay(s) => format!("Choisie sans respecter les délais : « {} »", s.display()),
        Way::Nothing => "Aucune chanson placée".into(),
    };
    let empty = if st.rescue_on && !matches!(way, Way::Rescue(_)) { ". La solution de repli ne donne aucune chanson non plus" } else { "" };
    format!("Chanson aléatoire impossible pour le {day} {} à {} [critères : {wanted}] [délais : {rules}] : {why}{empty}. {done}", t.format("%d/%m/%Y"), t.format("%H:%M"))
}

/// Ligne d'un fichier choisi par une action ou un événement, avec ses points : ceux enregistrés, sinon ceux calculés.
fn chosen_item(db: &Database, points: &HashMap<String, (Marks, f64)>, path: &str, len: f64) -> PlaylistItem {
    let mut it = PlaylistItem {
        kind: ItemKind::File,
        title: short_name(path),
        path: path.into(),
        marks: Marks { end: len, ..Default::default() },
        ..Default::default()
    };
    if !db.apply_bed_preset(&mut it) {
        if let Some((marks, fade)) = points.get(path).cloned() {
            (it.marks, it.fade_out, it.points) = (marks, fade, crate::automix::Points::Done);
        }
    }
    it
}

/// Remplace les créneaux aléatoires de `items`, diffusés à partir de `start`, par de vraies chansons
/// et de vrais jingles, en respectant les règles Day part (sauf si `ignore_distance` est vrai).
/// Un créneau déjà élaboré garde son titre et ses points de mix, tant que son fichier existe.
pub fn resolve_items(db: &Database, rng: &mut Rng, items: Vec<PlaylistItem>, start: i64, mut played: Vec<Played>, ignore_distance: bool) -> Vec<PlaylistItem> {
    let (fixed, times) = planned_plays(db, &items, start);
    played.extend(fixed);
    let mut disk = DISK_CHECKS;
    let keep: Vec<bool> = items.iter().map(|it| it.rule.is_none() || (!it.undecided() && file_present(&it.path, &mut disk))).collect();
    let mut used_songs: Vec<u64> = items.iter().zip(&keep).filter(|(_, k)| **k).filter_map(|(it, _)| it.song_id).collect();
    let mut used_jingles = vec![];
    items
        .into_iter()
        .zip(times)
        .zip(keep)
        .map(|((it, at), keep)| {
            if keep {
                return it;
            }
            let old = it;
            let mut it = resolve_rule_item(db, rng, &old, &played, &mut used_songs, &mut used_jingles, at, ignore_distance, None);
            it.keep_actions(&old);
            (it.from_template, it.guarded, it.in_loop) = (old.from_template, old.guarded, old.in_loop);
            if let Some(s) = it.song_id.and_then(|id| db.song(id)) {
                played.push(Played::new(s, at));
            }
            it
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn resolve_rule_item(
    db: &Database,
    rng: &mut Rng,
    item: &PlaylistItem,
    played: &[Played],
    used_songs: &mut Vec<u64>,
    used_jingles: &mut Vec<u64>,
    at: i64,
    ignore_distance: bool,
    aim: Aim,
) -> PlaylistItem {
    let Some(rule) = &item.rule else {
        return item.clone();
    };
    // Hors de ses mois, jours, heures et dates, un son n'est jamais tiré : sans autre choix, le créneau reste vide.
    let moment = Moment::at(at);
    if item.kind == ItemKind::Jingle {
        let cands: Vec<&Jingle> = db
            .jingles
            .iter()
            .filter(|j| j.enabled && rule.accepts_jingle(&j.family, &j.group) && j.airs(&moment))
            .collect();
        if !cands.is_empty() {
            let fresh: Vec<&Jingle> = cands.iter().copied().filter(|j| !used_jingles.contains(&j.id)).collect();
            let mut pool = if fresh.is_empty() { cands } else { fresh };
            let mut disk = DISK_CHECKS;
            while !pool.is_empty() {
                let idx = rng.range(pool.len());
                let pick = pool[idx];
                if file_present(&pick.path, &mut disk) {
                    used_jingles.push(pick.id);
                    return PlaylistItem {
                        uid: item.uid,
                        kind: ItemKind::Jingle,
                        title: pick.title.clone(),
                        path: pick.path.clone(),
                        marks: pick.marks.clone(),
                        fade_out: pick.fade_out,
                        volume: pick.volume,
                        note: pick.group.clone(),
                        drawn: true,
                        ..Default::default()
                    };
                }
                pool.swap_remove(idx);
            }
        }
        return item.clone();
    }

    let mut draw = Draw::new(&db.songs, rng, at, aim, |s| s.airs(&moment) && rule.accepts(&s.traits()));
    let new = |s: &Song| !used_songs.contains(&s.id);
    let mut pick = None;
    // Aucune règle en service : comme si elles étaient ignorées.
    let ignore_distance = ignore_distance || rules_reach(&db.settings) == 0;
    // Sans règle de délai, seules les chansons déjà dans la liste sont évitées (juste après).
    if !ignore_distance {
        // Comme pour le générateur, les délais se relâchent peu à peu si rien ne passe.
        let near = plays_near(&db.settings, played, at);
        pick = [1.0, 0.5, 0.25].into_iter().find_map(|relax| draw.pick(|s| new(s) && !too_close(&db.settings, &near, s, at, relax)));
    }
    // Plus aucune chanson nouvelle : n'importe laquelle, sauf celle qu'on remplace tant qu'il y en a une autre.
    let mut any = || draw.pick(new).or_else(|| draw.pick(|s| Some(s.id) != item.song_id)).or_else(|| draw.pick(|_| true));
    if pick.is_none() && ignore_distance {
        pick = any();
    }
    if pick.is_none() {
        let saved = rescue_song(db, rng, at, played, aim, used_songs, item.song_id);
        pick = saved.or_else(any);
        let way = match (saved, pick) {
            (Some(s), _) => Way::Rescue(s),
            (_, Some(s)) => Way::NoDelay(s),
            _ => Way::Nothing,
        };
        note_no_draw(&db.settings, at, &rule.describe(ItemKind::Song), &draw.out, ignore_distance, way);
    }
    let Some(pick) = pick else { return item.clone() };
    used_songs.push(pick.id);
    let mut resolved = PlaylistItem::from_song(pick, item.uid);
    resolved.path = crate::files::full_path(resolved.path);
    resolved.rule = Some(rule.clone());
    resolved
}

/// Remplace une chanson par une autre chanson aléatoire respectant exactement sa `RandomRule`
/// (styles, langues, appréciation, années, hits, commentaire) si elle en possède une,
/// sinon par une autre chanson de la même catégorie.
pub fn pick_replacement_song(
    db: &mut Database,
    rng: &mut Rng,
    item: &PlaylistItem,
    played: &[Played],
    at: i64,
    aim: Aim,
    // Chansons déjà dans la liste, à éviter tant qu'il y en a d'autres.
    others: &[u64],
    ignore_distance: bool,
) -> Option<PlaylistItem> {
    if item.rule.is_some() {
        let mut used_songs = others.to_vec();
        if let Some(sid) = item.song_id {
            used_songs.push(sid);
        }
        let mut used_jingles = vec![];
        let mut tpl = item.clone();
        tpl.uid = db.new_id();
        let mut next = resolve_rule_item(db, rng, &tpl, played, &mut used_songs, &mut used_jingles, at, ignore_distance, aim);
        next.keep_actions(item);
        (next.from_template, next.guarded, next.in_loop) = (item.from_template, item.guarded, item.in_loop);
        // La règle ne donne plus que la chanson à remplacer : il n'y en a pas d'autre.
        if next.song_id.is_some() && next.song_id != item.song_id {
            return Some(next);
        }
        return None;
    }
    let sid = item.song_id?;
    let cat = db.song(sid).map(|s| s.category.clone());
    let avoid: Vec<u64> = others.iter().copied().chain([sid]).collect();
    let id = pick_song_for(db, rng, cat.as_deref(), at, played, ignore_distance, aim, &avoid).or_else(|| pick_song_for(db, rng, cat.as_deref(), at, played, ignore_distance, aim, &[sid]))?;
    let s = db.song(id)?.clone();
    let uid = db.new_id();
    let mut next = PlaylistItem::from_song(&s, uid);
    next.keep_actions(item);
    (next.from_template, next.guarded, next.in_loop) = (item.from_template, item.guarded, item.in_loop);
    Some(next)
}

impl Engine {
    /// « Remplacer aléatoire » dans la file à l'antenne : la règle d'origine (ou la catégorie) et les délais
    /// Day part décident des chansons possibles ; pendant un time stretch, celle qui tombe le mieux à l'heure
    /// est prise. Renvoie son titre.
    pub fn replace_random(&mut self, db: &mut Database, at: usize) -> Option<String> {
        let old = db.queue.get(at)?.clone();
        let (queued, times) = planned_plays(db, &db.queue, crate::ntp::now().timestamp() + self.time_to_next() as i64);
        let mut played = plays_on_air(db, times[at]);
        played.extend(queued);
        self.refuse(old.song_id);
        let others: Vec<u64> = db.queue.iter().filter_map(|i| i.song_id).collect();
        let new = {
            let cost = self.aim(db, at);
            pick_replacement_song(db, &mut Rng::seeded(), &old, &played, times[at], cost.as_ref().map(|c| c as &dyn Fn(&Song) -> u64), &others, false)?
        };
        let title = new.title.clone();
        db.queue[at] = new;
        Some(title)
    }
}

/// Retire de nouveau les chansons aléatoires de la file dont le fichier est introuvable : tirées avant que
/// l'index des dossiers soit prêt, ou supprimées du disque depuis. Une chanson placée à la main n'est
/// jamais changée. Renvoie le nombre de remplacements.
pub fn replace_missing(db: &mut Database, rng: &mut Rng) -> usize {
    let mut disk = DISK_CHECKS;
    let lost: Vec<usize> = (0..db.queue.len())
        .filter(|&i| {
            let it = &db.queue[i];
            it.kind == ItemKind::Song && it.rule.is_some() && it.song_id.is_some() && !file_present(&it.path, &mut disk)
        })
        .collect();
    let (mut done, mut failed) = (0, 0);
    for i in lost {
        let (planned, times) = planned_plays(db, &db.queue, crate::ntp::now().timestamp());
        let mut played = plays_on_air(db, times[i]);
        played.extend(planned);
        let old = db.queue[i].clone();
        let others: Vec<u64> = db.queue.iter().filter_map(|i| i.song_id).collect();
        match pick_replacement_song(db, rng, &old, &played, times[i], None, &others, false).filter(|n| n.song_id != old.song_id) {
            Some(new) => {
                crate::logger::log("INFO", &format!("Fichier introuvable « {} » remplacé par « {} »", old.path, new.title));
                db.queue[i] = new;
                done += 1;
            }
            None => failed += 1,
        }
        // Disque débranché : inutile d'essayer toute la file.
        if failed == 3 {
            break;
        }
    }
    done
}

/// Génère `count` chansons à partir de `start` (horodatage) en suivant l'horloge de catégories.
pub fn generate(db: &mut Database, rng: &mut Rng, start: i64, count: usize, ignore_distance: bool) -> Vec<PlaylistItem> {
    // Six minutes par chanson : largement assez loin pour les playlists à venir.
    let mut played = plays_on_air(db, start + count as i64 * 360);
    // Les chansons déjà en file comptent aussi ; `start` est l'heure où la file se termine.
    played.extend(planned_plays(db, &db.queue, start - air_length(&db.queue)).0);
    let mut out = vec![];
    let mut t = start;
    let clock = db.settings.clock.clone();
    let offset = (crate::ntp::now().minute() as usize * clock.len().max(1)) / 60;
    for k in 0..count {
        let cat = if clock.is_empty() { None } else { Some(clock[(offset + k) % clock.len()].as_str()) };
        // Toutes les catégories ont été essayées : inutile de recommencer pour les suivantes.
        let Some(id) = pick_song(db, rng, cat, t, &played, ignore_distance) else { break };
        let s = db.song(id).unwrap().clone();
        played.push(Played::new(&s, t));
        let uid = db.new_id();
        let mut it = PlaylistItem::from_song(&s, uid);
        it.path = crate::files::full_path(it.path);
        t += (it.mix_point() - it.marks.start).max(30.0) as i64;
        out.push(it);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ici() -> String {
        std::env::current_exe().unwrap().to_string_lossy().to_string()
    }

    fn spot(id: u64, position: u8) -> Spot {
        Spot { id, title: format!("P{id}"), path: ici(), position, duration: 0.3, marks: Marks { end: 0.3, ..Default::default() }, points: crate::automix::Points::Done, ..Default::default() }
    }

    fn ids(l: &[PlaylistItem]) -> Vec<u64> {
        l.iter().filter_map(|i| i.spot_id).collect()
    }

    /// Deux séquences à une seconde d'écart l'une de l'autre, spots 1 et 2.
    fn deux_pubs() -> Database {
        let mut db = Database { next_id: 1000, ..Default::default() };
        db.spots = vec![spot(1, 3), spot(2, 3)];
        db.sequences = (1..=2).map(|k| Sequence { id: 10 + k, title: format!("Pub{k}"), spot_ids: vec![k], enabled: true, time: 36_000 + k as u32, ..Default::default() }).collect();
        db
    }

    fn appelle(e: &mut Engine, db: &mut Database, k: usize, together: &mut Vec<u64>) {
        let seq = db.sequences[k].clone();
        if let Some(l) = e.call_ads(db, &seq, ("2027-01-04", 10, 0), together) {
            db.queue.extend(l);
        }
    }

    #[test]
    fn la_derniere_publicite_appelee_remplace_la_precedente() {
        assert!(Settings::default().ads_single, "actif par défaut");
        let mut e = Engine::new();
        let mut db = deux_pubs();
        // Insérée à la main : elle reste.
        let main = db.sequences[0].clone();
        db.queue = e.build_sequence_items(&mut db, &main, "2027-01-04", 10, 0);
        appelle(&mut e, &mut db, 0, &mut vec![]);
        assert_eq!(ids(&db.queue), [1, 1]);
        appelle(&mut e, &mut db, 1, &mut vec![]);
        assert_eq!(ids(&db.queue), [1, 2]);
        // Deux séquences prévues ensemble passent toutes les deux.
        let mut db = deux_pubs();
        let mut both = vec![];
        appelle(&mut e, &mut db, 0, &mut both);
        appelle(&mut e, &mut db, 1, &mut both);
        assert_eq!(ids(&db.queue), [1, 2]);
        // Commencée, sa première ligne est partie : elle va jusqu'au bout.
        let mut db = deux_pubs();
        appelle(&mut e, &mut db, 0, &mut vec![]);
        db.queue.remove(0);
        appelle(&mut e, &mut db, 1, &mut vec![]);
        assert_eq!(ids(&db.queue), [1, 2]);
        // La nouvelle n'a rien à diffuser : celle qui attend reste.
        let mut db = deux_pubs();
        db.sequences[1].spot_ids.clear();
        appelle(&mut e, &mut db, 0, &mut vec![]);
        appelle(&mut e, &mut db, 1, &mut vec![]);
        assert_eq!(ids(&db.queue), [1]);
        // Option décochée : les deux passent.
        let mut db = deux_pubs();
        db.settings.ads_single = false;
        appelle(&mut e, &mut db, 0, &mut vec![]);
        appelle(&mut e, &mut db, 1, &mut vec![]);
        assert_eq!(ids(&db.queue), [1, 2]);
    }

    /// Par l'horaire, comme à l'antenne : celles de 16 h attendent encore quand celles de 17 h arrivent.
    #[test]
    fn publicites_programmees_jamais_empilees() {
        let audio = Audio::new(true, "");
        let day = NaiveDate::from_ymd_opt(2027, 1, 4).unwrap();
        for (single, want) in [(true, vec![2]), (false, vec![1, 2])] {
            let mut db = deux_pubs();
            db.settings.ads_single = single;
            db.sequences.iter_mut().for_each(|s| s.timing = EventTiming::Last);
            let mut e = Engine::new();
            e.set_mode(Mode::Automatic);
            e.schedule_day(&mut db, &audio, day, 36_001, false);
            e.schedule_day(&mut db, &audio, day, 36_002, false);
            assert_eq!(ids(&db.queue), want);
        }
    }

    #[test]
    fn forcage_desactive_par_une_action() {
        let audio = Audio::new(true, "");
        for on in [true, false] {
            let mut db = Database { next_id: 1000, ..Default::default() };
            db.settings.sequences_enabled = false;
            db.queue = vec![PlaylistItem { path: ici(), ..item(ItemKind::Song, "A", 60.0, 0.0, 0.0) }];
            let mut e = Engine::new();
            e.set_mode(Mode::Automatic);
            run(&mut e, &mut db, &audio, 0.1);
            e.run_actions(&mut db, &[Command::Forcing { what: Forced::Both, on }]);
            assert_eq!((db.settings.force_events, db.settings.force_ads), (on, on));
            e.run_event(&mut db, &audio, &Event { id: 9, action: EventAction::PlayFile(ici()), timing: EventTiming::Immediate, ..Default::default() });
            // Chargé dans tous les cas ; il ne coupe que si le forçage est actif.
            assert_eq!(e.current().unwrap().item.title != "A", on);
            assert_eq!(db.queue.len(), !on as usize);
        }
        // Une seule des deux familles.
        let (mut e, mut db) = (Engine::new(), Database::default());
        e.run_actions(&mut db, &[Command::Forcing { what: Forced::Ads, on: false }]);
        assert_eq!((db.settings.force_events, db.settings.force_ads), (true, false));
    }

    /// Son délai d'attente passé, une publicité vient en tête avec tout son bloc ; elle ne coupe que si elle en a le droit.
    #[test]
    fn delai_depasse_tout_le_bloc_passe_devant() {
        let audio = Audio::new(true, "");
        for on in [true, false] {
            let mut db = deux_pubs();
            db.settings.sequences_enabled = false;
            db.settings.force_ads = on;
            db.sequences[0].spot_ids = vec![1, 2];
            db.queue = ["A", "B", "C"].map(|t| PlaylistItem { path: ici(), ..item(ItemKind::Song, t, 60.0, 0.0, 0.0) }).to_vec();
            let mut e = Engine::new();
            e.set_mode(Mode::Automatic);
            run(&mut e, &mut db, &audio, 0.1);
            appelle(&mut e, &mut db, 0, &mut vec![]);
            e.forced_events.push((db.queue[2].uid, Instant::now()));
            e.schedule_day(&mut db, &audio, NaiveDate::from_ymd_opt(2027, 1, 4).unwrap(), 40_000, false);
            let songs = db.queue.iter().take_while(|i| i.kind != ItemKind::Song).count();
            let rest: Vec<&str> = db.queue[songs..].iter().map(|i| i.title.as_str()).collect();
            assert_eq!(rest, ["B", "C"], "tout le bloc est passé devant");
            assert_eq!(e.current().unwrap().item.title == "A", !on);
            assert!(on || ids(&db.queue).len() == 2);
        }
    }

    #[test]
    fn evenement_serie_d_actions() {
        let audio = Audio::new(true, "");
        let mut db = Database { next_id: 1000, ..Default::default() };
        db.settings.action_sets = vec![ActionSet { id: 3, name: "Soir".into(), list: vec![Command::Events(false)] }];
        let act = EventAction::Run(vec![Command::Forcing { what: Forced::Events, on: false }, Command::Saved { id: 3, name: "Soir".into() }]);
        // Tel que relu du disque.
        let ev = Event { id: 9, action: act, ..Default::default() };
        let ev: Event = serde_json::from_str(&serde_json::to_string(&ev).unwrap()).unwrap();
        let mut e = Engine::new();
        e.run_event(&mut db, &audio, &ev);
        assert!(!db.settings.force_events && !db.settings.events_enabled);
        assert_eq!((ev.action.kind_index(), EventAction::from_index(20)), (20, EventAction::Run(vec![])));
        assert_eq!(EventAction::KIND_LABELS.len(), 21);
    }

    /// Une publicité sautée ne compte pas ; une publicité diffusée compte une fois, et son maximum tient.
    #[test]
    fn publicite_comptee_a_la_diffusion() {
        let audio = Audio::new(true, "");
        let mut db = Database { next_id: 1000, ..Default::default() };
        db.settings.sequences_enabled = false;
        db.spots = vec![Spot { max_per_day: 2, ..spot(1, 3) }];
        let seq = Sequence { id: 5, spot_ids: vec![1], enabled: true, ..Default::default() };
        let today = crate::ntp::now().format("%Y-%m-%d").to_string();
        let mut e = Engine::new();
        let block = e.build_sequence_items(&mut db, &seq, &today, 10, 0);
        assert_eq!((ids(&block), db.spots[0].plays_total), (vec![1], 0));
        // En attente dans la file : elle compte dans le maximum, pas dans les diffusions.
        db.queue = block;
        let more = e.build_sequence_items(&mut db, &seq, &today, 10, 0);
        db.queue.extend(more);
        assert_eq!(ids(&db.queue), [1, 1]);
        assert!(ids(&e.build_sequence_items(&mut db, &seq, &today, 10, 0)).is_empty(), "maximum atteint");
        // L'opérateur la retire : elle peut revenir.
        db.queue.clear();
        db.queue = e.build_sequence_items(&mut db, &seq, &today, 10, 0);
        e.set_mode(Mode::Automatic);
        run(&mut e, &mut db, &audio, 0.8);
        assert_eq!((db.spots[0].plays_today, db.spots[0].plays_total), (1, 1));
    }

    #[test]
    fn premier_et_dernier_gardent_leur_place() {
        let mut db = Database { next_id: 1000, ..Default::default() };
        db.spots = vec![spot(1, 0), spot(2, 3), spot(3, 2), spot(4, 2), spot(5, 1)];
        let seq = Sequence { id: 5, spot_ids: vec![5, 3, 2, 4, 1], rotation: true, enabled: true, ..Default::default() };
        let mut e = Engine::new();
        let mut seen = std::collections::HashSet::new();
        for _ in 0..60 {
            let l = ids(&e.build_sequence_items(&mut db, &seq, "2027-01-04", 10, 0));
            assert!(l.len() == 5 && l[0] == 1 && l[4] == 5, "{l:?}");
            seen.insert(l);
        }
        assert!(seen.len() > 2, "le milieu tourne");
    }

    /// Deux événements qui se déclenchent l'un l'autre faisaient planter tout le programme.
    #[test]
    fn evenements_croises_sans_plantage() {
        let audio = Audio::new(true, "");
        let mut db = Database { next_id: 1000, ..Default::default() };
        let ev = |id, to| Event { id, enabled: true, action: EventAction::TriggerEvent(to), ..Default::default() };
        db.events = vec![ev(1, 2), ev(2, 1), ev(3, 3)];
        let mut e = Engine::new();
        for i in 0..3 {
            let x = db.events[i].clone();
            e.run_event(&mut db, &audio, &x);
        }
        assert!(db.queue.is_empty());
    }

    #[test]
    fn playlist_desactivee_ne_part_pas() {
        let audio = Audio::new(true, "");
        let sod = crate::ntp::now().num_seconds_from_midnight().saturating_sub(1);
        for on in [true, false] {
            let mut db = Database { next_id: 1000, ..Default::default() };
            let it = PlaylistItem { path: ici(), ..item(ItemKind::Song, "P", 60.0, 0.0, 0.0) };
            db.playlists = vec![SavedPlaylist { id: 6, scheduled: on, start_minute: sod / 60, start_second: sod % 60, items: vec![it], ..Default::default() }];
            let mut e = Engine::new();
            e.set_mode(Mode::Automatic);
            e.schedule_tick(&mut db, &audio);
            assert_eq!(db.queue.iter().any(|i| i.title == "P") || e.current().is_some(), on);
        }
    }

    /// Prévu à 23:59:30, vu seulement à 00:00:05 : il part, une seule fois.
    #[test]
    fn programme_juste_avant_minuit() {
        let audio = Audio::new(true, "");
        let mut db = Database { next_id: 1000, ..Default::default() };
        db.events = vec![Event { id: 7, name: "Tard".into(), enabled: true, time: 86_370, action: EventAction::PlayFile(ici()), timing: EventTiming::Last, ..Default::default() }];
        let mut e = Engine::new();
        e.set_mode(Mode::Automatic);
        let eve = NaiveDate::from_ymd_opt(2027, 1, 4).unwrap();
        e.schedule_day(&mut db, &audio, eve, 86_405, false);
        e.schedule_day(&mut db, &audio, eve, 86_406, false);
        assert_eq!(db.queue.len(), 1);
        e.schedule_day(&mut db, &audio, eve.succ_opt().unwrap(), 5, false);
        assert_eq!(db.queue.len(), 1);
    }

    #[test]
    fn evenement_vider_respecte_les_publicites() {
        let audio = Audio::new(true, "");
        let mut db = Database { next_id: 1000, ..Default::default() };
        db.settings.ads_lock_delete = true;
        db.spots = vec![spot(1, 3)];
        let seq = Sequence { id: 5, spot_ids: vec![1], enabled: true, ..Default::default() };
        let mut e = Engine::new();
        db.queue = e.build_sequence_items(&mut db, &seq, "2027-01-04", 10, 0);
        db.queue.push(item(ItemKind::Song, "A", 60.0, 0.0, 0.0));
        e.run_event(&mut db, &audio, &Event { id: 9, action: EventAction::ClearQueue, ..Default::default() });
        assert!(ids(&db.queue) == [1] && !db.queue.iter().any(|i| i.kind == ItemKind::Song));
    }

    /// La baisse du fond suit l'heure, pas le nombre d'images : une fenêtre réduite n'en dessine que quelques-unes.
    #[test]
    fn baisse_du_fond_selon_le_temps() {
        let audio = Audio::new(true, "");
        let after = |every: u64| {
            let mut db = Database { next_id: 1000, ..Default::default() };
            db.settings.bg_fade = 1.0;
            db.queue = vec![PlaylistItem { path: ici(), ..item(ItemKind::Song, "A", 60.0, 0.0, 0.0) }];
            let mut e = Engine::new();
            e.set_mode(Mode::Automatic);
            e.tick(&mut db, &audio, &|_, _| 0.0);
            e.live_talk = true;
            let t = Instant::now();
            while t.elapsed().as_millis() < 500 {
                std::thread::sleep(Duration::from_millis(every));
                e.tick(&mut db, &audio, &|_, _| 0.0);
            }
            e.current().unwrap().duck_t / t.elapsed().as_secs_f64()
        };
        let (fast, slow) = (after(8), after(100));
        assert!((fast - 1.0).abs() < 0.15 && (slow - 1.0).abs() < 0.15, "{fast} {slow}");
    }

    #[test]
    fn arguments_avec_guillemets() {
        assert_eq!(split_args(r#"-a "C:\Mes sons\x.mp3" "" & calc"#), ["-a", r"C:\Mes sons\x.mp3", "", "&", "calc"]);
        assert!(split_args("  ").is_empty());
    }

    fn item(kind: ItemKind, title: &str, end: f64, intro: f64, outro: f64) -> PlaylistItem {
        PlaylistItem { kind, title: title.into(), marks: Marks { start: 0.0, intro, refrain_in: 0.0, refrain_out: 0.0, outro, end, fade_in: 0.0 }, ..Default::default() }
    }

    fn run(e: &mut Engine, db: &mut Database, audio: &Audio, secs: f64) -> Vec<String> {
        let mut seen = vec![];
        let t0 = Instant::now();
        while t0.elapsed().as_secs_f64() < secs {
            e.tick(db, audio, &|_, _| 0.0);
            if let Some(c) = e.current() {
                if seen.last() != Some(&c.item.title) {
                    seen.push(c.item.title.clone());
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        seen
    }

    #[test]
    fn enchainement_au_point_outro_et_voice() {
        let audio = Audio::new(true, "");
        let mut db = Database::default();
        db.settings.sequences_enabled = false;
        db.queue = vec![
            item(ItemKind::Song, "A", 1.0, 0.0, 0.6),
            item(ItemKind::VoiceTrack, "VT", 0.5, 0.0, 0.0),
            item(ItemKind::VoiceIntro, "VI", 0.3, 0.0, 0.0),
            item(ItemKind::Song, "B", 1.0, 0.6, 0.0),
        ];
        // Fichier existant quelconque : le moteur ignore les objets sans fichier.
        let path = std::env::current_exe().unwrap().to_string_lossy().to_string();
        db.queue.iter_mut().for_each(|i| i.path = path.clone());
        let mut e = Engine::new();
        e.set_mode(Mode::Automatic);
        let seen = run(&mut e, &mut db, &audio, 0.75);
        // A démarre, puis le voice track démarre au point outro de A (0,6 s)
        assert_eq!(seen, vec!["A".to_string(), "VT".to_string()]);
        // pendant la voix, A (queue de mix) est toujours là et baissée
        assert!(e.decks.iter().any(|d| d.item.title == "A"));
        let seen2 = run(&mut e, &mut db, &audio, 0.5);
        // après le voice track : la chanson B démarre et la voice intro est différée (0,6 - 0,3 s)
        assert!(seen2.contains(&"B".to_string()), "{:?}", seen2);
        assert!(e.decks.iter().any(|d| d.item.title == "VI"));
        let _ = run(&mut e, &mut db, &audio, 1.2);
        assert!(e.current().is_none());
        assert!(db.history.iter().any(|h| h.title == "B"));
        assert_eq!(db.history.iter().filter(|h| h.title == "VI").count(), 1);
    }

    /// Next lance la suite sans couper la voix, qui joue jusqu'au bout de son fichier.
    #[test]
    fn la_voix_continue_apres_next() {
        let path = std::env::temp_dir().join(format!("rtone_voix_{}.wav", std::process::id()));
        let spec = hound::WavSpec { channels: 1, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(&path, spec).unwrap();
        (0..9600).for_each(|_| w.write_sample(8000i16).unwrap());
        w.finalize().unwrap();
        let p = path.to_string_lossy().to_string();
        // Fichier de 1,2 s ; `parole` : la musique reste baissée jusque-là.
        for (fade, parole) in [(0.0, 0.0), (0.0, 0.9), (0.3, 0.0)] {
            let (audio, mut out) = Audio::offline(8000);
            let mut db = Database::default();
            db.settings.sequences_enabled = false;
            db.queue = vec![
                PlaylistItem { path: p.clone(), fade_out: fade, speech_end: parole, ..item(ItemKind::VoiceTrack, "V", 0.6, 0.0, 0.0) },
                PlaylistItem { path: p.clone(), ..item(ItemKind::Song, "B", 60.0, 0.0, 0.0) },
            ];
            let mut e = Engine::new();
            e.set_mode(Mode::Automatic);
            let (t0, mut read) = (Instant::now(), 0);
            let mut jusqua = |e: &mut Engine, db: &mut Database, t: f64| {
                while t0.elapsed().as_secs_f64() < t {
                    e.tick(db, &audio, &|_, _| 0.0);
                    let due = (t0.elapsed().as_secs_f64() * 16000.0) as usize;
                    while read < due {
                        out.next();
                        read += 1;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            };
            let voix = |e: &Engine| e.decks.iter().any(|d| d.item.title == "V");
            jusqua(&mut e, &mut db, 0.4);
            assert_eq!(e.current().unwrap().item.title, "V");
            jusqua(&mut e, &mut db, 0.75);
            assert_eq!(e.current().unwrap().item.title, "B");
            assert!(voix(&e), "voix coupée à Next");
            assert_eq!(e.decks.iter().any(Deck::talking), parole > 0.0);
            jusqua(&mut e, &mut db, 1.05);
            assert_eq!(voix(&e), fade == 0.0);
            jusqua(&mut e, &mut db, 1.5);
            assert!(!voix(&e), "voix jamais retirée");
        }
        let _ = std::fs::remove_file(path);
    }

    /// Sans fondu, la chanson passe baissée sous la voix, et le reste jusqu'au bout de son fichier.
    #[test]
    fn sans_fondu_la_chanson_reste_baissee_sous_la_voix() {
        let path = std::env::temp_dir().join(format!("rtone_sous_voix_{}.wav", std::process::id()));
        let spec = hound::WavSpec { channels: 1, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(&path, spec).unwrap();
        (0..80000).for_each(|_| w.write_sample(8000i16).unwrap());
        w.finalize().unwrap();
        let p = path.to_string_lossy().to_string();
        let (audio, _out) = Audio::offline(8000);
        let mut db = Database::default();
        db.settings.sequences_enabled = false;
        db.settings.bg_fade = 0.1;
        db.queue = vec![
            PlaylistItem { path: p.clone(), ..item(ItemKind::Song, "A", 0.3, 0.0, 0.0) },
            PlaylistItem { path: p.clone(), ..item(ItemKind::VoiceTrack, "V", 0.6, 0.0, 0.0) },
            PlaylistItem { path: p, ..item(ItemKind::Song, "B", 60.0, 0.0, 0.0) },
        ];
        let mut e = Engine::new();
        e.set_mode(Mode::Automatic);
        run(&mut e, &mut db, &audio, 0.7);
        assert_eq!(e.current().unwrap().item.title, "V");
        let baisse = |e: &Engine, t: &str| e.decks.iter().find(|d| d.item.title == t).map(|d| d.duck_t);
        assert_eq!((baisse(&e, "A"), fondu_de(&e, "A")), (Some(1.0), None));
        run(&mut e, &mut db, &audio, 0.7);
        assert_eq!(e.current().unwrap().item.title, "B");
        assert_eq!((baisse(&e, "A"), fondu_de(&e, "A")), (Some(1.0), None));
        assert_eq!(baisse(&e, "B"), Some(0.0));
        let _ = std::fs::remove_file(path);
    }

    /// Voix calée : A continue dessous jusqu'à son Next, le tapis comble, B part pour finir son intro avec la voix.
    #[test]
    fn voix_calee_entre_deux_chansons() {
        let path = std::env::temp_dir().join(format!("rtone_calee_{}.wav", std::process::id()));
        let spec = hound::WavSpec { channels: 1, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(&path, spec).unwrap();
        (0..80000).for_each(|_| w.write_sample(8000i16).unwrap());
        w.finalize().unwrap();
        let p = path.to_string_lossy().to_string();
        let on = |e: &Engine, t: &str| e.decks.iter().any(|d| d.item.title == t);
        let bed = |e: &Engine| e.decks.iter().find(|d| d.role == Role::Bed).map(|d| d.fade.is_some());
        for kind in [ItemKind::VoiceTrack, ItemKind::VoiceIntro] {
            let (audio, _out) = Audio::offline(8000);
            let mut db = Database::default();
            db.settings.sequences_enabled = false;
            db.settings.bg_fade = 0.2;
            db.queue = vec![
                PlaylistItem { path: p.clone(), fade_out: 0.2, ..item(ItemKind::Song, "A", 0.8, 0.0, 0.4) },
                PlaylistItem { path: p.clone(), fit: true, carpet: p.clone(), ..item(kind, "V", 2.6, 0.0, 0.0) },
                item(ItemKind::Comment, "note", 0.0, 0.0, 0.0),
                PlaylistItem { path: p.clone(), ..item(ItemKind::Song, "B", 60.0, 0.6, 0.0) },
            ];
            let mut e = Engine::new();
            e.set_mode(Mode::Automatic);
            // Sur l'intro, la voix part au Next de A et non à son Outro.
            let from = if kind == ItemKind::VoiceTrack { 0.4 } else { 0.8 };
            run(&mut e, &mut db, &audio, from + 0.15);
            assert_eq!(e.current().unwrap().item.title, "V", "{kind:?}");
            if kind == ItemKind::VoiceTrack {
                assert!(on(&e, "A") && fondu_de(&e, "A").is_none() && bed(&e).is_none(), "A reste sous la voix");
            }
            run(&mut e, &mut db, &audio, 0.75);
            assert_eq!((e.current().unwrap().item.title.as_str(), on(&e, "A"), bed(&e)), ("V", false, Some(false)), "{kind:?} : tapis seul");
            // B démarre 2 s après la voix (2,6 - 0,6), et le tapis s'éteint.
            run(&mut e, &mut db, &audio, 0.9);
            assert_eq!(e.current().unwrap().item.title, "V", "{kind:?}");
            run(&mut e, &mut db, &audio, 0.35);
            assert_eq!(e.current().unwrap().item.title, "B", "{kind:?}");
            assert!(e.decks.iter().any(Deck::talking), "la voix finit sur l'intro");
            run(&mut e, &mut db, &audio, 0.8);
            assert_eq!(bed(&e), None, "{kind:?} : tapis éteint");
        }
        let _ = std::fs::remove_file(path);
    }

    /// Même sous une voix calée, une chanson réduite à son refrain s'éteint à la fin de ce refrain, sans fondu réglé.
    #[test]
    fn refrain_seul_sous_une_voix() {
        let path = std::env::temp_dir().join(format!("rtone_refrain_voix_{}.wav", std::process::id()));
        let spec = hound::WavSpec { channels: 1, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(&path, spec).unwrap();
        (0..80000).for_each(|_| w.write_sample(8000i16).unwrap());
        w.finalize().unwrap();
        let p = path.to_string_lossy().to_string();
        let (audio, _out) = Audio::offline(8000);
        let mut db = Database::default();
        db.settings.sequences_enabled = false;
        let mut a = PlaylistItem { path: p.clone(), refrain_only: true, ..item(ItemKind::Song, "A", 9.0, 0.0, 0.5) };
        (a.marks.refrain_in, a.marks.refrain_out) = (0.05, 0.85);
        db.queue = vec![
            a,
            PlaylistItem { path: p.clone(), fit: true, ..item(ItemKind::VoiceTrack, "V", 4.0, 0.0, 0.0) },
            PlaylistItem { path: p.clone(), ..item(ItemKind::Song, "B", 60.0, 0.0, 0.0) },
        ];
        let mut e = Engine::new();
        e.set_mode(Mode::Automatic);
        run(&mut e, &mut db, &audio, 1.2);
        assert_eq!(e.current().unwrap().item.title, "V");
        assert_eq!(fondu_de(&e, "A"), Some(crate::refrain::FADE));
        run(&mut e, &mut db, &audio, 1.2);
        assert!(!e.decks.iter().any(|d| d.item.title == "A"), "A s'est tue sous la voix");
        let _ = std::fs::remove_file(path);
    }

    /// Agenda : le fond joue son intro seul, la voix part à son point Intro, il tient sous les virgules et s'arrête à la chanson.
    #[test]
    fn agenda_sur_fond_sonore() {
        let path = std::env::temp_dir().join(format!("rtone-agenda-{}.wav", std::process::id()));
        let spec = hound::WavSpec { channels: 1, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(&path, spec).unwrap();
        (0..80000).for_each(|_| w.write_sample(8000i16).unwrap());
        w.finalize().unwrap();
        let p = path.to_string_lossy().to_string();
        let son = |k, t: &str, end, intro| PlaylistItem { path: p.clone(), ..item(k, t, end, intro, 0.0) };
        let (audio, _out) = Audio::offline(8000);
        let mut db = Database::default();
        db.settings.sequences_enabled = false;
        db.settings.bg_fade = 0.1;
        db.queue = vec![
            // Un long fondu : la voix ne doit pas l'attendre.
            PlaylistItem { fade_out: 3.0, ..son(ItemKind::Song, "A", 0.6, 0.0) },
            son(ItemKind::Bed, "Fond", 9.0, 0.6),
            // Coché par la fenêtre du voice track : son propre fond ne s'arrête pas avec elle.
            PlaylistItem { stop_bed: true, fit: true, ..son(ItemKind::VoiceTrack, "V1", 0.6, 0.0) },
            son(ItemKind::Overlay, "Virgule", 0.6, 0.0),
            son(ItemKind::VoiceTrack, "V2", 0.6, 0.0),
            // Superposés : une chanson et un jingle passent eux aussi sur le fond.
            PlaylistItem { over_bed: true, ..son(ItemKind::Song, "Sur", 0.6, 0.0) },
            PlaylistItem { over_bed: true, ..son(ItemKind::Jingle, "Jin", 0.6, 0.0) },
            son(ItemKind::Song, "B", 60.0, 0.0),
        ];
        let mut e = Engine::new();
        e.set_mode(Mode::Automatic);
        let fond = |e: &Engine| e.decks.iter().find(|d| d.role == Role::Bed).map(|d| (d.duck_t, d.fade.is_some()));
        run(&mut e, &mut db, &audio, 0.9);
        assert_eq!((e.current().unwrap().item.title.as_str(), fond(&e)), ("Fond", Some((0.0, false))), "intro à plein volume");
        assert_eq!(fondu_de(&e, "A"), Some(3.0));
        // Attend chaque objet au lieu de compter le temps : une machine chargée prend du retard.
        let attend = |e: &mut Engine, db: &mut Database, t: &str| {
            let t0 = Instant::now();
            while e.current().is_none_or(|d| d.item.title != t) && t0.elapsed().as_secs() < 5 {
                run(e, db, &audio, 0.01);
            }
        };
        for t in ["V1", "Virgule", "V2", "Sur", "Jin"] {
            attend(&mut e, &mut db, t);
            run(&mut e, &mut db, &audio, 0.25);
            assert_eq!((e.current().unwrap().item.title.as_str(), fond(&e)), (t, Some((1.0, false))));
        }
        attend(&mut e, &mut db, "B");
        assert_eq!((e.current().unwrap().item.title.as_str(), fond(&e)), ("B", Some((1.0, true))), "la chanson l'arrête");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn jamais_deux_jingles_de_suite() {
        let list = |s: &str| -> Vec<PlaylistItem> {
            s.chars()
                .map(|c| {
                    let k = match c {
                        'J' | 'P' => ItemKind::Jingle,
                        'S' => ItemKind::Spot,
                        'M' | 'm' => ItemKind::SequenceMarker,
                        'B' | 'I' => ItemKind::Bed,
                        'V' => ItemKind::VoiceTrack,
                        'c' => ItemKind::Comment,
                        _ => ItemKind::Delay,
                    };
                    // Un délai fait office de chanson : il ne demande pas de fichier.
                    let k = if c == 'C' { ItemKind::TimeAnnounce } else { k };
                    PlaylistItem { sequence_id: "PSMm".contains(c).then_some(if c == 'm' { 8 } else { 7 }), ..item(k, &c.to_string(), 60.0, if c == 'I' { 5.0 } else { 0.0 }, 0.0) }
                })
                .collect()
        };
        let twice = |s: &str, after| crate::model::double_jingles(&list(s), after);
        assert_eq!(twice("CJJJC", false), [2, 3]);
        assert_eq!(twice("JCJVJ", false), [0usize; 0]);
        assert_eq!(twice("JC", true), [0]);
        // Un commentaire ou un fond sans intro ne séparent rien ; un fond qui a une intro, si.
        assert_eq!(twice("JcBJ", false), [3]);
        assert_eq!(twice("JIJ", false), [0usize; 0]);
        // L'habillage d'une publicité reste ; une séquence pas encore développée sépare.
        assert_eq!(twice("JMPSPJC", false), [0, 5]);
        assert_eq!(twice("MPSPC", true), [0usize; 0]);
        assert_eq!(twice("JmJ", false), [0usize; 0]);

        // À l'antenne : le jingle ajouté pendant qu'un autre joue s'en va, sauf option coupée.
        let (audio, _out) = Audio::offline(8000);
        let path = std::env::temp_dir().join(format!("rtone-jingles-{}.wav", std::process::id()));
        let spec = hound::WavSpec { channels: 1, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(&path, spec).unwrap();
        (0..80000).for_each(|_| w.write_sample(8000i16).unwrap());
        w.finalize().unwrap();
        let son = |k, t: &str, end| PlaylistItem { path: path.to_string_lossy().into(), ..item(k, t, end, 0.0, 0.0) };
        for on in [true, false] {
            let mut db = Database::default();
            db.settings.sequences_enabled = false;
            db.settings.no_double_jingles = on;
            db.queue = vec![son(ItemKind::Jingle, "J1", 0.8), son(ItemKind::Song, "A", 0.6), son(ItemKind::Jingle, "J2", 9.0)];
            let mut e = Engine::new();
            e.set_mode(Mode::Automatic);
            run(&mut e, &mut db, &audio, 0.3);
            assert_eq!(e.current().unwrap().item.title, "J1");
            db.queue.insert(0, son(ItemKind::Jingle, "X", 9.0));
            run(&mut e, &mut db, &audio, 0.1);
            let left: Vec<&str> = db.queue.iter().map(|i| i.title.as_str()).collect();
            assert_eq!(left, if on { vec!["A", "J2"] } else { vec!["X", "A", "J2"] });
            if on {
                assert!(e.requests.iter().any(|r| matches!(r, Request::Message(m) if m.contains('X'))));
                run(&mut e, &mut db, &audio, 0.7);
                assert_eq!(e.current().unwrap().item.title, "A");
                assert_eq!(db.queue.len(), 1, "après une chanson, le jingle reste");
            }
        }
        let _ = std::fs::remove_file(path);
    }

    /// Chanson partie avant la voix (réglé dans l'éditeur de mix) : A, puis B à l'Outro de A, et la voix 0,5 s après.
    #[test]
    fn voix_apres_le_depart_de_la_chanson() {
        let path = std::env::temp_dir().join(format!("rtone-voix-apres-{}.wav", std::process::id()));
        let spec = hound::WavSpec { channels: 1, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(&path, spec).unwrap();
        (0..80000).for_each(|_| w.write_sample(8000i16).unwrap());
        w.finalize().unwrap();
        let p = path.to_string_lossy().to_string();
        let son = |k, t: &str, end, intro, outro| PlaylistItem { path: p.clone(), ..item(k, t, end, intro, outro) };
        for cut in [false, true] {
            let (audio, _out) = Audio::offline(8000);
            let mut db = Database::default();
            db.settings.sequences_enabled = false;
            db.queue = vec![
                son(ItemKind::Song, "A", 5.0, 0.0, 0.3),
                PlaylistItem { late: 0.5, fit: true, ..son(ItemKind::VoiceTrack, "V", 0.6, 0.0, 0.0) },
                item(ItemKind::Comment, "note", 0.0, 0.0, 0.0),
                son(ItemKind::Song, "B", 60.0, 0.0, 0.0),
                son(ItemKind::Song, "C", 60.0, 0.0, 0.0),
            ];
            let mut e = Engine::new();
            e.set_mode(Mode::Automatic);
            assert_eq!(run(&mut e, &mut db, &audio, 0.55), ["A", "B"]);
            assert!(!e.decks.iter().any(Deck::talking) && db.queue.len() == 1);
            if cut {
                // SUIVANT avant la voix : elle ne tombe pas sur C.
                e.next(&mut db, &audio);
                run(&mut e, &mut db, &audio, 0.6);
                assert!(e.current().unwrap().item.title == "C" && !e.decks.iter().any(|d| d.item.title == "V"));
                continue;
            }
            assert_eq!(run(&mut e, &mut db, &audio, 0.5), ["B"]);
            assert!(e.decks.iter().any(Deck::talking));
            run(&mut e, &mut db, &audio, 0.7);
            assert!(e.current().unwrap().item.title == "B" && !e.decks.iter().any(Deck::talking));
        }
        let _ = std::fs::remove_file(path);
    }

    /// Intro et outro plus longues que la voix : pas de blanc, pas de tapis ; et sans suite, rien ne reste en boucle.
    #[test]
    fn voix_calee_sans_blanc() {
        let path = std::env::current_exe().unwrap().to_string_lossy().to_string();
        let audio = Audio::new(true, "");
        let mut db = Database::default();
        db.settings.sequences_enabled = false;
        db.settings.bg_fade = 0.1;
        let v = |t: &str| PlaylistItem { path: path.clone(), fit: true, carpet: path.clone(), ..item(ItemKind::VoiceTrack, t, 0.6, 0.0, 0.0) };
        db.queue = vec![
            PlaylistItem { path: path.clone(), ..item(ItemKind::Song, "A", 5.0, 0.0, 0.2) },
            v("V"),
            PlaylistItem { path: path.clone(), ..item(ItemKind::Song, "B", 0.6, 0.4, 0.0) },
            PlaylistItem { marks: Marks { end: 1.6, ..Default::default() }, ..v("W") },
        ];
        let mut e = Engine::new();
        e.set_mode(Mode::Automatic);
        run(&mut e, &mut db, &audio, 0.5);
        assert_eq!(e.current().unwrap().item.title, "B");
        assert_eq!(fondu_de(&e, "A"), Some(1.0), "A, coupée avant son Next, s'éteint");
        assert!(!e.decks.iter().any(|d| d.role == Role::Bed));
        // Dernière voix de la file : son tapis part, puis s'éteint avec elle.
        run(&mut e, &mut db, &audio, 0.95);
        assert_eq!(e.current().unwrap().item.title, "W");
        assert!(e.decks.iter().any(|d| d.role == Role::Bed));
        run(&mut e, &mut db, &audio, 2.1);
        assert!(e.decks.is_empty(), "{:?}", e.decks.iter().map(|d| &d.item.title).collect::<Vec<_>>());
    }

    #[test]
    fn enchainement_chanson_au_point_next_pas_outro() {
        let e = Engine::new();
        let song_a = item(ItemKind::Song, "A", 180.0, 10.0, 150.0);
        let song_b = item(ItemKind::Song, "B", 200.0, 8.0, 0.0);
        let vt = item(ItemKind::VoiceTrack, "VT", 12.0, 0.0, 0.0);
        let vo = item(ItemKind::VoiceOutro, "VO", 10.0, 0.0, 0.0);
        let vt_with_outro = item(ItemKind::VoiceTrack, "VT2", 12.0, 0.0, 7.0);

        // Chanson -> Chanson : mix_point() et trigger_point() retournent Next (180.0), pas Outro (150.0).
        assert_eq!(song_a.mix_point(), 180.0);
        let audio = Audio::new(true, "");
        let deck_a = Deck::new(song_a.clone(), Role::Main, &audio, 0.0, 0.0);
        assert_eq!(e.trigger_point(&deck_a, Some(&song_b)), 180.0);
        assert_eq!(e.trigger_point(&deck_a, None), 180.0);

        // Chanson -> VoiceTrack / VoiceOutro : démarre au point Outro (150.0).
        assert_eq!(song_a.voice_point(), 150.0);
        assert_eq!(e.trigger_point(&deck_a, Some(&vt)), 150.0);
        assert_eq!(e.trigger_point(&deck_a, Some(&vo)), 150.0);

        // Voix -> Chanson : conserve son point Outro pour caler l'intro suivante.
        assert_eq!(vt_with_outro.mix_point(), 7.0);
    }

    /// Base dont aucun fichier n'existe, comme un import sans dossiers : rien à tirer, mais tout de suite.
    #[test]
    fn grande_base_introuvable_ne_fige_pas() {
        let mut db = Database::default();
        db.songs = (1..=17_000).map(|id| Song { id, artist: format!("A{id}"), title: format!("T{id}"), path: "absent.mp3".into(), ..Default::default() }).collect();
        let t = Instant::now();
        assert!(generate(&mut db, &mut Rng(7), crate::ntp::now().timestamp(), 12, false).is_empty());
        assert!(t.elapsed().as_secs_f64() < 2.0, "{:?}", t.elapsed());
        db.songs[16_999].path = "ici.mp3".into();
        assert_eq!(generate(&mut db, &mut Rng(7), crate::ntp::now().timestamp(), 1, false)[0].song_id, Some(17_000));
    }

    #[test]
    fn tirage_suit_les_poids() {
        let songs = [Song { id: 1, weight: 9, ..Default::default() }, Song { id: 2, weight: 1, ..Default::default() }];
        let mut rng = Rng(42);
        let n = (0..4000).filter(|_| Draw::new(&songs, &mut rng, 0, None, |_| true).pick(|_| true).unwrap().id == 1).count();
        assert!((3450..3750).contains(&n), "{n}");
    }

    #[test]
    fn rotation_de_secours_tourne_et_se_remplace() {
        let (mut e, mut db, audio, path) = moteur();
        let song = |n: &str| PlaylistItem { path: path.clone(), ..item(ItemKind::Song, n, 60.0, 0.0, 0.0) };
        // Une playlist ordinaire, qui n'est pas en boucle, peut servir de secours.
        let p = SavedPlaylist { id: 9, title: "Secours".into(), items: vec![song("S1"), song("S2"), song("S3")], ..Default::default() };
        assert!(e.start_fallback(&mut db, &p));
        run(&mut e, &mut db, &audio, 0.05);
        assert_eq!(e.current().unwrap().item.title, "S1");
        assert_eq!(e.looping().unwrap().title, "Secours");
        let jour = SavedPlaylist { id: 10, title: "Jour".into(), nonstop: true, items: vec![song("J1")], ..Default::default() };
        e.load_playlist(&mut db, &jour, true);
        assert_eq!(e.looping().unwrap().title, "Jour");
        // Vide : refusée, le générateur prend le relais.
        let mut e = Engine::new();
        assert!(!e.start_fallback(&mut db, &SavedPlaylist::default()) && !e.has_nonstop());
    }

    /// Une playlist se termine, la boucle reprend : son nom s'affiche quand sa première ligne passe, pas avant.
    #[test]
    fn nom_de_la_boucle_qui_reprend() {
        let (mut e, mut db, audio, path) = moteur();
        let song = |n: &str| PlaylistItem { path: path.clone(), ..item(ItemKind::Song, n, 0.3, 0.0, 0.0) };
        let list = |id, title: &str, nonstop, names: &[&str]| SavedPlaylist { id, title: title.into(), nonstop, items: names.iter().map(|n| song(n)).collect(), ..Default::default() };
        db.playlists = vec![list(1, "Boucle", true, &["B1", "B2", "B3", "B4"]), list(2, "Midi", false, &["M1", "M2"])];
        let (boucle, midi) = (db.playlists[0].clone(), db.playlists[1].clone());
        e.load_playlist(&mut db, &boucle, true);
        run(&mut e, &mut db, &audio, 0.1);
        e.load_playlist(&mut db, &midi, true);
        let mut seen: Vec<(String, String)> = vec![];
        let t0 = Instant::now();
        while t0.elapsed().as_secs_f64() < 6.0 && !seen.iter().any(|s| s.0 == "B2" && s.1 == "00:00 Boucle") {
            e.tick(&mut db, &audio, &|_, _| 0.0);
            let now = (e.current().map(|d| d.item.title.clone()).unwrap_or_default(), e.current_playlist.clone());
            if seen.last() != Some(&now) {
                seen.push(now);
            }
            // Fermé avant la fin de la playlist, puis rouvert : la suite est toujours connue.
            if let (Some(c), "M2") = (e.coming.first(), seen.last().unwrap().0.as_str()) {
                assert!(c.0 == "00:00 Boucle" && e.on_air_list().2.len() == 1);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let name = |t: &str| seen.iter().filter(|s| s.0 == t).map(|s| s.1.as_str()).collect::<Vec<_>>();
        assert_eq!((name("M1"), name("M2")), (vec!["00:00 Midi"], vec!["00:00 Midi"]), "{seen:?}");
        assert_eq!(name("B2").last(), Some(&"00:00 Boucle"), "{seen:?}");
    }

    /// Événement réservé aux boucles : il part pendant une boucle, jamais pendant la playlist d'un animateur chargée par-dessus,
    /// même si la boucle doit reprendre ensuite ; un ajout au milieu de la boucle ne change rien.
    #[test]
    fn evenement_seulement_pendant_une_boucle() {
        let (mut e, mut db, audio, path) = moteur();
        let song = |n: &str| PlaylistItem { path: path.clone(), ..item(ItemKind::Song, n, 60.0, 0.0, 0.0) };
        let list = |id, title: &str, nonstop| SavedPlaylist { id, title: title.into(), nonstop, items: (0..4).map(|i| song(&format!("{title}{i}"))).collect(), ..Default::default() };
        let (boucle, midi) = (list(1, "Boucle", true), list(2, "Midi", false));
        db.events = vec![Event { id: 7, time: 36_000, loop_only: true, action: EventAction::StopAutomation, ..Default::default() }];
        let day = |n: u32| NaiveDate::from_ymd_opt(2026, 3, n).unwrap();
        // L'événement est-il parti ce jour-là, à cette seconde ?
        let fires = |e: &mut Engine, db: &mut Database, n: u32, sod: u32| {
            e.mode = Mode::Automatic;
            e.schedule_day(db, &audio, day(n), sod, false);
            std::mem::replace(&mut e.mode, Mode::Automatic) == Mode::Manual
        };
        assert!(!fires(&mut e, &mut db, 1, 36_000), "rien à l'antenne");
        e.load_playlist(&mut db, &boucle, true);
        run(&mut e, &mut db, &audio, 0.05);
        assert!(e.loop_on_air() && !fires(&mut e, &mut db, 1, 36_010), "sauté : pas de rattrapage");
        assert!(fires(&mut e, &mut db, 2, 36_000) && !db.events[0].last_fired.is_empty());
        // Un objet ajouté au milieu de la boucle.
        db.queue.insert(0, PlaylistItem { uid: 5000, ..song("Pub") });
        e.trigger_next(&mut db, &audio, true);
        run(&mut e, &mut db, &audio, 0.05);
        assert!(e.current().unwrap().item.title == "Pub" && fires(&mut e, &mut db, 3, 36_000));
        // La playlist de l'animateur passe en tête ; la boucle reste derrière.
        let last = db.events[0].last_fired.clone();
        e.load_playlist_at(&mut db, &SavedPlaylist { append_previous: true, ..midi.clone() }, QueueInsert::Front);
        assert!(e.loop_on_air(), "pas encore à l'antenne");
        e.trigger_next(&mut db, &audio, true);
        run(&mut e, &mut db, &audio, 0.05);
        assert!(e.looping().is_some() && !e.loop_on_air() && !fires(&mut e, &mut db, 4, 36_000));
        assert_eq!(db.events[0].last_fired, last, "un passage sauté n'est pas noté comme exécuté");
        assert!(e.requests.iter().any(|r| matches!(r, Request::Message(m) if m.contains("sauté"))));
        // Déclenché par un autre événement : même règle. « Exécuter maintenant » passe outre, et sans l'option rien ne change.
        let ev = db.events[0].clone();
        e.run_event(&mut db, &audio, &Event { id: 8, action: EventAction::TriggerEvent(7), ..Default::default() });
        assert!(e.mode == Mode::Automatic);
        e.run_event(&mut db, &audio, &ev);
        assert!(e.mode == Mode::Manual);
        db.events[0].loop_only = false;
        assert!(fires(&mut e, &mut db, 5, 36_000));
        db.events[0].loop_only = true;
        // Fin de la playlist : la boucle reprend.
        db.queue.retain(|i| !i.title.starts_with("Midi"));
        e.trigger_next(&mut db, &audio, true);
        run(&mut e, &mut db, &audio, 0.05);
        assert!(e.loop_on_air() && fires(&mut e, &mut db, 6, 36_000));
    }

    /// Une liste ajoutée derrière une autre, ou les chansons du générateur : même règle.
    #[test]
    fn nom_d_une_liste_ajoutee_a_la_suite() {
        let (mut e, mut db, _, path) = moteur();
        let song = |n: &str| PlaylistItem { path: path.clone(), ..item(ItemKind::Song, n, 60.0, 0.0, 0.0) };
        let p = |t: &str| SavedPlaylist { title: t.into(), append_previous: true, items: vec![song(t)], ..Default::default() };
        e.load_playlist(&mut db, &p("A"), false);
        assert_eq!(e.current_playlist, "00:00 A", "rien avant elle : nommée tout de suite");
        e.load_playlist(&mut db, &p("B"), false);
        let more = [PlaylistItem { uid: 9999, ..song("g") }];
        e.announce(&db.queue, "Générateur", &more, false);
        e.announce(&db.queue, "Générateur", &[PlaylistItem { uid: 10_000, ..song("h") }], false);
        assert_eq!((e.current_playlist.as_str(), e.coming.len(), e.coming[1].1.len()), ("00:00 A", 2, 2));
        // Remplacée : ce qui était annoncé ne vient plus.
        e.load_playlist(&mut db, &p("C"), true);
        assert!(e.current_playlist == "00:00 C" && e.coming.is_empty());
    }

    #[test]
    fn playlist_en_cours_reprise_au_lancement() {
        let (mut e, mut db, _, path) = moteur();
        let song = |n: &str| PlaylistItem { path: path.clone(), ..item(ItemKind::Song, n, 60.0, 0.0, 0.0) };
        let p = SavedPlaylist { id: 10, title: "Jour".into(), start_minute: 480, nonstop: true, items: vec![song("J1"), song("J2")], ..Default::default() };
        db.playlists = vec![p.clone()];
        e.load_playlist(&mut db, &p, true);
        let (name, id, _) = e.on_air_list();
        let (name, id) = (name.to_string(), id);
        assert_eq!((name.as_str(), id), ("08:00 Jour", Some(10)));
        let resume = |db: &Database| {
            let mut n = Engine::new();
            n.resume_list(db, name.clone(), id, vec![]);
            (n.current_playlist.clone(), n.looping().map(|p| p.id))
        };
        assert_eq!(resume(&db), ("08:00 Jour".into(), Some(10)));
        // Plus en boucle, ou jetée entre-temps : le nom reste, la boucle s'arrête.
        db.playlists[0].nonstop = false;
        assert_eq!(resume(&db), ("08:00 Jour".into(), None));
        // Rotation de secours : une playlist ordinaire.
        db.settings.fallback_loop = Some(10);
        assert_eq!(resume(&db).1, Some(10));
        db.playlists[0].kind = PlaylistKind::Trashed;
        assert_eq!(resume(&db).1, None);
    }

    /// Une chanson aléatoire introuvable est tirée de nouveau ; un choix fait à la main ne change pas.
    #[test]
    fn introuvable_tiree_de_nouveau() {
        let song = |id, path: &str| Song { id, path: path.into(), title: path.into(), rating: 3, weight: 5, ..Default::default() };
        let mut db = Database { songs: vec![song(1, "absent.mp3"), song(2, "bon.mp3")], ..Default::default() };
        let hand = PlaylistItem::from_song(&db.songs[0], 10);
        let drawn = PlaylistItem { uid: 11, rule: Some(RandomRule { rating_min: 0, rating_max: 10, ..Default::default() }), ..hand.clone() };
        db.queue = vec![hand, drawn];
        let mut rng = Rng::seeded();
        assert_eq!(replace_missing(&mut db, &mut rng), 1);
        assert_eq!(db.queue.iter().map(|i| i.song_id).collect::<Vec<_>>(), [Some(1), Some(2)]);
        assert!(db.queue[1].rule.is_some());
        // Rien d'autre à proposer : la ligne reste.
        db.songs.pop();
        db.queue.remove(1);
        db.queue[0].rule = Some(RandomRule { rating_min: 0, rating_max: 10, ..Default::default() });
        assert_eq!(replace_missing(&mut db, &mut rng), 0);
        assert_eq!(db.queue[0].song_id, Some(1));
    }

    /// Une boucle dont tous les fichiers manquent n'est pas refaite à chaque image.
    #[test]
    fn boucle_introuvable_ne_tourne_pas_a_vide() {
        let (mut e, mut db, audio, _) = moteur();
        let absent = PlaylistItem { path: "absent.mp3".into(), ..item(ItemKind::Song, "X", 60.0, 0.0, 0.0) };
        let p = SavedPlaylist { nonstop: true, items: vec![absent; 3], ..Default::default() };
        e.load_playlist(&mut db, &p, true);
        let first = db.next_id;
        run(&mut e, &mut db, &audio, 0.5);
        assert!(db.next_id - first <= 3, "{}", db.next_id - first);
    }

    #[test]
    fn rotation_nonstop_regenere_a_deux_titres_restants() {
        let audio = Audio::new(true, "");
        let mut db = Database::default();
        db.settings.sequences_enabled = false;
        let rot = SavedPlaylist {
            title: "Rotation".into(),
            nonstop: true,
            items: (1..=6).map(|i| item(ItemKind::Song, &format!("R{i}"), 180.0, 0.0, 0.0)).collect(),
            ..Default::default()
        };
        let mut e = Engine::new();
        e.set_mode(Mode::Automatic);
        let mut on_air = Deck::new(item(ItemKind::Song, "ON", 180.0, 0.0, 0.0), Role::Main, &audio, 0.0, 0.0);
        on_air.current = true;
        e.decks.push(on_air);
        e.load_playlist(&mut db, &rot, true);
        assert_eq!(db.queue.len(), 6);

        // Il reste 3 fichiers : aucune régénération anticipée.
        db.queue.truncate(3);
        e.tick(&mut db, &audio, &|_, _| 0.0);
        assert_eq!(db.queue.len(), 3);

        // Il reste 2 fichiers : toute la rotation (6 titres) est régénérée à la suite.
        db.queue.truncate(2);
        let first_two: Vec<String> = db.queue.iter().map(|i| i.title.clone()).collect();
        e.tick(&mut db, &audio, &|_, _| 0.0);
        assert_eq!(db.queue.len(), 8);
        assert_eq!(
            db.queue.iter().take(2).map(|i| i.title.clone()).collect::<Vec<_>>(),
            first_two
        );
        assert_eq!(
            db.queue.iter().skip(2).map(|i| i.title.clone()).collect::<Vec<_>>(),
            vec!["R1", "R2", "R3", "R4", "R5", "R6"]
        );
    }

    /// Le titre entre peu à peu à partir de son Début ; « Passer l'Intro » le fait partir net, d'ailleurs.
    #[test]
    fn fondu_d_entree() {
        let path = std::env::temp_dir().join(format!("rtone_entree_{}.wav", std::process::id()));
        let spec = hound::WavSpec { channels: 1, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(&path, spec).unwrap();
        (0..80000).for_each(|_| w.write_sample(8000i16).unwrap());
        w.finalize().unwrap();
        for skip in [false, true] {
            let (audio, _out) = Audio::offline(8000);
            let mut db = Database::default();
            db.settings.sequences_enabled = false;
            db.settings.normalize_enabled = false;
            db.settings.master_volume = 100;
            let mut a = PlaylistItem { path: path.to_string_lossy().to_string(), ..item(ItemKind::Song, "A", 9.0, 5.0, 0.0) };
            (a.marks.start, a.marks.fade_in) = (2.0, 1.0);
            db.queue = vec![a];
            let mut e = Engine::new();
            e.skip_intro = skip;
            e.set_mode(Mode::Automatic);
            run(&mut e, &mut db, &audio, 0.2);
            let volume = |e: &Engine| e.current().unwrap().sink.as_ref().unwrap().volume();
            let debut = volume(&e);
            run(&mut e, &mut db, &audio, 1.0);
            if skip {
                assert_eq!((debut, volume(&e)), (1.0, 1.0));
            } else {
                assert!(debut < 0.5 && volume(&e) == 1.0, "{debut} puis {}", volume(&e));
            }
        }
        let _ = std::fs::remove_file(path);
    }

    /// Joue A jusqu'à son point Next (0,2 s) puis renvoie le moteur juste après la transition.
    fn passe_le_point_next(fade_out: f64, default_fade: f64, mix: MixMode, repeat: bool, with_b: bool) -> (Engine, Database) {
        let audio = Audio::new(true, "");
        let mut db = Database::default();
        db.settings.sequences_enabled = false;
        db.settings.default_fade = default_fade;
        // Fichier existant quelconque : le moteur ignore les objets sans fichier.
        let path = std::env::current_exe().unwrap().to_string_lossy().to_string();
        let a = PlaylistItem { path: path.clone(), fade_out, mix, ..item(ItemKind::Song, "A", 0.2, 0.0, 0.0) };
        db.queue = vec![a];
        if with_b {
            db.queue.push(PlaylistItem { path, ..item(ItemKind::Song, "B", 60.0, 0.0, 0.0) });
        }
        let mut e = Engine::new();
        e.repeat = repeat;
        e.set_mode(Mode::Automatic);
        run(&mut e, &mut db, &audio, 0.3);
        (e, db)
    }

    fn fondu_de(e: &Engine, title: &str) -> Option<f64> {
        e.decks.iter().find(|d| d.item.title == title).and_then(|d| d.fade).map(|f| f.1)
    }

    #[test]
    fn point_next_applique_le_fondu() {
        // Le fondu du titre s'applique, pas celui des paramètres.
        let (e, db) = passe_le_point_next(5.0, 3.0, MixMode::Standard, false, true);
        assert_eq!(e.current().unwrap().item.title, "B");
        assert_eq!(fondu_de(&e, "A"), Some(5.0));
        assert_eq!(db.history.iter().filter(|h| h.title == "A").count(), 1);
    }

    /// Un démarrage forcé éteint le titre à l'antenne avec son fondu, jamais d'un coup.
    #[test]
    fn depart_force_garde_le_fondu() {
        for (own, default, want) in [(5.0, 3.0, 5.0), (0.0, 3.0, 3.0), (0.0, 0.0, 0.4)] {
            let mut db = Database::default();
            db.settings.sequences_enabled = false;
            db.settings.default_fade = default;
            db.queue = vec![PlaylistItem { path: ici(), fade_out: own, ..item(ItemKind::Song, "A", 60.0, 0.0, 0.0) }];
            let mut e = Engine::new();
            e.set_mode(Mode::Automatic);
            run(&mut e, &mut db, &Audio::new(true, ""), 0.1);
            assert_eq!(fondu_de(&e, "A"), None);
            e.hand_over(&mut db, true, |_| false);
            assert_eq!(fondu_de(&e, "A"), Some(want));
        }
    }

    /// SUIVANT éteint le titre avec le fondu par défaut des réglages, pas d'un coup ni avec celui du titre.
    #[test]
    fn suivant_prend_le_fondu_par_defaut() {
        for (default, paused, want) in [(3.0, false, 3.0), (0.2, false, 0.2), (0.0, false, 0.4), (3.0, true, 0.4)] {
            let mut db = Database::default();
            db.settings.sequences_enabled = false;
            db.settings.default_fade = default;
            db.queue = ["A", "B"].map(|n| PlaylistItem { path: ici(), fade_out: 1.0, ..item(ItemKind::Song, n, 60.0, 0.0, 0.0) }).to_vec();
            let (mut e, audio) = (Engine::new(), Audio::new(true, ""));
            e.set_mode(Mode::Automatic);
            run(&mut e, &mut db, &audio, 0.1);
            if paused {
                e.toggle_pause();
            }
            e.next(&mut db, &audio);
            assert_eq!(fondu_de(&e, "A"), Some(want));
            assert_eq!((e.current().unwrap().item.title.as_str(), fondu_de(&e, "B")), ("B", None));
        }
    }

    /// SUIVANT alors que rien ne peut suivre (objet éliminé, action seule) : ce qui passe continue, sans blanc.
    #[test]
    fn suivant_sans_suite_ne_coupe_pas() {
        // Le fichier de test n'est pas un son : il existe, mais rien ne peut en être lu.
        let illisible = PlaylistItem { path: ici(), ..item(ItemKind::Song, "Abîmé", 60.0, 0.0, 0.0) };
        let action = PlaylistItem { command: Some(Command::Refrain(false)), ..item(ItemKind::Command, "Action", 0.0, 0.0, 0.0) };
        for suite in [action, illisible] {
            let mut db = Database::default();
            db.settings.sequences_enabled = false;
            db.settings.default_fade = 0.2;
            db.queue = vec![PlaylistItem { path: ici(), ..item(ItemKind::Song, "A", 60.0, 0.0, 0.0) }];
            let (mut e, audio) = (Engine::new(), Audio::new(true, ""));
            e.set_mode(Mode::Automatic);
            run(&mut e, &mut db, &audio, 0.1);
            db.queue.push(suite);
            let (carte, _out) = Audio::offline(8000);
            e.next(&mut db, &carte);
            run(&mut e, &mut db, &audio, 0.5);
            assert!(db.queue.is_empty());
            assert_eq!(e.current().map(|d| (d.item.title.as_str(), d.fade.is_some(), d.triggered_next)), Some(("A", false, false)));
            // La suite arrive ensuite : elle passe normalement.
            db.queue.push(PlaylistItem { path: ici(), ..item(ItemKind::Song, "B", 60.0, 0.0, 0.0) });
            e.next(&mut db, &audio);
            assert_eq!((e.current().unwrap().item.title.as_str(), fondu_de(&e, "A")), ("B", Some(0.2)));
        }
    }

    /// Un saut dans la chanson déplace la voix qui attend sur son intro ; sans place avant le chant, elle est annulée.
    #[test]
    fn saut_sous_une_voix_d_intro() {
        for (vers, attente) in [(4.0, Some(3.0)), (0.0, Some(7.0)), (9.0, None)] {
            let mut db = Database::default();
            db.settings.sequences_enabled = false;
            db.queue = vec![PlaylistItem { path: ici(), ..item(ItemKind::VoiceIntro, "V", 3.0, 0.0, 0.0) }, PlaylistItem { path: ici(), ..item(ItemKind::Song, "S", 60.0, 10.0, 0.0) }];
            let (mut e, audio) = (Engine::new(), Audio::new(true, ""));
            e.set_mode(Mode::Automatic);
            run(&mut e, &mut db, &audio, 0.1);
            e.jump_current(&mut db, &audio, vers);
            let left = e.decks.iter().find(|d| d.role == Role::Voice).map(|d| d.delay_until.unwrap().saturating_duration_since(Instant::now()).as_secs_f64());
            assert!(match (left, attente) { (Some(a), Some(b)) => (a - b).abs() < 0.1, (a, b) => a.is_none() && b.is_none() }, "{vers} : {left:?} au lieu de {attente:?}");
            assert_eq!(e.current().unwrap().item.title, "S");
        }
    }

    /// Une publicité forcée passe derrière ce qui est verrouillé en tête.
    #[test]
    fn publicite_forcee_derriere_le_verrou() {
        for timing in [EventTiming::Last, EventTiming::AtPosition] {
            let mut db = Database { next_id: 1000, ..Default::default() };
            db.settings.default_fade = 0.1;
            let son = |t: &str| PlaylistItem { path: ici(), ..item(ItemKind::Song, t, 60.0, 0.0, 0.0) };
            db.queue = vec![son("A")];
            let (mut e, audio) = (Engine::new(), Audio::new(true, ""));
            e.set_mode(Mode::Automatic);
            db.settings.sequences_enabled = false;
            run(&mut e, &mut db, &audio, 0.1);
            db.settings.sequences_enabled = true;
            db.queue = vec![PlaylistItem { uid: 1, lock_first: true, ..son("Verrou") }, PlaylistItem { uid: 2, ..son("B") }];
            db.spots = vec![Spot { id: 1, title: "Spot".into(), path: ici(), duration: 5.0, marks: Marks { end: 5.0, ..Default::default() }, ..Default::default() }];
            db.sequences = vec![Sequence { id: 5, title: "Pub".into(), time: 3600, enabled: true, forced: true, timing, position: 9, spot_ids: vec![1], ..Default::default() }];
            let day = crate::ntp::now().date_naive();
            e.schedule_day(&mut db, &audio, day, 3601, false);
            run(&mut e, &mut db, &audio, 0.1);
            assert_eq!(e.current().unwrap().item.title, "Verrou", "{timing:?}");
            assert_eq!(db.queue.iter().filter(|i| i.kind != ItemKind::SequenceMarker).map(|i| i.title.contains("Spot")).collect::<Vec<_>>(), [true, false], "{timing:?}");
        }
    }

    /// Un repère de publicité prend ses spots à l'heure de sa séquence, le jour où il passera.
    #[test]
    fn repere_de_publicite_a_son_heure() {
        let mut db = Database { next_id: 1000, ..Default::default() };
        let mut hours = vec![false; 24];
        hours[9] = true;
        db.spots = vec![Spot { id: 1, title: "Neuf".into(), path: ici(), hours: hours.clone(), start_date: "2027-01-05".into(), ..Default::default() }];
        db.sequences = vec![Sequence { id: 5, title: "Pub".into(), time: 9 * 3600 + 1800, spot_ids: vec![1], ..Default::default() }];
        let mark = PlaylistItem { sequence_id: Some(5), ..item(ItemKind::SequenceMarker, "Pub", 0.0, 0.0, 0.0) };
        let list = vec![item(ItemKind::Song, "Long", 600.0, 0.0, 0.0), mark];
        let mut e = Engine::new();
        // Chargée à 23:55 : le repère passe le lendemain, premier jour du spot.
        let eve = local_at(NaiveDate::from_ymd_opt(2027, 1, 4).unwrap(), 23 * 3600 + 3300);
        assert!(e.expand_seq_markers(&mut db, list.clone(), eve).iter().any(|i| i.spot_id == Some(1)));
        assert!(!e.expand_seq_markers(&mut db, list, eve - 7200).iter().any(|i| i.spot_id == Some(1)));
    }

    #[test]
    fn cartouche_en_boucle_lancee_avant_sa_mesure() {
        let (mut e, audio) = (Engine::new(), Audio::new(true, ""));
        let mut c = Cart { id: 3, path: ici(), looped: true, ..Default::default() };
        e.play_cart(&audio, &c, None);
        (c.duration, c.end) = (2.0, 2.0);
        c.looped = false;
        e.cart_changed(&c);
        let d = e.cart_deck(3).unwrap();
        assert!(d.ends_at.is_finite() && d.ends_at <= 2.0, "elle va au bout de son tour : {}", d.ends_at);
    }

    /// Règle Artiste : invités, accents, casse et espaces ne trompent plus la comparaison.
    #[test]
    fn meme_artiste_malgre_l_ecriture() {
        let mut st = Settings::default();
        (st.artist_sep_min, st.title_sep_min, st.album_sep_min) = (60, 0, 0);
        let s = |a: &str| Song { artist: a.into(), title: a.into(), ..Default::default() };
        let near = |a: &str, b: &str| too_close(&st, &[&Played::new(&s(a), 0)], &s(b), 600, 1.0);
        assert!(near("David Guetta feat. Sia", "David Guetta") && near("Beyoncé ", "BEYONCE"));
        assert!(!near("David Guetta feat. Sia", "Sia") && !near("Simon & Garfunkel", "Simon"));
    }

    /// Sans fondu propre, un titre continue sous le suivant jusqu'à la fin de son fichier.
    #[test]
    fn point_next_sans_fondu_joue_jusqu_au_bout() {
        let path = std::env::temp_dir().join(format!("rtone_next_{}.wav", std::process::id()));
        let spec = hound::WavSpec { channels: 1, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(&path, spec).unwrap();
        (0..9600).for_each(|_| w.write_sample(8000i16).unwrap());
        w.finalize().unwrap();
        let p = path.to_string_lossy().to_string();
        let (audio, mut out) = Audio::offline(8000);
        let mut db = Database::default();
        db.settings.sequences_enabled = false;
        db.settings.default_fade = 3.0;
        // Fichier de 1,2 s, Next à 0,4 s.
        db.queue = vec![
            PlaylistItem { path: p.clone(), ..item(ItemKind::Song, "A", 0.4, 0.0, 0.0) },
            PlaylistItem { path: p, ..item(ItemKind::Song, "B", 60.0, 0.0, 0.0) },
        ];
        let mut e = Engine::new();
        e.set_mode(Mode::Automatic);
        let (t0, mut read) = (Instant::now(), 0);
        let mut jusqua = |e: &mut Engine, db: &mut Database, t: f64| {
            while t0.elapsed().as_secs_f64() < t {
                e.tick(db, &audio, &|_, _| 0.0);
                let due = (t0.elapsed().as_secs_f64() * 16000.0) as usize;
                while read < due {
                    out.next();
                    read += 1;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        jusqua(&mut e, &mut db, 0.8);
        assert_eq!(e.current().unwrap().item.title, "B");
        assert!(e.decks.iter().any(|d| d.item.title == "A"), "A coupé à Next");
        assert_eq!(fondu_de(&e, "A"), None);
        jusqua(&mut e, &mut db, 1.5);
        assert!(!e.decks.iter().any(|d| d.item.title == "A"), "A jamais retiré");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn point_next_sans_fondu() {
        // Fichier illisible, donc sans fin de son à attendre, ou « Aucun Mix » : enchaînement net.
        for (default, mix) in [(0.0, MixMode::Standard), (3.0, MixMode::Standard), (3.0, MixMode::NoMix)] {
            let (e, _) = passe_le_point_next(0.0, default, mix, false, true);
            assert_eq!(e.current().unwrap().item.title, "B");
            assert!(!e.decks.iter().any(|d| d.item.title == "A"));
        }
    }

    #[test]
    fn point_next_dernier_titre_et_repetition() {
        // Rien à suivre : le dernier titre s'éteint puis se retire.
        let (mut e, mut db) = passe_le_point_next(0.4, 3.0, MixMode::Standard, false, false);
        assert_eq!(fondu_de(&e, "A"), Some(0.4));
        run(&mut e, &mut db, &Audio::new(true, ""), 0.5);
        assert!(e.decks.is_empty());
        assert_eq!(db.history.iter().filter(|h| h.title == "A").count(), 1);

        // Dernier titre illisible et sans fondu : il ne reste pas « en cours » indéfiniment.
        let (e, db) = passe_le_point_next(0.0, 3.0, MixMode::Standard, false, false);
        assert!(e.decks.is_empty());
        assert_eq!(db.history.iter().filter(|h| h.title == "A").count(), 1);

        // Répétition : A repart une seule fois, pendant le fondu de sa première lecture.
        let (e, db) = passe_le_point_next(3.0, 3.0, MixMode::Standard, true, true);
        assert_eq!(e.decks.iter().filter(|d| d.item.title == "A").count(), 2);
        assert_eq!(e.current().unwrap().item.title, "A");
        assert_eq!(db.queue.len(), 1);
    }

    #[test]
    fn next_reste_et_le_fondu_raccourcit() {
        let s = |end, loud| crate::preload::Sound { end, loud };
        let song = |end, fade| PlaylistItem { fade_out: fade, ..item(ItemKind::Song, "A", end, 0.0, 0.0) };
        // Assez de son après Next : rien ne change.
        assert_eq!(fit(&song(190.0, 2.0), s(195.0, 194.8)), (190.0, 2.0));
        // Fin nette trop proche : Next reste où il a été mis, le fondu raccourcit.
        assert_eq!(fit(&song(196.0, 4.0), s(197.0, 196.9)), (196.0, 1.0));
        let (next, fade) = fit(&song(200.0, 4.0), s(197.0, 196.9));
        assert!((next - 196.85).abs() < 1e-6 && (fade - 0.15).abs() < 1e-6);
        // Next après la fin du son : pas de blanc.
        assert_eq!(fit(&song(200.0, 0.0), s(195.0, 194.9)), (195.0, 0.0));
        // Le titre s'éteint de lui-même : Next reste où il est, ou vient à la fin du son.
        assert_eq!(fit(&song(196.0, 2.0), s(197.0, 190.0)), (196.0, 2.0));
        assert_eq!(fit(&song(200.0, 2.0), s(197.0, 190.0)), (197.0, 2.0));
        // Un jingle garde son Next, son fondu raccourcit.
        let j = PlaylistItem { kind: ItemKind::Jingle, ..song(8.0, 2.0) };
        assert_eq!(fit(&j, s(8.5, 8.5)), (8.0, 0.5));
        // « Aucun Mix » et « Ne rien ajouter » : réglages respectés.
        assert_eq!(fit(&PlaylistItem { mix: MixMode::NoMix, ..song(200.0, 2.0) }, s(195.0, 195.0)), (200.0, 2.0));
        assert_eq!(fit(&PlaylistItem { nothing_after: true, ..song(200.0, 2.0) }, s(195.0, 195.0)), (200.0, 2.0));
    }

    /// Fichiers connus par leur seul nom : retrouvés et prêts d'avance, enchaînés sans blanc ni coupure,
    /// et un fichier absent est sauté.
    #[test]
    fn enchainement_prepare_sans_blanc() {
        let dir = std::env::temp_dir().join(format!("rtone_prep_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sous-dossier")).unwrap();
        let spec = hound::WavSpec { channels: 1, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        for n in ["prep_a.wav", "prep_b.wav"] {
            let mut w = hound::WavWriter::create(dir.join("sous-dossier").join(n), spec).unwrap();
            (0..16000).for_each(|_| w.write_sample(8000i16).unwrap());
            w.finalize().unwrap();
        }
        let (audio, mut out) = Audio::offline(8000);
        let mut db = Database::default();
        db.settings.sequences_enabled = false;
        db.settings.normalize_enabled = false;
        db.settings.music_folders = vec![dir.to_string_lossy().into_owned()];
        // Fichiers de 2 s ; Next annoncé 1 s après la fin du son.
        let song = |n: &str| PlaylistItem { path: format!("{n}.wav"), fade_out: 0.5, ..item(ItemKind::Song, n, 3.0, 0.0, 0.0) };
        db.queue = vec![song("prep_a"), song("absent"), song("prep_b")];
        let mut e = Engine::new();
        e.prepare(&db);
        let t0 = Instant::now();
        while !e.preload.settled() {
            assert!(t0.elapsed().as_secs() < 20, "préparation trop longue");
            std::thread::sleep(Duration::from_millis(5));
        }
        e.set_mode(Mode::Automatic);
        let (t0, mut read, mut silent, mut worst, mut change) = (Instant::now(), 0, 0, 0, 0.0);
        while t0.elapsed().as_secs_f64() < 2.2 {
            e.tick(&mut db, &audio, &|_, _| 0.0);
            if change == 0.0 && e.current().is_some_and(|d| d.item.title == "prep_b") {
                change = t0.elapsed().as_secs_f64();
            }
            let due = (t0.elapsed().as_secs_f64() * 16000.0) as usize;
            while read < due {
                silent = if out.next().unwrap_or(0.0).abs() < 0.01 { silent + 1 } else { 0 };
                read += 1;
                if read > 3200 {
                    worst = worst.max(silent);
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = std::fs::remove_dir_all(dir);
        assert!((1.8..2.0).contains(&change), "suivant lancé à {change:.2} s au lieu de 1,85");
        assert!(worst < 1600, "blanc de {} ms", worst / 16);
    }

    fn moteur() -> (Engine, Database, Audio, String) {
        let mut e = Engine::new();
        e.set_mode(Mode::Automatic);
        let mut db = Database::default();
        db.settings.start_sequences = false;
        (e, db, Audio::new(true, ""), std::env::current_exe().unwrap().to_string_lossy().to_string())
    }

    #[test]
    fn actions_au_demarrage_a_la_fin_et_autonomes() {
        let (mut e, mut db, audio, path) = moteur();
        let rec = RecRef { name: "Matinale".into(), ..Default::default() };
        let mut a = PlaylistItem { path: path.clone(), ..item(ItemKind::Song, "A", 0.3, 0.0, 0.0) };
        a.on_start = vec![Command::Playlists(false), Command::StartRec(rec.clone())];
        a.on_end = vec![Command::Playlists(true), Command::StopRec(rec.clone())];
        let seule = PlaylistItem { command: Some(Command::DisableSequences), on_start: vec![Command::Events(false)], ..item(ItemKind::Command, "Action", 0.0, 0.0, 0.0) };
        db.queue = vec![a.clone(), seule, PlaylistItem { path, ..item(ItemKind::Song, "B", 60.0, 0.0, 0.0) }];
        run(&mut e, &mut db, &audio, 0.1);
        let st = &db.settings;
        assert!(!st.playlists_enabled && st.sequences_enabled && st.events_enabled);
        run(&mut e, &mut db, &audio, 0.4);
        let st = &db.settings;
        assert_eq!(e.current().unwrap().item.title, "B");
        assert!(st.playlists_enabled && !st.sequences_enabled && !st.events_enabled);
        // Une seule fois chacun, dans l'ordre.
        let recs: Vec<bool> = e.requests.iter().filter_map(|r| match r { Request::StartRec(x) if *x == rec => Some(true), Request::StopRec(x) if *x == rec => Some(false), _ => None }).collect();
        assert_eq!(recs, [true, false]);

        // STOP et fichier introuvable : ce qui a été coupé au démarrage est rétabli.
        db.queue.insert(0, a.clone());
        e.next(&mut db, &audio);
        assert!(!db.settings.playlists_enabled);
        e.stop(&mut db);
        assert!(db.settings.playlists_enabled && e.mode == Mode::Manual);
        db.queue = vec![PlaylistItem { path: "absent.mp3".into(), on_end: vec![Command::Events(true)], ..a }];
        e.trigger_next(&mut db, &audio, false);
        assert!(e.current().is_none() && db.settings.events_enabled);
    }

    fn titres(db: &Database) -> Vec<&str> {
        db.queue.iter().map(|i| i.title.as_str()).collect()
    }

    #[test]
    fn passer_en_manuel_arrete_la_suite() {
        // À la fin d'un objet, puis comme action seule dans la playlist.
        for seule in [false, true] {
            let (mut e, mut db, audio, path) = moteur();
            let song = |n: &str, end| PlaylistItem { path: path.clone(), ..item(ItemKind::Song, n, end, 0.0, 0.0) };
            let mut a = song("A", 0.2);
            db.queue = vec![song("B", 60.0)];
            if seule {
                db.queue.insert(0, PlaylistItem { command: Some(Command::StopAutomation), ..item(ItemKind::Command, "Action", 0.0, 0.0, 0.0) });
            } else {
                a.on_end = vec![Command::StopAutomation];
            }
            db.queue.insert(0, a);
            assert_eq!(run(&mut e, &mut db, &audio, 0.5), ["A"]);
            assert!(e.mode == Mode::Manual && titres(&db) == ["B"], "{seule}");
            // L'animateur lance la suite lui-même.
            e.next(&mut db, &audio);
            assert_eq!(e.current().unwrap().item.title, "B");
        }
    }

    /// Bouton Next sans rien derrière : pas de blanc à l'antenne.
    #[test]
    fn next_sans_suite_ne_coupe_pas() {
        let (mut e, mut db, audio, path) = moteur();
        db.queue = vec![PlaylistItem { path, ..item(ItemKind::Song, "A", 60.0, 0.0, 0.0) }];
        run(&mut e, &mut db, &audio, 0.1);
        db.queue = vec![PlaylistItem { path: "absent.mp3".into(), ..item(ItemKind::Song, "X", 60.0, 0.0, 0.0) }, item(ItemKind::Comment, "note", 0.0, 0.0, 0.0)];
        e.next(&mut db, &audio);
        assert_eq!(run(&mut e, &mut db, &audio, 0.2), ["A"]);
        assert!(e.requests.iter().any(|r| matches!(r, Request::Message(_))));
    }

    /// Playlist forcée pendant une pause, deux à la même seconde, et cible supprimée.
    #[test]
    fn evenements_forces_ensemble_et_en_pause() {
        let (mut e, mut db, audio, path) = moteur();
        db.settings.force_events = true;
        let song = |n: &str| PlaylistItem { path: path.clone(), ..item(ItemKind::Song, n, 60.0, 0.0, 0.0) };
        db.queue = vec![song("A"), song("B")];
        run(&mut e, &mut db, &audio, 0.1);
        e.toggle_pause();
        db.playlists = (1..=2).map(|id| SavedPlaylist { id, title: format!("P{id}"), items: vec![song(&format!("{id}a")), song(&format!("{id}b"))], ..Default::default() }).collect();
        let now = crate::ntp::now();
        let ev = |k: u64, id| Event { id: k, name: format!("E{k}"), enabled: true, time: 36_000, timing: EventTiming::Immediate, action: EventAction::LoadPlaylist { id, insert: QueueInsert::Front }, ..Default::default() };
        db.events = vec![ev(11, 1), ev(12, 2), ev(13, 99)];
        e.schedule_day(&mut db, &audio, now.date_naive(), 36_000, false);
        assert!(!e.paused);
        assert_eq!((e.current().unwrap().item.title.as_str(), titres(&db)), ("1a", vec!["1b", "2a", "2b", "B"]));
        assert!(e.requests.iter().any(|r| matches!(r, Request::Message(m) if m.contains("E13"))));
        // Déjà partis : pas une deuxième fois.
        e.schedule_day(&mut db, &audio, now.date_naive(), 36_001, false);
        assert_eq!(db.queue.len(), 4);
    }

    /// Une playlist qui attend son tour, ou qui arrive pendant une playlist protégée, ne remplace rien.
    #[test]
    fn playlist_prevue_derriere_l_autre() {
        let (mut e, mut db, _audio, path) = moteur();
        let song = |n: &str| PlaylistItem { path: path.clone(), ..item(ItemKind::Song, n, 60.0, 0.0, 0.0) };
        let list = |id, n: &str| SavedPlaylist { id, title: n.into(), items: vec![song(n)], ..Default::default() };
        e.load_scheduled(&mut db, &list(1, "A"));
        e.load_scheduled(&mut db, &SavedPlaylist { append_previous: true, ..list(2, "B") });
        assert_eq!(titres(&db), ["A", "B"]);
        e.load_scheduled(&mut db, &SavedPlaylist { no_cut: true, ..list(3, "C") });
        assert_eq!(titres(&db), ["C"]);
        e.load_scheduled(&mut db, &list(4, "D"));
        assert_eq!(titres(&db), ["C", "D"]);
    }

    /// À l'heure d'hiver ou en plein été, rien n'est rejoué ; juste après le passage à l'heure d'été, une heure.
    #[test]
    fn heure_sautee_au_printemps() {
        use chrono::{Offset, TimeZone};
        let at = |m, d, h| Local.with_ymd_and_hms(2027, m, d, h, 30, 0).unwrap();
        assert_eq!([at(1, 10, 3), at(7, 10, 3), at(10, 31, 5)].map(spring_gap), [0; 3]);
        // Seulement là où l'heure change ce jour-là.
        let shift = |t: chrono::DateTime<Local>| t.offset().fix().local_minus_utc();
        if shift(at(3, 28, 5)) > shift(at(3, 27, 5)) {
            assert_eq!([at(3, 28, 3), at(3, 28, 4)].map(spring_gap), [3600, 0]);
        }
    }

    #[test]
    fn charger_vider_et_playlist_seule() {
        let (mut e, mut db, _audio, path) = moteur();
        let song = |n: &str| PlaylistItem { path: path.clone(), ..item(ItemKind::Song, n, 60.0, 0.0, 0.0) };
        db.playlists = vec![
            SavedPlaylist { id: 1, title: "P1".into(), items: vec![song("1a"), song("1b")], ..Default::default() },
            SavedPlaylist { id: 2, title: "P2".into(), items: vec![song("2a")], scheduled: true, ..Default::default() },
        ];
        let load = |id, at| Command::Load { id, name: "P".into(), at };
        db.queue = vec![song("X"), song("Y")];
        // « Ici » garde l'ordre des actions ; « à la fin » ne le dérange pas.
        e.run_actions(&mut db, &[load(1, Place::Here), load(2, Place::Back), load(2, Place::Here)]);
        assert_eq!(titres(&db), ["1a", "1b", "2a", "X", "Y", "2a"]);
        e.run_actions(&mut db, &[load(1, Place::Replace), load(2, Place::Front)]);
        assert_eq!(titres(&db), ["2a", "1a", "1b"]);
        e.run_actions(&mut db, &[Command::ClearQueue, load(9, Place::Here), load(2, Place::Here), Command::Playlist { id: 2, name: "P2".into(), on: false }]);
        assert_eq!(titres(&db), ["2a"]);
        assert!(!db.playlists[1].scheduled);
        assert!(e.requests.iter().any(|r| matches!(r, Request::Message(m) if m.contains("n'existe plus"))));
        // Les publicités protégées restent.
        db.settings.ads_lock_delete = true;
        db.queue.push(item(ItemKind::Spot, "Pub", 20.0, 0.0, 0.0));
        e.run_actions(&mut db, &[Command::ClearQueue]);
        assert_eq!(titres(&db), ["Pub"]);
    }

    /// Le fichier choisi passe juste après l'action, avant la suite.
    #[test]
    fn fichier_aleatoire_a_sa_place() {
        let (mut e, mut db, audio, path) = moteur();
        let d = std::env::temp_dir().join(format!("rtone-hasard-moteur-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let spec = hound::WavSpec { channels: 1, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(d.join("seul.wav"), spec).unwrap();
        (0..24000).for_each(|_| w.write_sample(0i16).unwrap());
        w.finalize().unwrap();
        let song = |n: &str| PlaylistItem { path: path.clone(), ..item(ItemKind::Song, n, 60.0, 0.0, 0.0) };
        let hasard = Command::RandomFile { folder: d.to_string_lossy().into(), sub: true, file: String::new(), secs: 0, by: 0 };
        db.settings.action_sets = vec![ActionSet { id: 1, name: "H".into(), list: vec![hasard.clone()] }];
        // Jamais préparée : choisie en arrivant dessus. Deux actions de suite gardent leur ordre.
        db.queue = vec![PlaylistItem { uid: 5, command: Some(hasard.clone()), ..item(ItemKind::Command, "Action", 0.0, 0.0, 0.0) }, song("Suite")];
        e.trigger_next(&mut db, &audio, true);
        let air = e.current().map(|d| (d.item.kind, d.item.title.clone(), d.item.marks.end)).unwrap();
        assert_eq!((air.0, air.1.contains("seul"), air.2), (ItemKind::File, true, 3.0));
        assert_eq!(titres(&db), ["Suite"]);
        assert!(db.history.iter().any(|h| h.kind == ItemKind::Command && h.props.contains("seul.wav")), "le journal dit quel fichier");
        // Depuis une action enregistrée, et sans fichier : la suite continue.
        e.run_actions(&mut db, &[Command::Saved { id: 1, name: "H".into() }]);
        assert_eq!((db.queue.len(), db.queue[0].kind), (2, ItemKind::File));
        std::fs::remove_dir_all(&d).unwrap();
        e.run_actions(&mut db, &[hasard]);
        assert_eq!(db.queue.len(), 2);
        assert!(e.requests.iter().any(|r| matches!(r, Request::Message(m) if m.starts_with("Aucun fichier audio"))));
    }

    /// Le fichier de l'instant passe à sa place, par une action comme par un événement ; absent, la suite continue.
    #[test]
    fn fichier_du_moment_a_l_antenne() {
        let (mut e, mut db, audio, path) = moteur();
        let d = std::env::temp_dir().join(format!("rtone-moment-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let spec = hound::WavSpec { channels: 1, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(d.join("top_14h.wav"), spec).unwrap();
        (0..16000).for_each(|_| w.write_sample(0i16).unwrap());
        w.finalize().unwrap();
        let what = |h: u32| crate::tags::Dated { path: d.join("top_{HH}h.wav").to_string_lossy().into(), time: Some(h * 3600), ..Default::default() };
        let act = |h| PlaylistItem { uid: h as u64, command: Some(Command::DatedFile { what: what(h), file: String::new(), want: String::new(), secs: 0, by: 0 }), ..item(ItemKind::Command, "Action", 0.0, 0.0, 0.0) };
        let song = PlaylistItem { path, ..item(ItemKind::Song, "Suite", 60.0, 0.0, 0.0) };
        // 15 h n'existe pas : signalé, puis l'action suivante.
        db.queue = vec![act(15), act(14), song.clone()];
        e.trigger_next(&mut db, &audio, true);
        assert!(e.current().is_some_and(|d| d.item.path.ends_with("top_14h.wav") && d.item.marks.end == 2.0));
        assert_eq!(titres(&db), ["Suite"]);
        let absent = |e: &Engine| e.requests.iter().filter(|r| matches!(r, Request::Message(m) if m.contains("introuvable") && m.contains("top_15h"))).count();
        assert_eq!(absent(&e), 1);
        // Événements : en tête de liste, ou rien.
        let ev = |h| Event { id: 3, enabled: true, action: EventAction::DatedFile(what(h)), timing: EventTiming::First, ..Default::default() };
        e.run_event(&mut db, &audio, &ev(15));
        assert_eq!((db.queue.len(), absent(&e)), (1, 2));
        e.run_event(&mut db, &audio, &ev(14));
        assert!(db.queue.len() == 2 && db.queue[0].path.ends_with("top_14h.wav") && db.queue[0].event);
        assert_eq!(serde_json::from_str::<EventAction>(&serde_json::to_string(&ev(14).action).unwrap()).unwrap(), ev(14).action);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn actions_enregistrees_et_conditions() {
        let (mut e, mut db, _audio, _) = moteur();
        let auto = |auto, c| Command::If { when: crate::command::When { auto: Some(auto), ..Default::default() }, run: Box::new(c) };
        db.settings.action_sets = vec![
            ActionSet { id: 1, name: "Nuit".into(), list: vec![Command::Silence(false), auto(false, Command::Events(false)), auto(true, Command::Saved { id: 2, name: "Bis".into() })] },
            // S'appelle elle-même : cela s'arrête tout seul.
            ActionSet { id: 2, name: "Bis".into(), list: vec![Command::Playlists(false), Command::Saved { id: 2, name: "Bis".into() }] },
        ];
        db.settings.silence_enabled = true;
        e.run_actions(&mut db, &[Command::Saved { id: 1, name: "Nuit".into() }, Command::Marker("Fin".into())]);
        let st = &db.settings;
        assert!(!st.silence_enabled && st.events_enabled && !st.playlists_enabled);
        assert!(e.requests.iter().any(|r| matches!(r, Request::Do(Command::Marker(t)) if t == "Fin")));
        // Volumes : ceux de l'action, puis ceux de la configuration.
        e.run_actions(&mut db, &[Command::Volumes { voice: Some(80), bed: Some(10) }]);
        assert_eq!((e.vol_voice, e.bed_volume(&db.settings)), (Some(80), 10));
        e.run_actions(&mut db, &[Command::Volumes { voice: None, bed: None }]);
        assert_eq!(e.bed_volume(&db.settings), db.settings.bg_volume);
    }

    #[test]
    fn attendre_une_heure_avec_tapis() {
        let tapis = std::env::temp_dir().join(format!("rtone_attente_{}.wav", std::process::id()));
        let spec = hound::WavSpec { channels: 1, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(&tapis, spec).unwrap();
        (0..4000).for_each(|_| w.write_sample(8000i16).unwrap());
        w.finalize().unwrap();
        let (mut e, mut db, _, path) = moteur();
        let (audio, _out) = Audio::offline(8000);
        db.settings.bg_fade = 0.2;
        let song = |n: &str, end| PlaylistItem { path: path.clone(), ..item(ItemKind::Song, n, end, 0.0, 0.0) };
        // Deux secondes rondes plus loin.
        let at = crate::ntp::now().num_seconds_from_midnight() + 2;
        let wait = Command::Wait { hourly: false, at: at % 86400, max_min: 5, bed: tapis.to_string_lossy().into() };
        db.queue = vec![PlaylistItem { on_end: vec![wait, Command::Playlists(false)], ..song("A", 0.2) }, song("B", 60.0)];
        run(&mut e, &mut db, &audio, 0.5);
        assert!(e.current().unwrap().item.title.starts_with("Attendre") && titres(&db) == ["B"]);
        assert!(db.settings.playlists_enabled, "la suite des actions attend aussi l'heure");
        let bed = e.decks.iter().find(|d| d.role == Role::Bed).unwrap();
        assert!(bed.full && bed.duck_t == 0.0 && bed.fade.is_none());
        while e.current().is_some_and(|c| c.item.title != "B") {
            e.tick(&mut db, &audio, &|_, _| 0.0);
            std::thread::sleep(Duration::from_millis(5));
        }
        let now = crate::ntp::now();
        let late = now.num_seconds_from_midnight() as f64 + now.nanosecond() as f64 / 1e9 - at as f64;
        assert!((0.0..0.15).contains(&late), "{late}");
        assert!(!db.settings.playlists_enabled);
        run(&mut e, &mut db, &audio, 1.0);
        assert!(!e.decks.iter().any(|d| d.role == Role::Bed), "le tapis s'arrête à l'heure dite");

        // Heure passée, ou mode manuel : rien n'attend.
        let past = Command::Wait { hourly: false, at: at % 86400, max_min: 5, bed: String::new() };
        e.run_actions(&mut db, &[past, Command::Events(false)]);
        assert!(!db.settings.events_enabled && db.queue.is_empty());
        let _ = std::fs::remove_file(tapis);
    }

    #[test]
    fn action_refrain_vaut_des_la_chanson() {
        let (mut e, mut db, audio, path) = moteur();
        let song = |n: &str| {
            let mut s = PlaylistItem { path: path.clone(), ..item(ItemKind::Song, n, 60.0, 0.0, 0.0) };
            (s.marks.refrain_in, s.marks.refrain_out) = (20.0, 20.2);
            s
        };
        db.queue = vec![PlaylistItem { on_start: vec![Command::Refrain(true)], on_end: vec![Command::Refrain(false)], ..song("A") }, song("B")];
        run(&mut e, &mut db, &audio, 0.1);
        assert_eq!(e.current().unwrap().item.marks.start, 20.0);
        run(&mut e, &mut db, &audio, 0.3);
        let b = &e.current().unwrap().item;
        assert!(b.title == "B" && b.marks.start == 0.0 && b.marks.end == 60.0);
    }

    /// Base trop petite pour les délais : le générateur reprend la moins récente, jamais la même deux fois de suite.
    #[test]
    fn petite_base_sans_redite_immediate() {
        let (_, mut db, _, path) = moteur();
        db.songs = (1..=2).map(|id| Song { id, artist: format!("Artiste{id}"), title: format!("T{id}"), path: path.clone(), rating: 5, ..Default::default() }).collect();
        let at = crate::ntp::now().timestamp();
        for n in 0..40u64 {
            let last = n % 2 + 1;
            let played = [Played { line: None, ..Played::new(db.song(3 - last).unwrap(), at - 400) }, Played { line: None, ..Played::new(db.song(last).unwrap(), at - 200) }];
            assert_eq!(pick_song_for(&db, &mut Rng(n * 7919 + 1), None, at, &played, false, Default::default(), &[]), Some(3 - last));
        }
    }

    /// Case « Ne reproduit que le refrain » d'un objet : lui seul, sans le bouton, et pour les heures prévues aussi.
    #[test]
    fn la_case_refrain_ne_vaut_que_pour_sa_chanson() {
        let (mut e, mut db, audio, path) = moteur();
        let song = |n: &str, only| {
            let mut s = PlaylistItem { path: path.clone(), refrain_only: only, ..item(ItemKind::Song, n, 60.0, 0.0, 0.0) };
            (s.marks.refrain_in, s.marks.refrain_out) = (20.0, 20.3);
            s
        };
        db.queue = vec![song("A", true), song("B", false)];
        assert!((crate::app::advance(&db.queue[0], &db.queue[1..]) - 0.3).abs() < 1e-6);
        assert_eq!(crate::app::advance(&db.queue[1], &[]), 60.0);
        run(&mut e, &mut db, &audio, 0.1);
        let a = &e.current().unwrap().item;
        assert_eq!((a.title.as_str(), a.marks.start, a.marks.end), ("A", 20.0, 20.3));
        run(&mut e, &mut db, &audio, 0.5);
        let b = &e.current().unwrap().item;
        assert_eq!((b.title.as_str(), b.marks.start, b.marks.end), ("B", 0.0, 60.0));
    }

    /// Par la case, par le bouton, ou par le bouton enclenché pendant la chanson : elle s'éteint après son refrain au
    /// lieu de continuer sous la suivante. Une chanson entière sans fondu, elle, va toujours au bout de son fichier.
    #[test]
    fn apres_son_refrain_la_chanson_s_eteint() {
        for (only, button, during, off) in [(true, false, false, true), (false, true, false, true), (false, false, true, true), (false, false, false, false)] {
            let (mut e, mut db, audio, path) = moteur();
            let mut a = PlaylistItem { path: path.clone(), refrain_only: only, ..item(ItemKind::Song, "A", if off { 60.0 } else { 0.3 }, 0.0, 0.0) };
            if off {
                (a.marks.refrain_in, a.marks.refrain_out) = (0.05, 0.35);
            }
            db.queue = vec![a, PlaylistItem { path: path.clone(), ..item(ItemKind::Song, "B", 60.0, 0.0, 0.0) }];
            e.refrain = button;
            run(&mut e, &mut db, &audio, 0.1);
            e.refrain |= during;
            run(&mut e, &mut db, &audio, 0.45);
            assert_eq!(e.current().unwrap().item.title, "B");
            let a = e.decks.iter().find(|d| d.item.title == "A").map(|d| d.fade.map(|f| f.1));
            assert_eq!(a.flatten(), off.then_some(crate::refrain::FADE), "case {only}, bouton {button}, pendant {during}");
        }
    }

    /// Un écran superposé passe spot après spot, jamais tous à la fois.
    #[test]
    fn un_ecran_superpose_passe_un_spot_a_la_fois() {
        let (mut e, mut db, audio, path) = moteur();
        db.queue = vec![PlaylistItem { path: path.clone(), ..item(ItemKind::Song, "A", 60.0, 0.0, 0.0) }];
        run(&mut e, &mut db, &audio, 0.1);
        let spots = (0..3).map(|i| PlaylistItem { uid: 900 + i, path: path.clone(), ..item(ItemKind::Spot, &format!("S{i}"), 0.4, 0.0, 0.0) }).collect();
        e.overlay_ads(&mut db, &audio, spots);
        let now = |e: &Engine| e.decks.iter().filter(|d| d.role == Role::Overlay && d.fade.is_none() && d.pos() < d.item.marks.end).map(|d| d.item.title.clone()).collect::<Vec<_>>();
        assert_eq!(now(&e), ["S0"]);
        run(&mut e, &mut db, &audio, 0.55);
        assert_eq!(now(&e), ["S1"]);
        run(&mut e, &mut db, &audio, 0.45);
        assert_eq!(now(&e), ["S2"]);
    }

    /// « Arrêter l'automatisation » pendant un bloc enchaîné : l'objet en cours finit, le reste du bloc attend.
    #[test]
    fn stop_auto_arrete_aussi_le_bloc() {
        for stop in [false, true] {
            let (mut e, mut db, audio, path) = moteur();
            db.queue = (0..3).map(|i| PlaylistItem { uid: 900 + i, path: path.clone(), ..item(ItemKind::Song, &format!("S{i}"), 0.4, 0.0, 0.0) }).collect();
            e.chain = (900..903).map(|u| (u, 5)).collect();
            e.set_mode(Mode::Manual);
            e.next(&mut db, &audio);
            run(&mut e, &mut db, &audio, 0.1);
            assert_eq!(e.current().unwrap().item.title, "S0");
            if stop {
                e.run_actions(&mut db, &[Command::StopAutomation]);
            }
            run(&mut e, &mut db, &audio, 0.6);
            assert_eq!(db.queue.len(), if stop { 2 } else { 1 });
        }
    }

    /// Un extrait s'arrête à sa fin, même avec « Ignorer mix fin », et « Répétition » ne le reprend pas.
    #[test]
    fn un_refrain_s_arrete_a_sa_fin() {
        let (mut e, mut db, audio, path) = moteur();
        let song = PlaylistItem { path: path.clone(), ..item(ItemKind::Song, "A", 60.0, 0.0, 0.0) };
        db.queue = vec![crate::refrain::before(&song, (0.0, 0.3)), song];
        (e.ignore_mix_end, e.repeat) = (true, true);
        run(&mut e, &mut db, &audio, 0.1);
        assert!(e.current().unwrap().item.refrain);
        run(&mut e, &mut db, &audio, 0.5);
        let d = e.current().unwrap();
        assert!(!d.item.refrain && d.item.title == "A" && db.queue.is_empty());
        // Il s'éteint sous la suite au lieu de continuer jusqu'au bout du fichier.
        assert!(e.decks.iter().all(|d| !d.item.refrain || d.fade.is_some()));
    }

    /// Une voix parlée sur un refrain : il continue, baissé, et ne s'éteint qu'à son Next, ou au départ de la suivante.
    #[test]
    fn une_voix_sur_un_refrain_le_laisse_aller_a_next() {
        for (voice, early) in [(3.0, false), (0.5, true)] {
            let (mut e, mut db, audio, path) = moteur();
            let song = PlaylistItem { path: path.clone(), ..item(ItemKind::Song, "A", 60.0, 0.0, 0.0) };
            let mut r = crate::refrain::before(&song, (0.0, 1.2));
            r.marks.outro = 0.3;
            db.queue = vec![r, PlaylistItem { path: path.clone(), ..item(ItemKind::VoiceTrack, "V", voice, 0.0, 0.0) }, song];
            let fades = |e: &Engine| e.decks.iter().find(|d| d.item.refrain).map(|d| d.fade.is_some());
            run(&mut e, &mut db, &audio, 0.6);
            assert_eq!((e.current().unwrap().item.title.as_str(), fades(&e)), ("V", Some(false)), "il continue sous la voix");
            run(&mut e, &mut db, &audio, 0.4);
            assert_eq!(fades(&e), Some(early), "avant Next, seule la suivante l'éteint");
            run(&mut e, &mut db, &audio, 0.4);
            assert_eq!(fades(&e), Some(true));
        }
    }

    #[test]
    fn elimination_selon_les_voisins() {
        let ad = Near { ad: true, ..Default::default() };
        let random = Near { random: true, ..Default::default() };
        let event = Near { event: true, ..Default::default() };
        let joue = |avant: Option<PlaylistItem>, skip_if: SkipIf, apres: PlaylistItem| {
            let (mut e, mut db, audio, path) = moteur();
            let cmd = || item(ItemKind::Command, "Action", 0.0, 0.0, 0.0);
            let x = PlaylistItem { path, skip_if, on_start: vec![Command::Events(false)], ..item(ItemKind::Jingle, "X", 60.0, 0.0, 0.0) };
            // Une action entre deux objets ne les sépare pas.
            db.queue = avant.into_iter().chain([cmd(), x, cmd(), apres]).collect();
            e.trigger_next(&mut db, &audio, false);
            if e.current().is_some_and(|d| d.item.title == "avant") {
                e.trigger_next(&mut db, &audio, false);
            }
            let ok = e.current().is_some_and(|d| d.item.title == "X");
            // Éliminé : ses actions ne partent pas.
            assert_eq!(db.settings.events_enabled, !ok);
            ok
        };
        let exe = std::env::current_exe().unwrap().to_string_lossy().to_string();
        let avec = |k, n: &str| PlaylistItem { path: exe.clone(), ..item(k, n, 60.0, 0.0, 0.0) };
        let banal = || avec(ItemKind::Song, "banal");
        let tirage = |n: &str| PlaylistItem { rule: Some(Default::default()), ..avec(ItemKind::Song, n) };
        let (apres, avant) = (|n| SkipIf { after: n, ..Default::default() }, |n| SkipIf { before: n, ..Default::default() });
        assert!(joue(Some(avec(ItemKind::Spot, "avant")), SkipIf::default(), banal()));
        assert!(!joue(Some(avec(ItemKind::Spot, "avant")), apres(ad), banal()));
        assert!(joue(Some(avec(ItemKind::Spot, "avant")), avant(ad), banal()));
        assert!(!joue(None, avant(ad), item(ItemKind::SequenceMarker, "PUB", 0.0, 0.0, 0.0)));
        assert!(!joue(Some(tirage("avant")), apres(random), banal()));
        assert!(!joue(None, avant(random), tirage("T")));
        assert!(joue(None, avant(random), banal()));
        assert!(!joue(None, avant(event), PlaylistItem { event: true, ..avec(ItemKind::File, "flash") }));
        assert!(joue(None, avant(ad), PlaylistItem { event: true, ..avec(ItemKind::File, "flash") }));
    }

    /// Une publicité prévue pendant l'objet le suivra, même si elle n'est pas encore dans la playlist.
    #[test]
    fn elimination_avant_une_publicite_programmee() {
        let now = crate::ntp::now().num_seconds_from_midnight();
        if now > 86_000 {
            return; // trop près de minuit pour programmer « dans deux minutes »
        }
        let (e, mut db, _, _) = moteur();
        db.spots = vec![Spot { id: 1, ..Default::default() }];
        db.sequences = vec![Sequence { id: 2, time: now + 120, spot_ids: vec![1], ..Default::default() }];
        let long = item(ItemKind::Song, "L", 180.0, 0.0, 0.0);
        assert!(e.next_near(&db, &long).ad);
        assert!(!e.next_near(&db, &item(ItemKind::Jingle, "J", 10.0, 0.0, 0.0)).ad);
        db.settings.sequences_enabled = false;
        assert!(!e.next_near(&db, &long).ad);
        db.settings.sequences_enabled = true;
        db.sequences[0].spot_ids.clear();
        assert!(!e.next_near(&db, &long).ad);
    }

    /// « Désélaborer » : les chansons tirées redeviennent leur créneau, le reste ne bouge pas.
    #[test]
    fn deselaborer() {
        let mut db = Database::default();
        db.songs = (1..=4).map(|i| Song { id: i, title: format!("S{i}"), path: std::env::current_exe().unwrap().to_string_lossy().into(), year: 1990, duration: 200.0, ..Default::default() }).collect();
        let rule = RandomRule { year_from: 1980, ..Default::default() };
        let mut slot = PlaylistItem { uid: 7, ..PlaylistItem::random_song(rule.clone()) };
        slot.on_end = vec![Command::StopBed];
        let mut items = resolve_items(&db, &mut Rng::seeded(), vec![slot.clone(), slot.clone()], 1_800_000_000, vec![], false);
        assert!(items.iter().all(PlaylistItem::drawn_song));
        items.insert(1, PlaylistItem { kind: ItemKind::VoiceTrack, path: "v.mp3".into(), ..Default::default() });
        items.push(PlaylistItem { kind: ItemKind::Jingle, path: "j.mp3".into(), drawn: true, ..Default::default() });
        items.push(PlaylistItem::from_song(&db.songs[0], 9));
        let before = items.clone();
        items.iter_mut().for_each(PlaylistItem::undraw);
        let js = |v: &[PlaylistItem]| serde_json::to_string(v).unwrap();
        assert_eq!(js(&[items[0].clone(), items[2].clone()]), js(&[slot.clone(), slot]));
        assert_eq!((js(&items[1..2]), js(&items[3..])), (js(&before[1..2]), js(&before[3..])));
    }

    /// Une playlist élaborée passe telle quelle à l'antenne ; seuls les créneaux encore vides sont tirés.
    #[test]
    fn playlist_elaboree_figee() {
        let songs = (1..=60).map(|id| Song { id, path: format!("{id}.mp3"), title: format!("T{id}"), artist: format!("A{id}"), ..Default::default() }).collect();
        let mut db = Database { songs, ..Default::default() };
        let vide = PlaylistItem { rule: Some(Default::default()), ..Default::default() };
        let mut p = SavedPlaylist { template_items: vec![vide.clone(); 20], ..Default::default() };
        p.items = resolve_items(&db, &mut Rng(42), p.template_items.clone(), 0, vec![], false);
        p.items[3].marks.fade_in = 6.7;
        let titres = |l: &[PlaylistItem]| l.iter().map(|i| (i.song_id, i.marks.fade_in)).collect::<Vec<_>>();
        let choisis = titres(&p.items);
        assert!(choisis.iter().all(|c| c.0.is_some()));
        let mut e = Engine::new();
        e.load_playlist(&mut db, &p, true);
        assert_eq!(titres(&db.queue), choisis);
        e.insert_playlist_or_template(&mut db, &p, QueueInsert::Replace, false);
        assert_eq!(titres(&db.queue), choisis);
        // Un créneau vide est tiré, sans doubler une chanson déjà choisie ; un fichier disparu est remplacé.
        p.items.push(vide);
        p.items[0].path = "absent.mp3".into();
        p.ignore_distance = true;
        e.load_playlist(&mut db, &p, true);
        assert_eq!(titres(&db.queue)[1..20], choisis[1..]);
        assert!(db.queue[20].song_id.is_some() && !db.queue[0].path.starts_with("absent"));
    }

    /// Tirage au sort et remplacement gardent les actions posées sur la ligne.
    #[test]
    fn tirage_garde_les_actions() {
        let mut db = Database { songs: vec![Song { id: 1, ..Default::default() }, Song { id: 2, ..Default::default() }], ..Default::default() };
        db.jingles = vec![Jingle { id: 3, ..Default::default() }];
        let mut rng = Rng(42);
        let act = vec![Command::Refrain(true)];
        let ligne = |kind| PlaylistItem { kind, rule: Some(Default::default()), on_end: act.clone(), ..Default::default() };
        let out = resolve_items(&db, &mut rng, vec![ligne(ItemKind::Song), ligne(ItemKind::Jingle)], 0, vec![], false);
        assert!(out[0].song_id.is_some() && out.iter().all(|i| i.on_end == act && i.near().random));
        let r = pick_replacement_song(&mut db, &mut rng, &out[0], &[], 0, None, &[], false).unwrap();
        assert!(r.song_id != out[0].song_id && r.on_end == act);
    }

    #[test]
    fn courbes_de_fondu() {
        for c in FadeCurve::ALL {
            assert!((c.gain(0.0) - 1.0).abs() < 1e-6);
            assert!(c.gain(1.0).abs() < 1e-3);
            assert!(c.gain(0.5) < 1.0 && c.gain(0.5) > 0.0);
        }
    }

    /// Chansons en rouge à une place précise : la liste elle-même, l'antenne passée et les playlists d'à côté.
    #[test]
    fn chansons_trop_proches_a_une_place() {
        let h = |d, h: u32| local_at(NaiveDate::from_ymd_opt(2026, 12, d).unwrap(), h * 3600);
        let song = |id: u64, artist: &str| Song { id, title: format!("T{id}"), artist: artist.into(), album: format!("L{id}"), path: format!("{id}.mp3"), ..Default::default() };
        let songs = vec![song(1, "Abba"), song(2, "ABBA"), song(3, "Queen"), song(4, "Sade"), song(5, "Cher"), song(6, "Muse"), song(7, "Toto")];
        let mut db = Database { songs, ..Default::default() };
        let st = &mut db.settings;
        (st.artist_sep_min, st.title_sep_min, st.album_sep_min) = (60, 48 * 60, 0);
        (st.eve_before_min, st.eve_after_min) = (0, 0);
        let row = |id, min: f64| PlaylistItem { uid: id, song_id: Some(id), marks: Marks { end: min * 60.0, ..Default::default() }, ..Default::default() };
        let pl = |id, title: &str, date: &str, items| SavedPlaylist { id, title: title.into(), start_date: date.into(), start_minute: 480, items, ..Default::default() };
        let now = h(28, 12);
        db.song_mut(3).unwrap().last_play = h(28, 10);
        let lists = [pl(1, "Demain", "2026-12-30", vec![row(4, 4.0)]), pl(2, "Loin", "2027-01-08", vec![row(5, 4.0)])];
        let p = pl(9, "Mardi", "2026-12-29", vec![row(1, 4.0), row(6, 180.0)]);
        let ids = |r: &Report| {
            let mut v: Vec<u64> = r.songs.keys().copied().collect();
            v.sort();
            v
        };
        let rules = |r: &Report, id: u64| r.songs[&id].iter().map(|c| c.rule).collect::<Vec<_>>();

        // En deuxième position : Abba vient de passer, Queen est passé la veille, Sade est prévu le lendemain.
        let r = report_list(&db, &lists, &p, Some(1), false, now);
        assert_eq!((r.at, r.dated, ids(&r)), (h(29, 8) + 240, true, vec![1, 2, 3, 4, 6]));
        assert_eq!((rules(&r, 1), rules(&r, 2), rules(&r, 3), rules(&r, 6)), (vec![Rule::Here], vec![Rule::Artist], vec![Rule::Title], vec![Rule::Here]));
        assert_eq!((r.songs[&2][0].line, r.songs[&2][0].song.as_str()), (Some(1), "Abba - T1 2020"));
        assert_eq!((r.songs[&3][0].when, r.songs[&3][0].list.clone()), (h(28, 10), None));
        assert_eq!((r.songs[&4][0].when, r.songs[&4][0].list.as_deref()), (h(30, 8), Some("Demain")));
        // À la fin, trois heures plus tard : l'interprète peut revenir, pas la même chanson.
        assert_eq!(ids(&report_list(&db, &lists, &p, None, false, now)), [1, 3, 4, 6]);
        // La ligne remplacée ne compte pas.
        assert_eq!(ids(&report_list(&db, &lists, &p, Some(0), true, now)), [3, 4, 6]);
        // Un modèle ne se compare qu'à lui-même ; une playlist sans règles ne montre rien.
        let m = SavedPlaylist { kind: PlaylistKind::Template, ..p.clone() };
        let r = report_list(&db, &lists, &m, None, false, now);
        assert_eq!((r.dated, ids(&r)), (false, vec![1, 6]));
        let r = report_list(&db, &lists, &SavedPlaylist { ignore_distance: true, ..p.clone() }, None, false, now);
        assert!(r.off && r.songs.is_empty());

        // À l'antenne : la file, le passé, et ce qui sera lancé ensuite. La playlist lancée ce matin y est déjà.
        db.queue = vec![row(1, 4.0)];
        db.playlists = lists.into_iter().chain([pl(3, "Ce matin", "2026-12-28", vec![row(7, 4.0)]), p]).collect();
        let r = report_air(&db, now, None, false);
        assert_eq!((r.at, ids(&r)), (now + 240, vec![1, 2, 3, 4, 6]));
        assert_eq!((r.songs[&6][0].list.as_deref(), r.songs[&1][0].rule), (Some("Mardi"), Rule::Here));
        // Mêmes règles que l'élaboration : sans relâchement, elle refuse exactement ce qui est en rouge.
        let mut played = recent_plays(&db);
        played.extend(planned_plays(&db, &db.queue, now).0);
        played.extend(launched_plays(&db, &db.playlists, now, now + 60 * 86_400, None));
        let near = plays_near(&db.settings, &played, r.at);
        for s in &db.songs {
            assert_eq!(too_close(&db.settings, &near, s, r.at, 1.0), r.has(s.id), "{}", s.title);
        }
    }

    /// Refait toutes les dix secondes dans le fil de l'interface : à garder court sur une grosse base.
    #[test]
    #[ignore = "mesure"]
    fn duree_des_chansons_en_rouge() {
        let now = crate::ntp::now().timestamp();
        let songs: Vec<Song> = (1..=20_000u64).map(|id| Song { id, title: format!("Titre {id}"), artist: format!("Artiste {}", id % 3000), album: format!("Album {}", id % 6000), last_play: now - id as i64 * 200, ..Default::default() }).collect();
        let mut db = Database { songs, ..Default::default() };
        let row = |id| PlaylistItem { uid: id, song_id: Some(id), marks: Marks { end: 210.0, ..Default::default() }, ..Default::default() };
        db.queue = (1..=300).map(|i| row(i * 60)).collect();
        db.playlists = (0..24).map(|h| SavedPlaylist { id: h + 1, start_minute: h as u32 * 60, items: (1..=20).map(|i| row(i * 900 + h)).collect(), ..Default::default() }).collect();
        for _ in 0..3 {
            let t = Instant::now();
            let air = report_air(&db, now, None, false).songs.len();
            let a = t.elapsed();
            let list = report_list(&db, &db.playlists, &db.playlists[5], None, false, now).songs.len();
            println!("file : {air} en {a:?} ; playlist : {list} en {:?}", t.elapsed() - a);
        }
    }

    /// Élaborer une playlist tient compte de sa date et des playlists prévues autour d'elle.
    #[test]
    fn elaboration_compare_les_playlists_voisines() {
        let jour = |d| NaiveDate::from_ymd_opt(2026, 12, d).unwrap();
        let h = |d, h: u32| local_at(jour(d), h * 3600);
        let songs = (1..=4).map(|id| Song { id, path: format!("{id}.mp3"), title: format!("T{id}"), artist: format!("A{id}"), ..Default::default() }).collect();
        let mut db = Database { songs, ..Default::default() };
        let st = &mut db.settings;
        (st.artist_sep_min, st.title_sep_min, st.album_sep_min) = (60, 180, 0);
        (st.eve_before_min, st.eve_after_min) = (60, 60);
        let titre = |id| PlaylistItem { song_id: Some(id), marks: Marks { end: 200.0, ..Default::default() }, ..Default::default() };
        let pl = |id, date: &str, heure: u32, items| SavedPlaylist { id, start_date: date.into(), start_minute: heure * 60, items, ..Default::default() };
        let vide = PlaylistItem { rule: Some(Default::default()), marks: Marks { end: 180.0, ..Default::default() }, ..Default::default() };
        // Mardi 29 à 8 h : la veille à la même heure, deux heures avant, et le lendemain à la même heure.
        let p = pl(9, "2026-12-29", 8, vec![vide]);
        let mut autres = vec![pl(1, "2026-12-28", 8, vec![titre(1)]), pl(2, "2026-12-29", 6, vec![titre(2)]), pl(3, "2026-12-30", 8, vec![titre(3)])];
        let now = h(27, 12);
        for graine in 1..40 {
            let (at, played) = plays_around(&db, &autres, &p, now);
            assert_eq!(at, h(29, 8));
            let out = resolve_items(&db, &mut Rng(graine), p.items.clone(), at, played, false);
            assert_eq!(out[0].song_id, Some(4));
        }
        let quand = |autres: &[SavedPlaylist], p: &SavedPlaylist| {
            let mut v: Vec<_> = plays_around(&db, autres, p, now).1.into_iter().map(|x| (x.when, x.title)).collect();
            v.sort();
            v
        };
        // Sa propre version enregistrée, un modèle et une playlist lointaine ne comptent pas.
        let modele = SavedPlaylist { kind: PlaylistKind::Template, ..pl(5, "", 7, vec![titre(4)]) };
        assert!(quand(&[pl(9, "2026-12-29", 7, vec![titre(4)]), modele, pl(6, "2027-01-15", 8, vec![titre(4)])], &p).is_empty());
        // Même horaire : la date précise l'emporte. Une playlist est coupée par la suivante.
        autres = vec![pl(1, "2026-12-29", 5, vec![titre(1)]), pl(2, "", 5, vec![titre(2)])];
        assert!(!quand(&autres, &p).contains(&(h(29, 5), "t2".into())) && quand(&autres, &p).contains(&(h(30, 5), "t2".into())));
        let long = PlaylistItem { marks: Marks { end: 7000.0, ..Default::default() }, ..titre(1) };
        autres = vec![pl(1, "2026-12-29", 7, vec![long, titre(2)])];
        assert_eq!(quand(&autres, &p), [(h(29, 7), "t1".into())]);
        // En boucle : les titres reviennent jusqu'à la playlist suivante.
        autres[0].items = vec![PlaylistItem { marks: Marks { end: 1200.0, ..Default::default() }, ..titre(1) }];
        autres[0].nonstop = true;
        assert_eq!(quand(&autres, &p).len(), 3);
        // Jours cochés : le prochain mardi, ou le suivant si l'heure est passée.
        let mardi = SavedPlaylist { days: (0..7).map(|d| d == 1).collect(), ..pl(9, "", 8, vec![]) };
        assert_eq!(next_airing(&mardi, now), Some(h(29, 8)));
        assert_eq!(next_airing(&mardi, h(29, 9)), Some(local_at(NaiveDate::from_ymd_opt(2027, 1, 5).unwrap(), 8 * 3600)));
        assert_eq!(next_airing(&p, h(29, 9)), None);
    }

    /// Ce qui est tiré à l'antenne évite aussi les chansons prévues le lendemain à la même heure.
    #[test]
    fn a_l_antenne_le_lendemain_compte() {
        let songs = (1..=4).map(|id| Song { id, path: format!("{id}.mp3"), title: format!("T{id}"), artist: format!("A{id}"), marks: Marks { end: 200.0, ..Default::default() }, ..Default::default() }).collect();
        let mut db = Database { songs, ..Default::default() };
        let st = &mut db.settings;
        (st.artist_sep_min, st.title_sep_min, st.album_sep_min) = (1, 1, 0);
        (st.eve_before_min, st.eve_after_min) = (60, 60);
        st.clock.clear();
        let demain = crate::ntp::now() + chrono::Duration::days(1);
        let titre = |id| PlaylistItem { song_id: Some(id), marks: Marks { end: 200.0, ..Default::default() }, ..Default::default() };
        let vide = PlaylistItem { rule: Some(Default::default()), marks: Marks { end: 180.0, ..Default::default() }, ..Default::default() };
        let prevue = SavedPlaylist { id: 1, title: "Demain".into(), start_date: demain.format("%Y-%m-%d").to_string(), start_minute: demain.hour() * 60 + demain.minute(), items: vec![titre(1), titre(2), titre(3)], ..Default::default() };
        db.playlists = vec![prevue];
        let boucle = SavedPlaylist { id: 2, title: "Boucle".into(), nonstop: true, items: vec![vide.clone()], ..Default::default() };
        let mut e = Engine::new();
        for graine in 1..30 {
            e.rng = Rng(graine);
            db.queue.clear();
            e.load_playlist_at(&mut db, &boucle, QueueInsert::Replace);
            assert_eq!(db.queue[0].song_id, Some(4), "playlist lancée");
            db.queue.clear();
            e.append_nonstop_rotation(&mut db, &boucle);
            assert_eq!(db.queue[0].song_id, Some(4), "tour de boucle suivant");
            db.queue.clear();
            e.insert_playlist_or_template(&mut db, &boucle, QueueInsert::Replace, false);
            assert_eq!(db.queue[0].song_id, Some(4), "playlist insérée");
            db.queue = vec![PlaylistItem { rule: Some(Default::default()), ..titre(1) }];
            assert_eq!(e.replace_random(&mut db, 0).as_deref().map(|t| t.contains("T4")), Some(true), "remplacement");
            db.queue.clear();
            let now = crate::ntp::now().timestamp();
            assert_eq!(generate(&mut db, &mut Rng(graine), now, 1, false)[0].song_id, Some(4), "générateur");
        }
        // Sans la playlist du lendemain, les autres chansons sortent aussi.
        let prevue = std::mem::take(&mut db.playlists);
        let autres = (1..30).filter(|g| generate(&mut db, &mut Rng(*g), crate::ntp::now().timestamp(), 1, false)[0].song_id != Some(4)).count();
        assert!(autres > 0);
        db.playlists = prevue;
        // Tout est prévu demain : l'antenne ne reste pas vide pour autant.
        db.playlists[0].items.push(titre(4));
        db.queue.clear();
        e.load_playlist_at(&mut db, &boucle, QueueInsert::Replace);
        assert!(db.queue[0].song_id.is_some());
    }

    #[test]
    fn regle_de_la_veille() {
        let st = Settings { eve_before_min: 60, eve_after_min: 120, ..Default::default() };
        let (day, h) = (86_400, 3_600);
        let yes = |d: i64| same_time_as_eve(&st, 1_000_000 + d, 1_000_000, 1.0);
        assert!(yes(day) && yes(day - h) && yes(day + 2 * h));
        assert!(!yes(day - h - 60) && !yes(day + 2 * h + 60) && !yes(0) && !yes(2 * day));
        let off = Settings { eve_before_min: 0, eve_after_min: 0, ..Default::default() };
        assert!(!same_time_as_eve(&off, day, 0, 1.0));
    }

    /// Mois, jours, heures et dates valent pour tous les tirages : créneaux aléatoires, remplacement et générateur.
    #[test]
    fn restrictions_de_diffusion() {
        let (noel, mai) = (local_at(NaiveDate::from_ymd_opt(2027, 12, 25).unwrap(), 50_000), local_at(NaiveDate::from_ymd_opt(2027, 5, 25).unwrap(), 50_000));
        let only = |n: usize, i: usize| (0..n).map(|k| k == i).collect::<Vec<bool>>();
        let song = |id, title: &str| Song { id, artist: title.into(), title: title.into(), path: format!("{title}.mp3"), duration: 200.0, marks: Marks { end: 200.0, ..Default::default() }, ..Default::default() };
        let mut db = Database { next_id: 100, ..Default::default() };
        db.songs = vec![
            Song { months: only(12, 11), ..song(1, "Noel") },
            Song { months: only(12, 4), ..song(2, "Mai") },
            Song { hours: vec![false; 24], ..song(3, "Jamais") },
            Song { expiration: "2027-01-01".into(), ..song(4, "Finie") },
        ];
        let jingle = |id, month| Jingle { id, path: format!("{id}.wav"), months: only(12, month), ..Default::default() };
        db.jingles = vec![jingle(11, 11), jingle(12, 4), Jingle { days: vec![false; 7], ..jingle(13, 11) }];
        let rows = || vec![PlaylistItem::random_song(Default::default()), PlaylistItem::random_jingle(Default::default())];
        for seed in 1..30 {
            let mut rng = Rng(seed);
            let mut pick = |at| resolve_items(&db, &mut rng, rows(), at, vec![], seed % 2 == 0);
            let (a, b) = (pick(noel), pick(mai));
            assert_eq!((a[0].song_id, a[1].path.as_str(), b[0].song_id, b[1].path.as_str()), (Some(1), "11.wav", Some(2), "12.wav"));
            assert_eq!((pick_song(&db, &mut rng, None, noel, &[], true), pick_song(&db, &mut rng, None, mai, &[], true)), (Some(1), Some(2)));
        }
        // Rien de permis : le créneau reste vide, il sera sauté à l'antenne.
        let aout = local_at(NaiveDate::from_ymd_opt(2027, 8, 25).unwrap(), 50_000);
        assert!(resolve_items(&db, &mut Rng(7), rows(), aout, vec![], false).iter().all(|i| i.undecided()));
    }

    /// Aucune chanson ne respecte les délais : la solution de repli passe, sans aucun délai, et le journal le dit.
    #[test]
    fn solution_de_repli() {
        let at = local_at(NaiveDate::from_ymd_opt(2027, 3, 2).unwrap(), 15 * 3600 + 240);
        let song = |id: u64, genre: &str, rating| Song { id, artist: format!("Artiste{id}"), title: format!("Repli{id}"), genre: genre.into(), rating, year: 0, path: format!("{id}.mp3"), category: "Hits".into(), ..Default::default() };
        let mut db = Database { songs: vec![song(1, "Rock", 5), song(2, "Rock", 5), song(3, "Pop", 9), song(4, "Pop", 2)], ..Default::default() };
        let rock = || RandomRule { styles: vec!["Rock".into()], ..Default::default() };
        let slot = || vec![PlaylistItem::random_song(rock())];
        // Toutes viennent de passer, celle du repli aussi.
        let played = |db: &Database| db.songs.iter().map(|s| Played::new(s, at - 120)).collect::<Vec<_>>();
        let tirer = |db: &Database, seed| resolve_items(db, &mut Rng(seed), slot(), at, played(db), false)[0].song_id;
        let logged = |what: &str| crate::logger::displayed_errors().iter().any(|e| e.message.contains(what));
        assert!((1..10).all(|n| matches!(tirer(&db, n), Some(1 | 2))), "sans repli : comme avant");
        assert!(logged("pour le mardi 02/03/2027 à 15:04") && logged("Choisie sans respecter les délais : « Artiste1 - Repli1 »"));
        db.settings.rescue_on = true;
        db.settings.rescue = RandomRule { styles: vec!["Pop".into()], rating_min: 6, ..Default::default() };
        assert!((1..10).all(|n| tirer(&db, n) == Some(3)));
        assert!(logged("2 chanson(s) répondent") && logged(") : « Artiste3 - Repli3 »"));
        // Le créneau garde ses critères : il peut être élaboré de nouveau.
        assert_eq!(resolve_items(&db, &mut Rng(1), slot(), at, played(&db), false)[0].rule, Some(rock()));
        // Le générateur aussi, quelle que soit la catégorie voulue.
        assert!((1..10).all(|n| pick_song(&db, &mut Rng(n), Some("Hits"), at, &played(&db), false) == Some(3)));
        // Une chanson respecte les règles : le repli ne sert pas.
        let libres = vec![Played::new(&db.songs[0], at - 120)];
        assert!((1..10).all(|n| resolve_items(&db, &mut Rng(n), slot(), at, vec![Played::new(&db.songs[0], at - 120)], false)[0].song_id == Some(2)));
        assert!((1..10).all(|n| pick_song(&db, &mut Rng(n), None, at, &libres, false) != Some(1)));
        // Aucune chanson n'a le style demandé : le repli évite un créneau vide, même délais ignorés.
        db.songs.retain(|s| s.genre != "Rock");
        assert!(resolve_items(&db, &mut Rng(1), slot(), at, vec![], true)[0].song_id == Some(3) && logged("aucune chanson ne répond à ces critères"));
        // Repli sans aucune chanson : le créneau reste vide, et c'est dit.
        db.settings.rescue.styles = vec!["Jazz".into()];
        assert!(resolve_items(&db, &mut Rng(1), slot(), at, vec![], false)[0].undecided() && logged("La solution de repli ne donne aucune chanson non plus. Aucune chanson placée"));
    }

    #[test]
    fn generateur_respecte_appreciation_et_distance() {
        let mut db = crate::demo::demo_database();
        db.settings.gen_rating_min = 8;
        db.settings.gen_rating_max = 10;
        let mut rng = Rng(42);
        let items = generate(&mut db, &mut rng, crate::ntp::now().timestamp(), 10, false);
        assert!(!items.is_empty());
        for it in &items {
            let s = db.song(it.song_id.unwrap()).unwrap();
            assert!(s.rating >= 8, "appréciation {}", s.rating);
        }
        // pas deux fois le même artiste de suite
        for w in items.windows(2) {
            let a = db.song(w[0].song_id.unwrap()).unwrap().artist.clone();
            let b = db.song(w[1].song_id.unwrap()).unwrap().artist.clone();
            assert_ne!(a, b);
        }
    }

    /// Un flux passe à l'antenne, puis laisse la place : au titre attendu, faute de son, ou si
    /// l'adresse ne répond pas.
    #[test]
    fn flux_externe_et_fin_automatique() {
        let Some(ffmpeg) = crate::streaming::find_ffmpeg() else { return };
        let base = crate::live::tests::serveur(8.0);
        let (audio, mut out) = Audio::offline(8000);
        let mut db = Database::default();
        db.settings.sequences_enabled = false;
        db.settings.normalize_enabled = false;
        db.webcast.ffmpeg = ffmpeg;
        let fiche = |id, p: &str| crate::streams::ExtStream { id, name: p.into(), url: format!("{base}{p}"), stop_on: vec!["fin direct".into()], patience: 2, ..Default::default() };
        db.ext_streams = vec![fiche(1, "/direct"), fiche(2, "/muet"), fiche(3, "/rien")];
        db.queue = db.ext_streams.iter().map(|s| s.item(100 + s.id)).collect();
        db.queue.insert(0, item(ItemKind::Delay, "avant", 4.0, 0.0, 0.0));
        db.queue.push(item(ItemKind::Delay, "B", 60.0, 0.0, 0.0));
        assert!(db.queue[1].open_ended());
        let mut e = Engine::new();
        e.set_mode(Mode::Automatic);
        let (t0, mut read) = (Instant::now(), 0);
        // Objet à l'antenne, heure de son départ, son le plus fort et premier instant où il s'entend.
        let mut seen: Vec<(String, f64, f32, f64)> = vec![];
        while t0.elapsed().as_secs_f64() < 17.0 && seen.last().map(|s| s.0.as_str()) != Some("B") {
            e.tick(&mut db, &audio, &|_, _| 0.0);
            let now = t0.elapsed().as_secs_f64();
            let title = e.current().map(|d| d.item.title.clone()).unwrap_or_default();
            if seen.last().map(|s| &s.0) != Some(&title) {
                seen.push((title, now, 0.0, 0.0));
            }
            while read < (now * 16000.0) as usize {
                let v = out.next().unwrap_or(0.0).abs();
                let s = seen.last_mut().unwrap();
                s.2 = s.2.max(v);
                if v > 0.1 && s.3 == 0.0 {
                    s.3 = now - s.1;
                }
                read += 1;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        println!("{seen:?}");
        let names: Vec<&str> = seen.iter().map(|s| s.0.as_str()).collect();
        assert_eq!(names, ["avant", "/direct", "/muet", "B"], "« /rien » est sauté");
        assert!(seen[1].2 > 0.2 && seen[1].3 < 0.3, "le flux part aussitôt, ouvert d'avance");
        // Coupé par son titre : ni trop tôt, ni au bout de l'attente.
        assert!((1.5..6.5).contains(&(seen[2].1 - seen[1].1)));
        assert!((1.9..3.5).contains(&(seen[3].1 - seen[2].1)), "2 s sans son");
        assert!(db.history.iter().any(|h| h.kind == ItemKind::Stream && h.title == "/direct"));
        assert!(!db.settings.music_folders.iter().any(|f| f.contains("http")));
    }

    /// Le signal DTMF d'un studio distant fait passer à la suite, sans qu'un seul bip ne s'entende.
    #[test]
    fn flux_coupe_par_signal_dtmf() {
        let Some(ffmpeg) = crate::streaming::find_ffmpeg() else { return };
        let base = crate::live::tests::serveur(7.0);
        let (audio, mut out) = Audio::offline(8000);
        let mut db = Database::default();
        db.settings.sequences_enabled = false;
        db.settings.normalize_enabled = false;
        db.webcast.ffmpeg = ffmpeg;
        db.ext_streams = vec![crate::streams::ExtStream { id: 1, name: "studio".into(), url: format!("{base}/dtmf"), dtmf_stop: "a9#".into(), ..Default::default() }];
        db.queue = vec![item(ItemKind::Delay, "avant", 3.0, 0.0, 0.0), db.ext_streams[0].item(101), item(ItemKind::Delay, "B", 60.0, 0.0, 0.0)];
        let mut e = Engine::new();
        e.set_mode(Mode::Automatic);
        let (t0, mut heard, mut start, mut end) = (Instant::now(), vec![], None, None);
        while t0.elapsed().as_secs_f64() < 14.0 && end.is_none_or(|t: f64| t0.elapsed().as_secs_f64() < t + 1.0) {
            e.tick(&mut db, &audio, &|_, _| 0.0);
            let now = t0.elapsed().as_secs_f64();
            match e.current().map(|d| d.item.title.as_str()) {
                Some("studio") => start = start.or(Some(now)),
                Some("B") => end = end.or(Some(now)),
                _ => {}
            }
            while heard.len() < (now * 16000.0) as usize {
                heard.push((out.next().unwrap_or(0.0) * 32767.0) as i16);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let (start, end) = (start.unwrap(), end.expect("le signal doit couper le flux"));
        let mono: Vec<i16> = heard.iter().step_by(2).copied().collect();
        let first = mono.iter().position(|s| s.abs() > 2000).unwrap() as f64 / 8000.0;
        let last = mono.iter().rposition(|s| s.abs() > 2000).unwrap() as f64 / 8000.0;
        println!("flux de {start:.2} à {end:.2} s, entendu de {first:.2} à {last:.2} s");
        assert!(first - start < 0.3, "aucun retard ajouté à un flux ouvert d'avance");
        assert!(last - first > 2.0 && (end - last).abs() < 0.15, "la suite s'enchaîne");
        assert!(crate::dtmf::tests::touches(8000, &mono).is_empty(), "aucun bip à l'antenne");
    }

    /// Un délai de 0 s tient l'antenne jusqu'à SUIVANT ; un délai avec une durée repart tout seul.
    #[test]
    fn delai_sans_fin_attend_suivant() {
        let audio = Audio::new(true, "");
        let mut db = Database::default();
        db.settings.sequences_enabled = false;
        db.queue = vec![item(ItemKind::Delay, "court", 0.3, 0.0, 0.0), item(ItemKind::Delay, "sans fin", 0.0, 0.0, 0.0), item(ItemKind::Delay, "B", 60.0, 0.0, 0.0)];
        assert!(!db.queue[0].open_ended() && db.queue[1].open_ended());
        let wait = PlaylistItem { command: Some(Command::ClearQueue), ..db.queue[1].clone() };
        assert!(!wait.open_ended(), "une attente jusqu'à une heure a toujours une fin");
        let mut e = Engine::new();
        e.set_mode(Mode::Automatic);
        run(&mut e, &mut db, &audio, 1.5);
        assert_eq!(e.current().unwrap().item.title, "sans fin");
        e.next(&mut db, &audio);
        assert_eq!(e.current().unwrap().item.title, "B");
    }

    /// Une playlist qui coupe l'antenne à son heure doit s'entendre dès son premier objet.
    #[test]
    fn playlist_qui_coupe_garde_le_son() {
        let path = std::env::temp_dir().join(format!("rtone_coupe_{}.wav", std::process::id()));
        let spec = hound::WavSpec { channels: 1, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(&path, spec).unwrap();
        (0..80000).for_each(|_| w.write_sample(8000i16).unwrap());
        w.finalize().unwrap();
        let (audio, _out) = Audio::offline(8000);
        let mut db = Database::default();
        db.queue = vec![item(ItemKind::Delay, "avant", 60.0, 0.0, 0.0)];
        let mut e = Engine::new();
        e.set_mode(Mode::Automatic);
        e.tick(&mut db, &audio, &|_, _| 0.0);
        let p = SavedPlaylist { stop_current: true, items: vec![PlaylistItem { path: path.to_string_lossy().into(), ..item(ItemKind::Song, "A", 9.0, 0.0, 0.0) }], ..Default::default() };
        e.load_playlist(&mut db, &p, true);
        e.tick(&mut db, &audio, &|_, _| 0.0);
        let d = e.current().unwrap();
        assert!(d.item.title == "A" && d.sink.is_some());
        let _ = std::fs::remove_file(path);
    }

    /// Un silence à l'antenne fait passer au suivant ; un son bas, une cartouche, une pause ou le
    /// mode manuel, non.
    #[test]
    fn detecteur_de_silence() {
        let dir = std::env::temp_dir().join(format!("rtone_silence_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let spec = hound::WavSpec { channels: 1, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        // `on` secondes de son au niveau `v`, puis du souffle presque nul, et du son à la toute fin.
        let wav = |n: &str, on: usize, v: i16| {
            let p = dir.join(n);
            let mut w = hound::WavWriter::create(&p, spec).unwrap();
            (0..160_000).for_each(|i| w.write_sample(if i < on * 8000 || i > 150_000 { v } else { 20 }).unwrap());
            w.finalize().unwrap();
            p.to_string_lossy().to_string()
        };
        let (trou, bas, fort) = (wav("trou.wav", 1, 8000), wav("bas.wav", 20, 300), wav("fort.wav", 20, 8000));
        let casse = dir.join("casse.wav").to_string_lossy().to_string();
        std::fs::write(&casse, b"rien d'audible").unwrap();
        // Instant du passage à « B », ou `None` au bout de `max` secondes.
        let joue = |path: &str, max: f64, gere: &dyn Fn(&mut Engine, &mut Database, &Audio, f64)| -> Option<f64> {
            let (audio, mut out) = Audio::offline(8000);
            let mut db = Database::default();
            db.settings.sequences_enabled = false;
            db.settings.silence_secs = 2;
            let song = |n: &str, p: &str| PlaylistItem { path: p.into(), ..item(ItemKind::Song, n, 19.0, 0.0, 0.0) };
            db.queue = vec![song("A", path), song("B", &fort)];
            let mut e = Engine::new();
            e.set_mode(Mode::Automatic);
            let (t0, mut read) = (Instant::now(), 0);
            while t0.elapsed().as_secs_f64() < max {
                let now = t0.elapsed().as_secs_f64();
                gere(&mut e, &mut db, &audio, now);
                e.tick(&mut db, &audio, &|_, _| 0.0);
                if e.current().is_some_and(|d| d.item.title == "B") {
                    assert!(e.requests.iter().any(|r| matches!(r, Request::Message(m) if m.contains("Silence") || m.contains("illisible"))));
                    return Some(now);
                }
                while read < (now * 16000.0) as usize {
                    out.next();
                    read += 1;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            None
        };
        let rien = |_: &mut Engine, _: &mut Database, _: &Audio, _: f64| {};
        std::thread::scope(|s| {
            let j = &joue;
            let (trou, bas, fort, casse) = (&trou, &bas, &fort, &casse);
            let a = s.spawn(move || j(trou, 6.0, &rien));
            let b = s.spawn(move || j(bas, 4.0, &rien));
            let c = s.spawn(move || j(casse, 6.0, &rien));
            let manuel = s.spawn(move || j(trou, 5.0, &|e, _, _, t| if t > 0.5 { e.mode = Mode::Manual }));
            let coupe = s.spawn(move || j(trou, 5.0, &|_, db, _, _| db.settings.silence_enabled = false));
            let seul = s.spawn(move || j(trou, 5.0, &|_, db, _, t| if t > 0.5 { db.queue.clear() }));
            let pause = s.spawn(move || {
                j(trou, 9.0, &|e, _, _, t| if e.paused != (2.0..4.0).contains(&t) { e.toggle_pause() })
            });
            // Une cartouche s'entend de 2 à 4 s : le silence ne compte qu'ensuite.
            let cart = s.spawn(move || {
                let deja = std::cell::Cell::new(false);
                j(trou, 9.0, &|e, _, audio, t| {
                    if t > 2.0 && !deja.replace(t > 2.0) {
                        e.play_cart(audio, &Cart { name: "c".into(), path: fort.clone(), end: 2.0, whole: false, ..Default::default() }, None);
                    }
                })
            });
            let t = [a, b, c, manuel, coupe, seul, pause, cart].map(|h| h.join().unwrap());
            println!("{t:?}");
            assert!((2.9..3.6).contains(&t[0].unwrap()));
            assert_eq!(t[1], None, "un passage calme n'est pas un silence");
            assert!(t[2].unwrap() < 0.6, "un fichier illisible est sauté tout de suite");
            assert_eq!([t[3], t[4], t[5]], [None; 3]);
            assert!((5.8..6.8).contains(&t[6].unwrap()), "la pause remet le compte à zéro");
            assert!((5.8..7.0).contains(&t[7].unwrap()), "cartouche");
        });
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Le détecteur vaut aussi pour un flux, même si sa fiche tolère une longue attente.
    #[test]
    fn detecteur_de_silence_sur_un_flux() {
        let Some(ffmpeg) = crate::streaming::find_ffmpeg() else { return };
        let base = crate::live::tests::serveur(8.0);
        let (audio, mut out) = Audio::offline(8000);
        let mut db = Database::default();
        db.settings.sequences_enabled = false;
        db.settings.silence_secs = 3;
        db.webcast.ffmpeg = ffmpeg;
        db.ext_streams = vec![crate::streams::ExtStream { id: 1, name: "muet".into(), url: format!("{base}/muet"), patience: 300, ..Default::default() }];
        db.queue = vec![db.ext_streams[0].item(101), item(ItemKind::Delay, "B", 60.0, 0.0, 0.0)];
        let mut e = Engine::new();
        e.set_mode(Mode::Automatic);
        let (t0, mut read) = (Instant::now(), 0);
        while t0.elapsed().as_secs() < 8 && e.current().is_none_or(|d| d.item.title != "B") {
            e.tick(&mut db, &audio, &|_, _| 0.0);
            while read < (t0.elapsed().as_secs_f64() * 16000.0) as usize {
                out.next();
                read += 1;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let t = t0.elapsed().as_secs_f64();
        assert!((2.9..4.5).contains(&t), "passage après {t:.1} s");
        assert!(e.requests.iter().any(|r| matches!(r, Request::Message(m) if m.contains("Silence") || m.contains("illisible"))));
    }

    /// Événement à heure précise : les points de la fiche jingle passent devant ceux calculés.
    #[test]
    fn evenement_prend_les_points_du_jingle() {
        let f = std::env::temp_dir().join(format!("rtone-top-{}.wav", std::process::id()));
        let spec = hound::WavSpec { channels: 1, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(&f, spec).unwrap();
        (0..80_000).for_each(|i| w.write_sample((i % 80 * 100) as i16).unwrap());
        w.finalize().unwrap();
        let path = f.to_string_lossy().to_string();
        let (audio, _) = Audio::offline(8000);
        let mut e = Engine::new();
        e.event_points.insert(path.clone(), (Marks { start: 0.1, end: 9.0, ..Default::default() }, 1.0));
        let mut db = Database::default();
        let dated = crate::tags::Dated { path: path.clone(), ..Default::default() };
        let mut run = |db: &mut Database, action: EventAction| {
            db.queue.clear();
            e.run_event(db, &audio, &Event { id: 1, action, timing: EventTiming::First, lock_first: true, ..Default::default() });
            let it = &db.queue[0];
            assert!(it.event && it.lock_first && it.note == t!("Evénement"));
            (it.marks.start, it.marks.end, it.fade_out)
        };
        assert_eq!(run(&mut db, EventAction::PlayFile(path.clone())), (0.1, 9.0, 1.0));
        db.jingles = vec![Jingle { id: 5, path: path.to_uppercase(), duration: 10.0, marks: Marks { start: 0.5, end: 7.0, ..Default::default() }, fade_out: 2.0, points: crate::automix::Points::Done, ..Default::default() }];
        assert_eq!(run(&mut db, EventAction::PlayFile(path.clone())), (0.5, 7.0, 2.0));
        assert_eq!(run(&mut db, EventAction::DatedFile(dated)), (0.5, 7.0, 2.0));
        let _ = std::fs::remove_file(f);
    }

    #[test]
    fn lock_first_reste_en_tete() {
        let mut db = Database::default();
        let mut top = item(ItemKind::File, "Top Horaire", 5.0, 0.0, 0.0);
        top.lock_first = true;
        db.queue = vec![top, item(ItemKind::Song, "Vieille", 180.0, 0.0, 0.0)];
        assert_eq!(locked_head_len(&db.queue), 1);

        let mut e = Engine::new();
        let pl = SavedPlaylist {
            title: "Emission".into(),
            items: vec![item(ItemKind::Song, "Nouvelle", 180.0, 0.0, 0.0)],
            ..Default::default()
        };
        // Remplacement par une playlist : le top horaire reste en position 0.
        e.load_playlist(&mut db, &pl, true);
        assert_eq!(db.queue[0].title, "Top Horaire");
        assert_eq!(db.queue[1].title, "Nouvelle");
        assert_eq!(db.queue.len(), 2);

        // Insertion d'une playlist au début : insérée après le top horaire.
        let front = SavedPlaylist {
            title: "Intro".into(),
            items: vec![item(ItemKind::Jingle, "Jingle", 4.0, 0.0, 0.0)],
            ..Default::default()
        };
        e.insert_playlist_or_template(&mut db, &front, QueueInsert::Front, false);
        assert_eq!(db.queue[0].title, "Top Horaire");
        assert_eq!(db.queue[1].title, "Jingle");
        assert_eq!(db.queue[2].title, "Nouvelle");

        // Événement en première position (non verrouillé) : passe après le top horaire.
        let (audio, _) = Audio::offline(8000);
        let ev = Event {
            id: 42,
            name: "Flash".into(),
            action: EventAction::PlayFile("flash.mp3".into()),
            timing: EventTiming::First,
            lock_first: false,
            ..Default::default()
        };
        e.run_event(&mut db, &audio, &ev);
        assert_eq!(db.queue[0].title, "Top Horaire");
        assert_eq!(db.queue[1].title, "flash.mp3");
    }
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod audit_tests;
