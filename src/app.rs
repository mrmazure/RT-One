//! État de l'application, sauvegarde, automatisme et boucle principale (le dessin est dans `views`).

use crate::audio::{Analyzer, Audio, Recorder};
use crate::engine::{self, Engine, Mode, Request};
use crate::model::*;
use crate::streaming::{EncoderRun, LoggerRun};
use crate::theme::*;
use crate::windows::*;
use chrono::Timelike;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Au-delà, une chanson de la base peut être un enregistrement d'émission, avec ses titres (secondes).
const LONG_SONG: f64 = 900.0;
/// Durée d'une image à 60 par seconde.
const FRAME: Duration = Duration::from_micros(16_667);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RightTab {
    Histoire,
    Recherche,
}

/// Ce qu'affiche la zone centrale, sous le bandeau d'antenne.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum View {
    Antenne,
    Songs,
    Jingles,
    Streams,
    Playlists,
    Spots,
    News,
    Events,
    ScheduledRec,
    Downloads,
    Config,
}

pub struct App {
    pub db: Database,
    /// Sortie de l'antenne.
    pub audio: Audio,
    /// Sortie de pré-écoute, sur sa propre carte son.
    pub monitor: Audio,
    /// Sortie du cartoucheur, sur sa propre carte son.
    pub cart_out: Audio,
    pub engine: Engine,
    pub analyzer: Analyzer,
    pub loudness: crate::loudness::LoudnessWorker,
    /// Première mesure de sonie pas encore sauvée.
    lufs_due: Option<Instant>,
    pub automix: crate::automix::AutoMix,
    pub tempo: crate::tempo::Tempo,
    pub audience: crate::audience::Audience,
    pub recorder: Recorder,
    pub screenshot: Option<PathBuf>,
    /// Clics simulés avant une capture : position, clic droit.
    /// Vrai : clic droit ; sans valeur : simple survol.
    pub clicks: Vec<(egui::Pos2, Option<bool>)>,
    frame: u32,
    shot_sent: bool,
    pub sel: Option<usize>,
    pub right_tab: RightTab,
    pub w: Wins,
    pub status: String,
    /// Message affiché et depuis quand ; dernier message de sauvegarde.
    told: (String, Instant),
    saved_at: String,
    last_save: Instant,
    pub saver: crate::saver::Saver,
    /// Questions déjà signalées dans la barre des tâches.
    pub missed_seen: usize,
    pub backup: crate::backup::Backup,
    last_on_air_sig: u64,
    last_frame: Instant,
    last_sched: Instant,
    last_seen: Option<Instant>,
    last_call: Instant,
    /// Dernier essai infructueux de remplir la file.
    pub fill_failed: Option<Instant>,
    /// Heure prévue du prochain objet, gardée d'une image à l'autre (voir `steady`).
    next_at: std::cell::Cell<f64>,
    pub encoders: Vec<Option<EncoderRun>>,
    pub logger: Option<LoggerRun>,
    pub net: crate::net_watch::NetWatch,
    pub ai: crate::ai::Ai,
    pub enc_watch: crate::net_watch::EncWatch,
    /// Titres du fichier rediffusé, s'il vient d'un enregistrement de RT One.
    replay: crate::rec_titles::Replay,
    /// Une publicité passe à l'antenne.
    ad_on: bool,
    pub sched_recs: Vec<crate::streaming::ScheduledRecRun>,
    pub downloads: Vec<crate::download::DownloadRun>,
    /// Dernière vérification des téléchargements programmés.
    pub dl_checked: Option<chrono::NaiveDateTime>,
    pub sched_rec_manual: std::collections::BTreeSet<u64>,
    /// Arrêtés avant la fin de leur plage : ils ne repartent pas avant la prochaine.
    sched_rec_held: std::collections::BTreeSet<u64>,
    /// Enregistrements en cours lancés par une action sous un simple nom, sans fiche.
    pub named_recs: Vec<ScheduledRecording>,
    sched_rec_retry: std::collections::BTreeMap<u64, Instant>,
    pub bus: crate::bus::Bus,
    pub ftp: crate::ftp::Ftp,
    /// Dernier objet annoncé au serveur FTP.
    ftp_now: Option<(u64, String)>,
    /// Dernière chanson retenue : son objet, et le titre annoncé par un flux.
    on_air: Option<(u64, String)>,
    /// Ce que les actions ont mis en place hors de la playlist.
    pub act: crate::command_run::State,
    /// Sortie pré-écoute du signal final, sa dernière erreur, et les cartes utilisées.
    pub final_mon: Option<crate::streaming::MonitorRun>,
    pub final_mon_err: String,
    pub final_mon_key: Option<[String; 3]>,
    pub clipboard: Option<PlaylistItem>,
    pub search: String,
    pub folder: String,
    pub mixer: [f32; 6],
    pub mixer_on: [bool; 6],
    pub mixer_mute: [bool; 6],
    pub drag_row: Option<usize>,
    /// La file telle qu'elle était à la fin de l'image précédente.
    pub queue_was: Vec<u64>,
    pub cards: crate::cards::Cards,
    /// Suite d'un choix de fichier en cours.
    pub picked: Option<Box<dyn FnOnce(&mut App, Vec<PathBuf>)>>,
    /// Premier clic sur STOP en automatique : le second doit suivre.
    pub stop_armed: Option<Instant>,
    pub drag_history: Option<PlaylistItem>,
    pub folder_index: Vec<(String, String)>,
    pub folder_index_rx: Option<std::sync::mpsc::Receiver<Vec<(String, String)>>>,
    pub folder_index_started: bool,
    pub folder_index_gen: u64,
    pub relink: crate::relink::Relink,
    pub messages: Vec<String>,
    pub local_ip: String,
    pub load: crate::load::Load,
    pub public_ip: std::sync::Arc<std::sync::Mutex<String>>,
    pub public_ip_asked: bool,
    pub view: View,
    /// Vue à retrouver en fermant la vue actuelle.
    pub back: View,
    /// Bloc « À suivre » déplié au-dessus des onglets.
    pub info_open: bool,
    /// Crêtes retenues par l'indicateur de niveau.
    pub hold: [f32; 2],
    /// Niveau affiché de chaque voie de l'antenne.
    pub vu: [f32; 2],
    pub confirm_close: bool,
    /// Dernier index des dossiers avec lequel la file a été vérifiée.
    missing_checked: u64,
    pub allow_close: bool,
    pub updater: crate::updater::Updater,
    pub update_notice: Option<crate::updater::UpdateInfo>,
    pub backup_manual: bool,
    pub backup_notice: Option<Result<std::path::PathBuf, String>>,
    pub bug_report: crate::bug_report::BugReport,
    /// Nom de l'utilisateur RT Link actuellement connecté au canal Direct (`/api/live`).
    pub live_user: Option<String>,
    pub live_latency: Option<u32>,
    /// Chat studio écrit avec RT Link.
    pub chat_open: bool,
    /// Ouvert tout seul à l'arrivée d'un message : ne prend pas le clavier.
    pub chat_auto: bool,
    pub chat_input: String,
    pub chat_messages: Vec<crate::remote::ChatMessage>,
    pub chat_last_seen: u64,
    pub chat_unread: usize,
    pub midi: crate::midi::Midi,
    pub remote_server: Option<crate::remote::RemoteServer>,
    remote_key: Option<(bool, u16)>,
    remote_last_sync: Option<Instant>,
    remote_cat_sync: Option<Instant>,
    remote_live_sync: Option<Instant>,
    pub cfg_unlocked: bool,
    /// macOS n'a pas ouvert le Trousseau à temps : ce qui a besoin d'un mot de passe attend.
    vault_wait: bool,
    pub made_here: std::collections::HashSet<u64>,
    pub pin_prompt_open: bool,
    pub pin_input: String,
    pub pin_error: String,
    /// Codes faux de suite, et moment du prochain essai permis.
    pub pin_wrong: u32,
    pub pin_wait: Option<Instant>,
    pub pin_pending_page: Option<CfgPage>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext, screenshot: Option<PathBuf>) -> Self {
        install(&cc.egui_ctx);
        crate::pick::wake(&cc.egui_ctx);
        let mut db = load_db();
        crate::i18n::set(&db.settings.lang);
        if let Some(t) = std::env::var("RTONE_THEME").ok().filter(|_| screenshot.is_some()) {
            db.settings.theme = t;
        }
        if let Some(l) = std::env::var("RTONE_LANG").ok().filter(|_| screenshot.is_some()) {
            crate::i18n::set(&l);
            db.settings.lang = l;
        }
        set_theme(&cc.egui_ctx, &db.settings.theme);
        let _ = crate::tags::ELSEWHERE.set(crate::files::folder_here);
        crate::logger::set_enabled(db.settings.log_enabled);
        crate::logger::set_diag(db.settings.log_diag);
        crate::ntp::set_enabled(db.settings.ntp_sync);
        crate::logger::log("APP", "Démarrage de RT One");
        let muted = screenshot.is_some();
        crate::airlog::set_enabled(db.settings.air_log && !muted);
        let audio = Audio::air(muted, &db.settings.output_device);
        let monitor = Audio::monitor(muted, &db.settings.preview_device);
        let cart_out = Audio::carts(muted, &db.settings.cart_device);
        {
            let mut dirs = db.settings.music_folders.clone();
            if !db.settings.voice_folder.is_empty() {
                dirs.push(db.settings.voice_folder.clone());
            }
            crate::audio::set_search_dirs(dirs);
        }
        let mut engine = Engine::new();
        db.settings.playlists_enabled = db.settings.start_playlists;
        db.settings.sequences_enabled = db.settings.start_sequences;
        db.settings.events_enabled = db.settings.start_events;
        let before = crate::alone::last_seen().filter(|_| !muted && !cfg!(test));
        // Après un plantage, l'antenne reprend comme elle tournait.
        let auto = db.settings.start_automatic || (crate::alone::resumed() && before.is_some_and(|(_, auto)| auto));
        let mut started = None;
        // Reprise de la playlist à l'antenne (en relançant le fichier en cours depuis le début).
        if let Some(on_air) = load_on_air() {
            let mut restored = Vec::new();
            if let Some(cur) = on_air.current {
                started = Some(on_air.started).filter(|t| *t > 0);
                restored.push(cur);
            }
            restored.extend(on_air.queue);
            if !restored.is_empty() {
                db.queue = restored;
                engine.resume_list(&db, on_air.playlist, on_air.looping, on_air.coming);
            }
        }
        if db.queue.is_empty() {
            crate::files::wait_ready(std::time::Duration::from_secs(4));
        }
        // La playlist qui devrait passer maintenant reprend au bon titre, avant que rien ne parte.
        if let Some((seen, was_auto)) = before.filter(|_| db.settings.catch_up) {
            crate::files::wait_ready(std::time::Duration::from_secs(4));
            engine.catch_up(&mut db, crate::ntp::now().timestamp(), Some(seen), started.filter(|_| was_auto), auto);
            if let Some(p) = engine.looping().filter(|_| db.queue.is_empty()).cloned() {
                engine.append_nonstop_rotation(&mut db, &p);
            }
        }
        let backup_loop = db.fallback_playlist().filter(|_| db.queue.is_empty());
        if !backup_loop.is_some_and(|p| engine.start_fallback(&mut db, &p)) && db.queue.is_empty() {
            let start = crate::ntp::now().timestamp();
            let mut more = engine::generate(&mut db, &mut engine.rng, start, 12, false);
            more.iter_mut().for_each(|i| i.in_loop = Some(false));
            db.queue.extend(more);
        }
        engine.seen = before.map(|(at, _)| at);
        if auto {
            engine.set_mode(Mode::Automatic);
        }
        if engine.current_playlist.is_empty() {
            engine.current_playlist = t!("Générateur automatique").into();
        }
        let n_enc = db.webcast.encoders.len();
        let mut status = String::from(t!("Prêt"));
        if let Some(e) = audio.error.as_ref().or(monitor.error.as_ref()).or(cart_out.error.as_ref()) {
            status = e.clone();
        }
        let mixer0 = db.settings.master_volume as f32 / 100.0;
        let last_on_air_sig = on_air_hash(None, &db.queue, engine.on_air_list());
        let no_ftp = Default::default();
        // Sans son mot de passe, l'envoi FTP serait refusé : `tick_ftp` donne ses réglages dès qu'il est lu.
        let ftp = crate::ftp::Ftp::new(if crate::secret::late() { &no_ftp } else { &db.ftp }, !muted);
        let mut app = App {
            db,
            audio,
            monitor,
            cart_out,
            engine,
            analyzer: Analyzer::new(),
            loudness: crate::loudness::LoudnessWorker::new(),
            lufs_due: None,
            automix: crate::automix::AutoMix::new(),
            tempo: crate::tempo::Tempo::new(),
            audience: Default::default(),
            recorder: Recorder::default(),
            screenshot,
            clicks: vec![],
            frame: 0,
            shot_sent: false,
            sel: Some(0),
            right_tab: RightTab::Histoire,
            w: Wins::default(),
            status,
            told: (String::new(), Instant::now()),
            saved_at: String::new(),
            last_save: Instant::now(),
            saver: crate::saver::Saver::new(),
            missed_seen: 0,
            backup: crate::backup::Backup::new(),
            last_on_air_sig,
            last_frame: Instant::now(),
            last_sched: Instant::now(),
            last_seen: None,
            last_call: Instant::now(),
            fill_failed: None,
            next_at: std::cell::Cell::new(-1.0),
            encoders: (0..n_enc).map(|_| None).collect(),
            logger: None,
            sched_recs: vec![],
            downloads: vec![],
            dl_checked: None,
            sched_rec_manual: std::collections::BTreeSet::new(),
            sched_rec_held: std::collections::BTreeSet::new(),
            named_recs: vec![],
            sched_rec_retry: std::collections::BTreeMap::new(),
            bus: Default::default(),
            ftp,
            ftp_now: None,
            on_air: None,
            act: Default::default(),
            net: Default::default(),
            ai: crate::ai::Ai::open((!muted && !cfg!(test)).then(crate::ai::Ai::default_path)),
            enc_watch: Default::default(),
            replay: Default::default(),
            ad_on: false,
            final_mon: None,
            final_mon_err: String::new(),
            final_mon_key: None,
            clipboard: None,
            search: String::new(),
            folder: String::new(),
            mixer: [mixer0, 0.8, 0.8, 0.8, 0.8, 0.8],
            mixer_on: [true; 6],
            mixer_mute: [false; 6],
            drag_row: None,
            queue_was: vec![],
            cards: Default::default(),
            picked: None,
            stop_armed: None,
            drag_history: None,
            folder_index: vec![],
            folder_index_rx: None,
            folder_index_started: false,
            folder_index_gen: 0,
            relink: Default::default(),
            messages: vec![],
            local_ip: local_ip(),
            public_ip: std::sync::Arc::new(std::sync::Mutex::new("—".into())),
            public_ip_asked: false,
            load: Default::default(),
            view: View::Antenne,
            back: View::Antenne,
            info_open: true,
            hold: [0.0; 2],
            vu: [0.0; 2],
            confirm_close: false,
            missing_checked: 0,
            allow_close: false,
            updater: crate::updater::Updater::default(),
            bug_report: crate::bug_report::BugReport::default(),
            live_user: None,
            live_latency: None,
            chat_open: false,
            chat_auto: false,
            chat_input: String::new(),
            chat_messages: Vec::new(),
            chat_last_seen: 0,
            chat_unread: 0,
            update_notice: None,
            backup_manual: false,
            backup_notice: None,
            midi: Default::default(),
            remote_server: None,
            remote_key: None,
            remote_last_sync: None,
            remote_cat_sync: None,
            remote_live_sync: None,
            cfg_unlocked: false,
            vault_wait: crate::secret::late(),
            made_here: Default::default(),
            pin_prompt_open: false,
            pin_input: String::new(),
            pin_error: String::new(),
            pin_wrong: 0,
            pin_wait: None,
            pin_pending_page: None,
        };
        if !muted {
            app.start_enabled_streams();
            app.updater.check(false);
            crate::ping::start("rtone", crate::model::data_dir(), app.db.settings.usage_stats);
        }
        if app.vault_wait {
            if crate::secret::unread() > 0 {
                app.announce(t!("Répondez à macOS, qui demande l'accès au Trousseau. L'antenne tourne, mais les encodeurs, le FTP et le contrôle à distance attendent leurs mots de passe").into());
            }
        } else {
            app.say_passwords();
        }
        app
    }

    /// Mots de passe illisibles, ou gardés en clair faute de coffre.
    fn say_passwords(&mut self) {
        let n = crate::secret::unread();
        if n > 0 {
            let t = tf!("{n} mot(s) de passe n'ont pas pu être lus sur ce PC : entrez-les de nouveau dans la Configuration");
            self.messages.push(t.clone());
            self.status = t;
        }
        if self.screenshot.is_none() && crate::secret::in_clear() {
            self.messages.push(t!("Le coffre de mots de passe de ce système ne répond pas : les mots de passe sont gardés en clair dans le dossier de données").into());
        }
    }

    /// Le Trousseau a répondu, oui ou non : ce qui attendait un mot de passe démarre.
    fn vault_tick(&mut self) {
        if !self.vault_wait || crate::secret::waiting() {
            return;
        }
        self.vault_wait = false;
        let held = crate::secret::unread() > 0;
        crate::secret::fill(&mut self.db);
        if held && crate::secret::unread() == 0 {
            self.announce(t!("Mots de passe lus dans le Trousseau").into());
        }
        self.say_passwords();
        for i in self.enc_watch.retry.keys().copied().collect::<Vec<_>>() {
            self.start_encoder_auto(i);
        }
        // Un mot de passe entré pendant l'attente a pu être écrit en clair.
        self.save();
    }

    pub fn sync_remote(&mut self) {
        // Sans leurs mots de passe, tous les comptes seraient refusés.
        if self.vault_wait && crate::secret::unread() > 0 {
            return;
        }
        let mut cfg = self.db.settings.remote.clone();
        crate::cert::set(cfg.enabled && cfg.trusted_cert && self.screenshot.is_none() && !cfg!(test));
        let want_key = (cfg.enabled, cfg.port);
        if self.remote_key != Some(want_key) {
            self.remote_server = None;
            self.remote_key = Some(want_key);
            if cfg.enabled {
                // Demandée à un service extérieur : seulement si elle sert, pour joindre ce PC de loin.
                if self.screenshot.is_none() && !std::mem::replace(&mut self.public_ip_asked, true) {
                    self.public_ip = fetch_public_ip();
                }
                self.remote_server = Some(crate::remote::start_server(&cfg));
                self.remote_last_sync = None;
                self.remote_cat_sync = None;
            }
        }
        let Some(state) = self.remote_server.as_ref().map(|s| s.state.clone()) else { return };
        // La base n'est copiée que si un compagnon la demande : sur une grosse base, une copie toutes
        // les dix secondes ralentirait l'antenne pour rien.
        let asks = state.lock().map(|mut s| std::mem::take(&mut s.pending_lib)).unwrap_or_default();
        if !asks.is_empty() {
            self.library_asks(asks);
        }
        let asks = state.lock().map(|mut s| std::mem::take(&mut s.pending_rotation)).unwrap_or_default();
        self.rotation_asks(asks);
        let asks = state.lock().map(|mut s| std::mem::take(&mut s.pending_ai)).unwrap_or_default();
        self.ai_asks(asks);
        let asks = state.lock().map(|mut s| std::mem::take(&mut s.pending_news)).unwrap_or_default();
        self.news_asks(&state, asks);
        for id in state.lock().map(|mut s| std::mem::take(&mut s.pending_sets)).unwrap_or_default() {
            self.run_set(id);
        }
        let (asked, in_use, live_on, live_user, want_feed, do_next, queue_ops, chat_snapshot) = state
            .lock()
            .map(|mut s| {
                let chat_snap = if s.chat_next_id != self.chat_last_seen || (self.chat_messages.is_empty() && !s.chat.is_empty()) {
                    Some((s.chat.clone(), s.chat_next_id))
                } else {
                    None
                };
                (
                    std::mem::take(&mut s.want_sync),
                    s.in_use(),
                    s.live_talk,
                    s.live_user.clone(),
                    std::mem::take(&mut s.want_live_feed),
                    std::mem::take(&mut s.pending_next),
                    std::mem::take(&mut s.pending_queue_ops),
                    chat_snap,
                )
            })
            .unwrap_or_default();
        self.engine.live_talk = live_on;
        self.live_user = live_user;
        if let Some((msgs, last_id)) = chat_snapshot {
            if self.chat_open {
                self.chat_unread = 0;
            } else {
                let new_remote = msgs
                    .iter()
                    .filter(|m| m.id > self.chat_last_seen && m.from != "RT One")
                    .count();
                if new_remote > 0 {
                    (self.chat_open, self.chat_auto) = (true, true);
                }
            }
            self.chat_last_seen = last_id;
            self.chat_messages = msgs;
        }
        if do_next {
            self.engine.next(&mut self.db, &self.audio);
        }
        for (op, done) in queue_ops {
            // `remove_queue_at` et `send_top` déplacent le choix : ici il reste où il est, `follow_queue` le remet en place.
            let sel = self.sel;
            let why = self.remote_queue_op(op);
            self.sel = sel;
            let _ = done.send(why);
        }
        let new_live_feed = if want_feed {
            self.bus.subscribe_mix_minus().ok()
        } else {
            None
        };
        let live_active = live_on || state.lock().is_ok_and(|s| s.live_user.is_some());
        self.live_latency = state.lock().ok().and_then(|s| s.live_latency);
        self.air_tick(&state, live_active);
        // En direct, l'état part dix fois par seconde ; les copies de playlists gardent leur rythme.
        // L'application web qui regarde l'antenne se contente de deux fois par seconde.
        let watched = state.lock().is_ok_and(|s| s.air_watched());
        let every = Duration::from_millis(if live_active { 100 } else { 500 });
        let sync_live = (live_active || watched) && self.remote_live_sync.is_none_or(|t| t.elapsed() >= every);
        if sync_live {
            self.remote_live_sync = Some(Instant::now());
        }
        let sync_status = self.remote_last_sync.is_none_or(|t| t.elapsed() >= Duration::from_secs(1));
        let sync_cat = asked || self.remote_cat_sync.is_none();
        if !sync_status && !sync_live && !sync_cat && new_live_feed.is_none() {
            return;
        }
        // Un encodeur qui ne joint pas son serveur s'annonce aussi dans RT Link.
        let off = self.encoders_failed().into_iter().map(|(n, why)| tf!("Encodeur {n} — {why}"));
        let alerts = self.silent_sources().iter().map(|(s, name)| tf!("Aucun signal sur : {} ({:.0} s)", name, s.no_signal_secs())).chain(off).chain(self.net_alert()).chain(self.card_alert()).collect();
        let (cur_title, cur_pos, cur_len) = match self.engine.current() {
            // Temps d'antenne : une chanson accélérée ou ralentie n'avance pas à la vitesse de son fichier.
            Some(d) => (self.replay_title().map_or_else(|| d.item.title.clone(), String::from), (d.pos() - d.item.marks.start) / d.item.speed, d.length() / d.item.speed),
            None => (String::new(), 0.0, 0.0),
        };
        let status = crate::remote::RemoteStatus {
            station: self.db.settings.station.clone(),
            mode: if self.engine.mode == Mode::Automatic { t!("Automatique").into() } else { t!("Manuel").into() },
            paused: self.engine.paused,
            current_title: cur_title,
            current_pos: cur_pos,
            current_len: cur_len,
            queue_len: self.db.queue.len(),
            encoders_active: self.encoders_connected(),
            encoders_total: self.db.webcast.encoders.len(),
            encoders_bad: !self.encoders_failed().is_empty() || self.encoders.iter().flatten().any(|e| e.signal.is_silent()),
            logger_active: self.logger.is_some(),
            alerts,
            updated_at: crate::ntp::now().format("%H:%M:%S").to_string(),
            block: self.engine.block,
            notices: self.act.notices(true),
            stretch: self.engine.stretch_info(),
            base_no: crate::model::BASE_NO.load(std::sync::atomic::Ordering::Relaxed),
            locked: None,
        };
        let (songs, jingles) = state.lock().map(|mut st| (std::mem::take(&mut st.pending_songs), std::mem::take(&mut st.pending_jingles))).unwrap_or_default();
        self.keep_remote_sheets(songs, jingles);
        let (mut pending, deleted, song_marks, jingle_marks) = state
            .lock()
            .map(|mut st| {
                (
                    std::mem::take(&mut st.pending_playlists),
                    std::mem::take(&mut st.pending_deletes),
                    std::mem::take(&mut st.pending_song_marks),
                    std::mem::take(&mut st.pending_jingle_marks),
                )
            })
            .unwrap_or_default();
        for p in pending.iter_mut() {
            crate::command_run::drop_foreign_launches(&self.db, p.items.iter_mut().chain(&mut p.template_items));
        }
        self.merge_remote(pending, deleted);
        if !song_marks.is_empty() || !jingle_marks.is_empty() {
            for (id, marks, fade_out) in song_marks {
                let path = self.db.song(id).map(|s| s.path.clone()).unwrap_or_default();
                self.share_file(&PlaylistItem { kind: ItemKind::File, path, marks: marks.clone(), fade_out, ..Default::default() });
                if let Some(s) = self.db.songs.iter_mut().find(|s| s.id == id) {
                    s.marks = marks.clone();
                    s.fade_out = fade_out;
                    // Réglés à la main : le calcul automatique n'y touche plus.
                    s.points = crate::automix::Points::Done;
                }
                if let Some(ps) = self.w.props.as_mut().filter(|ps| !ps.is_jingle && ps.song.id == id) {
                    ps.song.marks = marks;
                    ps.song.fade_out = fade_out;
                }
            }
            for (id, marks, fade_out) in jingle_marks {
                let path = self.db.jingles.iter().find(|j| j.id == id).map(|j| j.path.clone()).unwrap_or_default();
                self.share_file(&PlaylistItem { kind: ItemKind::Jingle, path, marks: marks.clone(), fade_out, ..Default::default() });
                if let Some(j) = self.db.jingles.iter_mut().find(|j| j.id == id) {
                    j.marks = marks.clone();
                    j.fade_out = fade_out;
                }
                if let Some(ps) = self.w.props.as_mut().filter(|ps| ps.is_jingle && ps.song.id == id) {
                    ps.song.marks = marks;
                    ps.song.fade_out = fade_out;
                }
            }
            self.save();
        }
        // Une playlist en cours de modification ici ne se modifie pas en même temps à distance.
        let ple = &self.w.ple;
        // Même quand on regarde une autre vue : le travail non sauvé est toujours là.
        let host_lock = sync_status.then(|| ple.editing_id.filter(|_| in_use && ple.unsaved()));
        let playlists = ((in_use && sync_status) || sync_cat).then(|| self.db.playlists.clone());
        let base = sync_cat.then(|| (Arc::new(crate::remote::build_catalog(&self.db)), Arc::new(crate::remote::light_base(&self.db))));
        let live_snapshot = sync_live.then(|| {
            let to_live = |it: &PlaylistItem| {
                let (artist, title) = names(&it.title);
                crate::remote::LiveItem {
                    uid: it.uid,
                    kind: format!("{:?}", it.kind),
                    title,
                    artist,
                    intro: if it.marks.intro > it.marks.start { (it.marks.intro - it.marks.start) / it.speed } else { 0.0 },
                    outro: if it.marks.outro > 0.0 && it.marks.outro < it.marks.end { (it.marks.end - it.marks.outro) / it.speed } else { 0.0 },
                    duration: it.length() / it.speed,
                    song_id: it.song_id,
                    time_label: String::new(),
                }
            };
            let (cur, cur_pos, cur_len, intro_left, outro_left) = match self.engine.current() {
                Some(d) => {
                    let pos = (d.pos() - d.item.marks.start).max(0.0);
                    let len = d.length();
                    let intro_l = (d.item.marks.intro - d.pos()).max(0.0);
                    let outro_l = if d.item.marks.outro > d.item.marks.start { (d.item.marks.outro - d.pos()).max(0.0) } else { (len - pos).max(0.0) };
                    let v = d.item.speed;
                    (Some(to_live(&d.item)), pos / v, len / v, intro_l / v, outro_l / v)
                }
                None => (None, 0.0, 0.0, 0.0, 0.0),
            };
            let times = self.queue_times().0;
            let queue = self
                .db
                .queue
                .iter()
                .zip(times.iter().map(Some).chain(std::iter::repeat(None)))
                .take(if watched { 40 } else { 10 })
                .map(|(it, at)| crate::remote::LiveItem { time_label: at.map(|t| fmt_hms(t.rem_euclid(86_400))).unwrap_or_default(), ..to_live(it) })
                .collect();
            let history = self
                .db
                .history
                .iter()
                .rev()
                .take(15)
                .map(crate::air_link::past)
                .collect();
            let server_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
            let now = crate::ntp::now().naive_local();
            let when = |day, time: String| crate::upnext::when(day, now.date(), &time);
            let next_playlist = crate::upnext::playlist(&self.db, now)
                .map(|(d, p)| format!("{}  {}", when(d, engine::fmt_hm(p.start_minute)), p.title))
                .unwrap_or_else(|| "—".into());
            let next_ad = if self.db.settings.sequences_enabled {
                crate::upnext::ad(&self.db, now)
                    .map(|(d, s)| format!("{}  {}", when(d, fmt_hms(s.time as i64)), s.title))
                    .unwrap_or_else(|| "—".into())
            } else {
                t!("Publicité désactivée").into()
            };
            let next_event = next_event(&self.db.events, now)
                .map(|(e, at)| format!("{}  {} - {}", when(now.date() + chrono::Duration::days(at / 86400), fmt_hms(at % 86400)), e.full_name(), e.action.label()))
                .unwrap_or_else(|| "—".into());
            crate::remote::LiveSnapshot {
                station: self.db.settings.station.clone(),
                mode: if self.engine.mode == Mode::Automatic { t!("Automatique").into() } else { t!("Manuel").into() },
                paused: self.engine.paused,
                live_talk: self.engine.live_talk,
                current: cur,
                current_pos: cur_pos,
                current_len: cur_len,
                current_intro_left: intro_left,
                current_outro_left: outro_left,
                queue,
                history,
                server_ms,
                current_playlist: self.engine.current_playlist.clone(),
                next_playlist,
                next_ad,
                next_event,
                automatic: self.engine.mode == Mode::Automatic,
                block: self.engine.block,
                skip_intro: self.engine.skip_intro,
                loop_intro: self.engine.loop_intro,
                ignore_mix_end: self.engine.ignore_mix_end,
                refrain: self.engine.refrain,
                repeat: self.engine.repeat,
                next_at: times.first().copied().unwrap_or(0),
                level: self.engine.level,
                current_start: self.engine.current().map_or(0.0, |d| d.item.marks.start),
                stretch: self.engine.stretch_info(),
            }
        });
        let mut given = false;
        if let Ok(mut st) = state.lock() {
            let new = std::mem::take(&mut st.pending_grants);
            if crate::remote::grant(&mut self.db.settings.remote.users, &new) {
                cfg.users = self.db.settings.remote.users.clone();
                given = true;
            }
            st.token = cfg.token;
            st.sealed_only = cfg.sealed_only;
            st.users = cfg.users;
            st.voice_folder = self.db.settings.voice_folder.clone();
            st.upload_voice_folder = cfg.voice_upload_dir.clone();
            st.upload_music_folder = cfg.music_upload_dir.clone();
            st.upload_ads_folder = cfg.ads_upload_dir.clone();
            st.upload_other_folder = cfg.other_upload_dir.clone();
            st.status = status;
            if let Some(l) = host_lock {
                st.host_lock = l;
            }
            st.status.locked = Some(st.all_locks());
            st.live_mic = self.bus.live_mic.clone();
            if let Some(f) = new_live_feed {
                st.live_feed = Some(f);
            }
            if let Some(snap) = live_snapshot {
                st.live_snapshot = snap;
            }
            // Une playlist reçue à l'instant n'est pas encore dans la base : la copie attend le prochain tour.
            if let Some(p) = playlists.filter(|_| st.pending_playlists.is_empty() && st.pending_deletes.is_empty()) {
                st.playlists = p;
            }
            // Une fiche reçue à l'instant n'est pas non plus dans cette copie : la suivante l'aura.
            if let Some((catalog, base)) = base.filter(|_| st.pending_songs.is_empty() && st.pending_jingles.is_empty()) {
                st.catalog = catalog;
                st.base = base;
                st.sync_count += 1;
            }
        }
        if given {
            self.save();
        }
        if sync_status {
            self.remote_last_sync = Some(Instant::now());
        }
        if sync_cat {
            self.remote_cat_sync = Some(Instant::now());
        }
    }

    /// Applique ce qu'un compagnon demande sur la base de chansons, comme les menus de la vue Chansons.
    fn library_asks(&mut self, asks: Vec<crate::remote::LibAsk>) {
        use crate::remote::LibOp;
        let mut changed = false;
        for a in asks {
            // Celui qui demandait n'attend plus : rien ne se fait sans qu'il le sache.
            if a.taken.swap(true, std::sync::atomic::Ordering::AcqRel) {
                continue;
            }
            let look = matches!(a.op, LibOp::Look(_) | LibOp::Cue(_));
            changed |= !look;
            let mut ids = vec![];
            match a.op {
                LibOp::Look(l) => ids = l,
                LibOp::Cue(l) => {
                    let want: std::collections::HashSet<u64> = l.iter().copied().collect();
                    self.start_cuert(self.db.songs.iter().filter(|s| want.contains(&s.id)).map(|s| crate::cuert::CueQuery::from_song(s, false)).collect());
                    ids = l;
                }
                LibOp::Add { song, replace } => {
                    let old = replace.and_then(|id| self.db.song(id).cloned());
                    if replace.is_some() && old.is_none() {
                        // Supprimée ici entre-temps : elle ne revient pas sous un autre numéro.
                        let _ = a.done.send(vec![]);
                        continue;
                    }
                    let id = old.as_ref().map_or_else(|| self.db.new_id(), |o| o.id);
                    match old {
                        Some(old) => self.replace_song_file(&old, &song),
                        None => self.db.songs.push(Song { id, ..*song }),
                    }
                    ids.push(id);
                }
                LibOp::Edit { ids: l, set } => {
                    let days = self.db.settings.hit_rotation_days;
                    let l: std::collections::HashSet<u64> = l.into_iter().collect();
                    let mut done = vec![];
                    for s in self.db.songs.iter_mut().filter(|s| l.contains(&s.id)) {
                        if let Some(n) = crate::remote::with_fields(s, &set, days) {
                            done.push((std::mem::replace(s, n), s.clone()));
                            ids.push(s.id);
                        }
                    }
                    self.follow_songs(done);
                }
                LibOp::Delete(l) => {
                    let l: std::collections::HashSet<u64> = l.into_iter().collect();
                    self.db.songs.retain(|s| !l.contains(&s.id));
                    self.w.lib.selected.retain(|id| !l.contains(id));
                }
            }
            let want: std::collections::HashSet<u64> = ids.into_iter().collect();
            let songs: Vec<Song> = self.db.songs.iter().filter(|s| want.contains(&s.id)).cloned().collect();
            // Une fiche ouverte ici ne doit pas remettre l'ancienne version en se sauvant.
            if let Some(ps) = self.w.props.as_mut().filter(|ps| !look && !ps.is_jingle) {
                if let Some(s) = songs.iter().find(|s| s.id == ps.song.id) {
                    ps.song = s.clone();
                }
            }
            let _ = a.done.send(songs);
        }
        if changed {
            self.save();
        }
    }

    /// Change la file pour l'application web, avec les protections d'ici. Rend pourquoi rien n'a changé.
    fn remote_queue_op(&mut self, op: crate::remote::QueueOp) -> Option<String> {
        use crate::remote::QueueOp;
        if self.engine.block {
            return Some("La playlist est verrouillée (« Bloc ») : rien n'a été changé".into());
        }
        let at = |q: &[PlaylistItem], uid: u64| q.iter().position(|it| it.uid == uid);
        let gone = || Some("Cette ligne n'est plus dans la file".to_string());
        match op {
            QueueOp::MoveTop(uid) => {
                let Some(pos) = at(&self.db.queue, uid) else { return gone() };
                self.send_top(pos);
            }
            QueueOp::Remove(uid) => {
                let Some(pos) = at(&self.db.queue, uid) else { return gone() };
                self.remove_queue_at(pos);
                if at(&self.db.queue, uid).is_some() {
                    return Some("Suppression des publicités bloquée par la configuration de RT One".into());
                }
            }
            QueueOp::Insert(at, mut items) => {
                crate::command_run::drop_foreign_launches(&self.db, &mut items);
                items.iter_mut().for_each(|it| it.uid = self.db.new_id());
                let at = self.engine.free_place(&self.db.queue, at);
                self.db.queue.splice(at..at, items);
            }
        }
        None
    }

    /// Enregistre les fiches complètes modifiées à distance, comme « Sauver » dans leurs propriétés.
    fn keep_remote_sheets(&mut self, songs: Vec<Song>, jingles: Vec<Jingle>) {
        if songs.is_empty() && jingles.is_empty() {
            return;
        }
        for s in songs {
            let Some(old) = self.db.song(s.id) else { continue };
            // Les passages ont pu être comptés depuis l'envoi.
            let s = Song { plays: old.plays, last_play: old.last_play, added: old.added, ..s };
            let (before, renamed) = (old.path.clone(), old.path != s.path);
            if renamed {
                for it in self.db.playlists.iter_mut().flat_map(|p| p.items.iter_mut().chain(&mut p.template_items)) {
                    if it.song_id == Some(s.id) && it.path == before {
                        it.path = s.path.clone();
                    }
                }
            }
            if let Some(ps) = self.w.props.as_mut().filter(|ps| !ps.is_jingle && ps.song.id == s.id) {
                ps.song = s.clone();
            }
            self.keep_song(s);
        }
        for j in jingles.into_iter().filter(|j| self.db.jingles.iter().any(|x| x.id == j.id)).collect::<Vec<_>>() {
            if let Some(ps) = self.w.props.as_mut().filter(|ps| ps.is_jingle && ps.song.id == j.id) {
                ps.song = crate::windows::PropsState::new_jingle(&j).song;
            }
            self.keep_jingle(j, None);
        }
        self.save();
    }

    /// Range dans la base les playlists envoyées ou supprimées par RT One Remote.
    fn merge_remote(&mut self, pending: Vec<SavedPlaylist>, deleted: Vec<u64>) {
        if pending.is_empty() && deleted.is_empty() {
            return;
        }
        for mut pl in pending {
            crate::remote::renumber(&mut self.db, &mut pl);
            // Points réglés dans RT Link : ils reviendront ici au prochain ajout du fichier.
            let cur = self.db.playlists.iter().position(|p| p.id == pl.id);
            let old = cur.map(|i| self.db.playlists[i].items.clone()).unwrap_or_default();
            self.db.learn_points(&old, &pl.items);
            // Sauvée ici pendant l'envoi : les deux versions restent.
            if cur.is_some_and(|i| self.db.playlists[i].rev >= pl.rev) {
                pl.id = self.db.new_id();
                pl.rev = 1;
                pl.title = tf!("{} (RT One Remote)", pl.title);
                self.db.playlists.push(pl);
                continue;
            }
            // Le jour d'arrivée dans la corbeille est celui connu ici, ou aujourd'hui.
            pl.binned_at = match (pl.kind, cur.map(|i| &self.db.playlists[i])) {
                (PlaylistKind::Trashed, Some(p)) if p.kind == PlaylistKind::Trashed && !p.binned_at.is_empty() => p.binned_at.clone(),
                (PlaylistKind::Trashed, _) => crate::ntp::now().date_naive().to_string(),
                _ => String::new(),
            };
            if pl.kind == PlaylistKind::Trashed || cur.is_some_and(|i| self.db.playlists[i].kind == PlaylistKind::Trashed) {
                pl.note_binned(crate::ntp::now().date_naive());
            }
            // L'éditeur montre la nouvelle version, sauf s'il contient des changements pas encore sauvés.
            let ple = &mut self.w.ple;
            if ple.editing_id == Some(pl.id) {
                if serde_json::to_string(&ple.edit).unwrap_or_default() == ple.saved_snapshot {
                    ple.edit = pl.clone();
                    ple.saved_snapshot = serde_json::to_string(&pl).unwrap_or_default();
                    ple.sel = None;
                    ple.sel_set.clear();
                } else {
                    // « Sauver » en fera une autre playlist au lieu d'effacer celle-ci.
                    ple.editing_id = None;
                }
            }
            self.status = tf!("Playlist « {} » reçue de RT One Remote", pl.title);
            match cur {
                Some(i) => self.db.playlists[i] = pl,
                None => self.db.playlists.push(pl),
            }
        }
        for id in deleted {
            self.db.playlists.retain(|p| p.id != id);
            if self.w.ple.editing_id == Some(id) {
                self.w.ple.editing_id = None;
            }
        }
        self.db.playlists.sort_by_key(|p| p.start_minute);
        self.save();
    }

    /// Vrai si le verrouillage global est désactivé, déverrouillé pour cette session, ou autorise l'action.
    pub fn lock_allows(&self, f: impl Fn(&LockCfg) -> bool) -> bool {
        !self.db.settings.lock.enabled || self.cfg_unlocked || f(&self.db.settings.lock)
    }

    /// Affiche une vue ; quitter la configuration la sauvegarde.
    pub fn show(&mut self, v: View) {
        if v == self.view {
            return;
        }
        if v == View::Config && self.db.settings.lock.enabled && !self.db.settings.lock.pin.trim().is_empty() && !self.cfg_unlocked {
            self.pin_prompt_open = true;
            self.pin_input.clear();
            self.pin_error.clear();
            return;
        }
        if self.view == View::Config {
            self.save();
            // « Annuler » repartira de la prochaine ouverture.
            self.w.cfg_undo = Default::default();
            if self.db.settings.lock.enabled {
                self.cfg_unlocked = false;
            }
        }
        self.w.stream_live = None;
        self.w.news.leave();
        if matches!(self.view, View::Songs | View::Jingles | View::Streams) {
            self.w.library_insert_at = None;
            self.w.library_over = false;
            self.w.library_bed = false;
            self.w.library_replace = false;
            self.w.insert_to_editor = false;
            self.w.insert_ad_slot = None;
        }
        self.back = if v == View::Antenne { View::Antenne } else { self.view };
        self.view = v;
    }

    /// Ferme la vue actuelle et revient à la précédente.
    pub fn close_view(&mut self) {
        let b = self.back;
        self.show(b);
        self.back = View::Antenne;
    }

    pub fn open_config(&mut self, page: CfgPage) {
        if self.db.settings.lock.enabled && !self.db.settings.lock.pin.trim().is_empty() && !self.cfg_unlocked {
            self.pin_pending_page = Some(page);
            self.pin_prompt_open = true;
            self.pin_input.clear();
            self.pin_error.clear();
            return;
        }
        self.w.cfg_page = page;
        self.show(View::Config);
    }

    pub fn start_enabled_streams(&mut self) {
        self.bus.sync(&self.db.webcast.capture_device, &self.audio, &self.cart_out, crate::bus::carts_inside(&self.db.settings), &self.db.webcast.dsp);
        let needs = self.db.webcast.encoders.iter().any(|e| e.enabled) || self.db.webcast.logger.enabled;
        if needs && crate::ffmpeg::given_ffmpeg(&self.db.webcast.ffmpeg).is_none() {
            // Trouvé une fois, son chemin est gardé : cette recherche ne se refait pas à chaque lancement.
            if !crate::streaming::ffmpeg_ok("") {
                crate::ffmpeg::wait_search(Duration::from_secs(4));
            }
            if let Some(p) = crate::streaming::find_ffmpeg() {
                self.db.webcast.ffmpeg = p;
            }
        }
        for i in 0..self.db.webcast.encoders.len() {
            if self.db.webcast.encoders[i].enabled && self.encoders.get(i).map(|e| e.is_none()).unwrap_or(true) {
                self.start_encoder_auto(i);
            }
        }
        if self.db.webcast.logger.enabled && self.logger.is_none() {
            self.start_logger();
        }
    }

    /// Encodeurs dont le serveur reçoit vraiment le son.
    pub fn encoders_connected(&self) -> usize {
        self.encoders.iter().flatten().filter(|e| e.link.state() == crate::source::State::Connected).count()
    }

    /// Encodeurs qui devraient tourner et n'arrivent pas à joindre leur serveur, ou à démarrer : numéro et raison.
    pub fn encoders_failed(&self) -> Vec<(usize, String)> {
        let bad = |e: &EncoderRun| e.link.state() == crate::source::State::Failed;
        let waiting = self.enc_watch.retry.keys().filter_map(|i| Some((i + 1, self.encoder_waiting(*i)?)));
        self.encoders.iter().enumerate().filter_map(|(i, e)| e.as_ref().filter(|e| bad(e)).map(|e| (i + 1, e.link.text.lock().unwrap_or_else(|p| p.into_inner()).clone()))).chain(waiting).collect()
    }

    pub fn start_encoder(&mut self, i: usize) {
        if let Err(e) = self.try_encoder(i) {
            self.status = tf!("Encodeur {} : {}", i + 1, e);
        }
    }

    pub fn try_encoder(&mut self, i: usize) -> Result<(), String> {
        while self.encoders.len() < self.db.webcast.encoders.len() {
            self.encoders.push(None);
        }
        let cfg = self.db.webcast.encoders[i].clone();
        if self.vault_wait && cfg.password.is_empty() && cfg.kind != crate::streaming::ServerKind::Internal {
            return Err(t!("son mot de passe est dans le Trousseau, que macOS n'a pas encore ouvert").into());
        }
        self.encoders[i] = Some(crate::streaming::start_encoder(&cfg, &self.db.webcast, i, &self.bus)?);
        self.enc_watch.retry.remove(&i);
        Ok(())
    }

    pub fn start_logger(&mut self) {
        match crate::streaming::start_logger(&self.db.webcast.logger, &self.db.webcast.ffmpeg, &self.bus, &self.ftp) {
            Ok(r) => self.logger = Some(r),
            Err(e) => {
                self.cards.logger = Some(Instant::now());
                self.status = tf!("Pige : {}", e);
            }
        }
    }

    pub fn start_scheduled_rec_now(&mut self, id: u64, manual: bool) {
        self.start_rec(id, manual, false);
    }

    /// `again` : la suite d'un enregistrement qui tournait encore à l'instant.
    fn start_rec(&mut self, id: u64, manual: bool, again: bool) {
        if self.sched_recs.iter().any(|r| r.id == id) {
            return;
        }
        let Some(mut rec) = self.rec_sheet(id).cloned() else { return };
        let slot = rec.slot_at(crate::ntp::now());
        if again || (!slot.is_empty() && slot == rec.last_slot) {
            // Relancé dans la même plage (coupure, carte changée) : ce qui est déjà enregistré reste.
            rec.conflict = match rec.conflict {
                RecConflict::Overwrite => RecConflict::NumberSuffix,
                c => c,
            };
        }
        // Un écran publicitaire est déjà à l'antenne : il commence en pause.
        let ads = rec.pause_ads && self.ad_playing();
        match crate::streaming::start_scheduled_rec(&rec, &self.db.webcast.logger, &self.db.webcast.ffmpeg, &self.bus, &self.ftp) {
            Ok(mut run) => {
                if ads {
                    run.ad_break(true);
                }
                self.sched_recs.push(run);
                if manual {
                    self.sched_rec_manual.insert(id);
                }
                self.sched_rec_retry.remove(&id);
                self.sched_rec_held.remove(&id);
                if let Some(r) = self.db.scheduled_recordings.iter_mut().find(|r| r.id == id) {
                    r.last_recorded = crate::ntp::now().format("%Y-%m-%d").to_string();
                    r.last_slot = slot;
                }
                // Une coupure de courant ne doit pas faire oublier que la plage est commencée.
                self.save();
                self.status = tf!("Enregistrement démarré : {}", rec.name);
            }
            Err(e) => {
                self.sched_rec_retry.insert(id, Instant::now());
                self.status = tf!("Enregistrement « {} » : {}", rec.name, e);
            }
        }
    }

    pub fn stop_scheduled_rec(&mut self, id: u64) {
        self.sched_rec_manual.remove(&id);
        let before = self.sched_recs.len();
        self.sched_recs.retain(|r| r.id != id);
        if self.sched_recs.len() < before {
            if let Some(rec) = self.rec_sheet(id).cloned() {
                self.status = tf!("Enregistrement arrêté : {}", rec.name);
                if rec.is_active_at(crate::ntp::now()) {
                    self.sched_rec_held.insert(id);
                }
            }
        }
        self.named_recs.retain(|r| r.id != id);
    }

    /// Réglages d'un enregistrement : sa fiche, ou ceux de l'enregistrement lancé sous un simple nom.
    pub fn rec_sheet(&self, id: u64) -> Option<&ScheduledRecording> {
        self.db.scheduled_recordings.iter().chain(&self.named_recs).find(|r| r.id == id)
    }

    /// Note au journal chaque silence qui commence, quelle que soit la vue ouverte.
    pub(crate) fn tick_silent(&self) {
        for (signal, name) in self.silent_sources() {
            if signal.take_alert_edge() {
                crate::logger::log("ALERT", &tf!("Aucun signal audio détecté (> {:.0} s) : {}", crate::streaming::NO_SIGNAL_ALERT_SECS, name));
            }
        }
    }

    /// Ce qui ne reçoit plus de son, nommé en clair : streaming, pige ou enregistrement.
    pub fn silent_sources(&self) -> Vec<(&crate::streaming::SignalWatch, String)> {
        let enc = self.encoders.iter().enumerate().filter_map(|(i, e)| Some((&*e.as_ref()?.signal, tf!("Streaming, encodeur {}", i + 1))));
        let log = self.logger.iter().map(|l| (&*l.signal, t!("Pige").to_string()));
        let recs = self.sched_recs.iter().map(|r| {
            let named = self.named_recs.iter().any(|n| n.id == r.id);
            (&*r.signal, rec_label(self.rec_sheet(r.id).map_or("", |s| s.name.trim()), named))
        });
        enc.chain(log).chain(recs).filter(|(s, _)| s.is_silent()).collect()
    }

    /// Enregistrements en cours visés par une action : sa fiche, ou tous ceux qui portent ce nom.
    fn running_recs(&self, r: &RecRef) -> Vec<u64> {
        let name = r.name.trim().to_lowercase();
        let hit = |id: u64| match r.id {
            Some(want) => id == want,
            None => self.rec_sheet(id).is_some_and(|s| s.name.trim().to_lowercase() == name),
        };
        self.sched_recs.iter().map(|x| x.id).filter(|id| hit(*id)).collect()
    }

    fn action_start_rec(&mut self, r: &RecRef) {
        if self.screenshot.is_some() {
            return;
        }
        if !self.running_recs(r).is_empty() {
            self.status = tf!("Enregistreur « {} » déjà en cours", r.name);
            return;
        }
        let id = match r.id {
            Some(id) if self.rec_sheet(id).is_none() => {
                self.status = tf!("Enregistreur « {} » introuvable : sa fiche a été supprimée", r.name);
                crate::logger::log("ERROR", &self.status);
                return;
            }
            Some(id) => id,
            None => {
                let id = self.db.new_id();
                self.named_recs.push(ScheduledRecording { id, name: r.name.trim().into(), start_time: 0, end_time: 0, folder: r.folder.trim().into(), format: r.format, ftp: r.ftp, ..Default::default() });
                id
            }
        };
        self.start_scheduled_rec_now(id, true);
        if !self.sched_recs.iter().any(|x| x.id == id) {
            // `status` dit pourquoi.
            crate::logger::log("ERROR", &self.status);
            self.named_recs.retain(|x| x.id != id);
        }
    }

    fn action_stop_rec(&mut self, r: &RecRef) {
        let ids = self.running_recs(r);
        if ids.is_empty() {
            self.status = tf!("Aucun enregistrement « {} » en cours", r.name);
        }
        for id in ids {
            self.stop_scheduled_rec(id);
        }
    }

    pub fn pause_scheduled_rec(&mut self, id: u64, on: bool) {
        let name = self.rec_sheet(id).map(|r| r.name.clone()).unwrap_or_default();
        if let Some(r) = self.sched_recs.iter_mut().find(|r| r.id == id) {
            r.pause(on);
            self.status = if on { tf!("Enregistrement en pause : {}", name) } else { tf!("Enregistrement repris : {}", name) };
            crate::logger::log("INFO", &self.status);
        }
    }

    fn action_pause_rec(&mut self, r: &RecRef, on: bool) {
        let ids = self.running_recs(r);
        if ids.is_empty() {
            self.status = tf!("Aucun enregistrement « {} » en cours", r.name);
        }
        for id in ids {
            self.pause_scheduled_rec(id, on);
        }
    }

    fn ad_playing(&self) -> bool {
        self.engine.current().is_some_and(|d| d.item.kind == ItemKind::Spot || d.item.sequence_id.is_some())
    }

    /// Met en pause pendant les publicités les enregistrements qui le demandent.
    fn tick_ad_pause(&mut self) {
        let on = self.ad_playing();
        let changed = on != self.ad_on;
        self.ad_on = on;
        let wanted: Vec<bool> = self.sched_recs.iter().map(|r| on && self.rec_sheet(r.id).is_some_and(|s| s.pause_ads)).collect();
        for (r, w) in self.sched_recs.iter_mut().zip(wanted) {
            // À la fin d'une publicité, ou si la case est décochée pendant, l'enregistrement reprend.
            if (changed && w) || (!w && r.in_ads()) {
                r.ad_break(w);
            }
        }
    }

    fn tick_scheduled_recordings(&mut self) {
        if self.screenshot.is_some() {
            return;
        }
        let now = crate::ntp::now();
        let active_ids: Vec<(u64, bool)> = self
            .db
            .scheduled_recordings
            .iter()
            .map(|r| (r.id, r.is_active_at(now)))
            .collect();
        self.sched_rec_held.retain(|id| active_ids.contains(&(*id, true)));
        // Arrête les enregistrements programmés dont la plage est terminée (sauf lancés manuellement).
        let mut to_stop = vec![];
        for r in &self.sched_recs {
            let still_active = active_ids.iter().any(|(id, a)| *id == r.id && *a);
            if !still_active && !self.sched_rec_manual.contains(&r.id) {
                to_stop.push(r.id);
            }
        }
        for id in to_stop {
            self.stop_scheduled_rec(id);
        }
        // Démarre les enregistrements prévus qui ne tournent pas encore.
        for (id, should_run) in active_ids {
            if !should_run || self.sched_rec_held.contains(&id) || self.sched_recs.iter().any(|r| r.id == id) {
                continue;
            }
            let retry_ok = self.sched_rec_retry.get(&id).is_none_or(|t| t.elapsed().as_secs() >= 15);
            if retry_ok {
                self.start_scheduled_rec_now(id, false);
            }
        }
    }

    /// Applique les réglages aux sorties en marche, sans les couper : source webcast, VST, son
    /// traité ou non pour chacune, et carte de la sortie pré-écoute.
    fn sync_outputs(&mut self) {
        if self.screenshot.is_some() {
            return;
        }
        if self.bus.sync(&self.db.webcast.capture_device, &self.audio, &self.cart_out, crate::bus::carts_inside(&self.db.settings), &self.db.webcast.dsp) {
            // La nouvelle source n'a pas le même format : les sorties en marche repartent avec.
            for i in 0..self.encoders.len() {
                if self.encoders[i].take().is_some() {
                    self.start_encoder_auto(i);
                }
            }
            if self.logger.take().is_some() {
                self.start_logger();
            }
            let restart: Vec<(u64, bool)> = self.sched_recs.iter().map(|r| (r.id, r.paused() && !r.in_ads())).collect();
            self.sched_recs.clear();
            for (id, held) in restart {
                let manual = self.sched_rec_manual.contains(&id);
                self.start_rec(id, manual, true);
                // Mis en pause à la main : il le reste.
                if let Some(r) = self.sched_recs.iter_mut().find(|r| r.id == id).filter(|_| held) {
                    r.pause(true);
                }
            }
            self.final_mon_key = None;
        }
        let wc = &self.db.webcast;
        for (c, r) in wc.encoders.iter().zip(&self.encoders) {
            if let Some(r) = r {
                r.sub.set_wet(c.apply_dsp);
            }
        }
        if let Some(l) = &self.logger {
            l.sub.set_wet(wc.logger.apply_dsp);
        }
        for r in &self.sched_recs {
            if let Some(rec) = self.rec_sheet(r.id) {
                r.sub.set_wet(rec.apply_dsp);
                r.ftp.store(rec.ftp, std::sync::atomic::Ordering::Relaxed);
            }
        }
        let key = [wc.monitor_output_device.clone(), wc.capture_device.clone(), self.db.settings.output_device.clone()];
        if self.final_mon_key.as_ref() != Some(&key) {
            self.final_mon = None;
            self.final_mon_err.clear();
            if !key[0].is_empty() {
                match crate::streaming::start_monitor(&key[0], &key[1], &key[2], &self.bus, wc.dsp.apply_monitor) {
                    Ok(m) => self.final_mon = Some(m),
                    Err(e) => self.final_mon_err = e,
                }
            }
            self.final_mon_key = Some(key);
        }
        if let Some(m) = &self.final_mon {
            m.sub.set_wet(wc.dsp.apply_monitor);
        }
    }

    /// Tient l'envoi FTP au courant des réglages et de la chanson à l'antenne.
    fn tick_ftp(&mut self) {
        if self.screenshot.is_some() {
            return;
        }
        // Pas pendant la saisie : une adresse à moitié tapée ne doit pas être contactée.
        if self.view != View::Config && !self.vault_wait {
            self.ftp.set_cfg(&self.db.ftp);
        }
        self.tick_now();
        self.tick_ad_pause();
        self.tick_titles();
        let (sig, now) = match &self.act.web_title {
            Some(t) => ((u64::MAX, t.clone()), crate::ftp::NowPlaying { title: t.clone(), station: self.db.settings.station.clone(), ..Default::default() }),
            None => match self.on_air.clone() {
                Some(sig) => (sig, self.act.now.clone()),
                None => return,
            },
        };
        if self.ftp_now.as_ref() != Some(&sig) {
            self.ftp_now = Some(sig);
            self.ftp.set_now(now);
        }
    }

    /// Note le titre à l'antenne dans la pige et les enregistrements en cours.
    fn tick_titles(&self) {
        // Un enregistrement commencé pendant une publicité ou un direct ne reprend pas la chanson d'avant.
        let playing = self.engine.current().is_some_and(|d| self.on_air.as_ref().is_some_and(|o| o.0 == d.item.uid));
        let text = match &self.act.web_title {
            Some(t) => t.clone(),
            None if playing => self.act.now.text("%artist% - %title%"),
            None => return,
        };
        for s in self.logger.iter().map(|l| &l.signal).chain(self.sched_recs.iter().map(|r| &r.signal)) {
            s.titles.now(s.pos(), &text);
        }
    }

    /// Titre annoncé par le fichier à l'antenne quand c'est un enregistrement de RT One.
    pub fn replay_title(&self) -> Option<&str> {
        let it = &self.engine.current()?.item;
        let (uid, title) = self.on_air.as_ref()?;
        (it.kind != ItemKind::Stream && *uid == it.uid && !title.is_empty()).then_some(title)
    }

    /// Retient la chanson à l'antenne.
    fn tick_now(&mut self) {
        // Jingles, publicités, voix et refrains ne remplacent pas la chanson annoncée.
        let Some(it) = self.engine.current().map(|d| &d.item).filter(|i| !i.refrain && matches!(i.kind, ItemKind::Song | ItemKind::File | ItemKind::Stream)) else { return };
        // Pour un flux externe, le titre annoncé est celui que le serveur envoie.
        let mut live = self.engine.current().and_then(|d| d.live()).map(|l| l.title()).unwrap_or_default();
        // Un enregistrement de RT One annonce les titres qu'il contient, au moment où ils passent.
        if it.kind == ItemKind::File || (it.kind == ItemKind::Song && it.length() > LONG_SONG) {
            let pos = self.engine.current().map_or(0.0, |d| d.pos());
            let Some(t) = self.replay.title(&it.path, pos, &self.db.webcast.ffmpeg) else { return };
            live = t;
        }
        let sig = (it.uid, live.clone());
        if self.on_air.as_ref() == Some(&sig) {
            return;
        }
        self.on_air = Some(sig);
        let mut now = crate::ftp::NowPlaying {
            // « Masquer le nom à l'antenne ».
            playlist: if self.db.playlists.iter().any(|p| p.hide_title && engine::list_name(p) == self.engine.current_playlist) { String::new() } else { self.engine.current_playlist.clone() },
            station: self.db.settings.station.clone(),
            path: if it.kind == ItemKind::Stream || !live.is_empty() { String::new() } else { it.path.clone() },
            ..Default::default()
        };
        if let Some(s) = it.song_id.filter(|_| live.is_empty()).and_then(|id| self.db.song(id)) {
            now.artist = s.artist.clone();
            now.title = s.title.clone();
            now.album = s.album.clone();
            now.year = s.year;
            now.style = s.style.clone();
        } else {
            (now.artist, now.title) = names(if live.is_empty() { &it.title } else { &live });
        }
        self.act.now = now;
    }

    pub fn save(&mut self) {
        self.save_now(true);
    }

    /// `all` à faux : la sauvegarde de chaque minute, qui laisse attendre les compteurs de passage.
    fn save_now(&mut self, all: bool) {
        // Une sauvegarde importée ne doit pas être recouverte par les anciennes données.
        if self.screenshot.is_some() || self.w.restore.writing() {
            return;
        }
        let cur = self.engine.current().map(|d| &d.item);
        let _ = save_on_air(self.air_started(), &self.db.queue, self.engine.on_air_list());
        self.last_on_air_sig = on_air_hash(cur, &self.db.queue, self.engine.on_air_list());
        self.saver.push(&self.db, all);
        // Un message qui vient d'arriver reste lisible : l'heure de sauvegarde attend son tour.
        if self.status.is_empty() || (self.status == self.told.0 && self.told.1.elapsed().as_secs() >= 8) || self.status == self.saved_at {
            self.saved_at = tf!("Dernière sauvegarde : {}", crate::ntp::now().format("%H:%M:%S"));
            self.status = self.saved_at.clone();
        }
        self.last_save = Instant::now();
    }

    /// Archive les données telles qu'elles sont maintenant.
    pub fn start_backup(&mut self) {
        if self.screenshot.is_some() || self.backup.running() || self.w.restore.writing() {
            return;
        }
        self.save();
        let saver = self.saver.clone();
        self.backup.start(self.db.settings.backup_keep_days, move || saver.wait());
    }

    /// Ce qui passe, et l'heure où il a commencé, pauses déduites.
    fn air_started(&self) -> Option<(&PlaylistItem, i64)> {
        self.engine.current().map(|d| {
            let done = (d.pos() - d.item.marks.start).max(0.0) / d.item.speed.max(0.1);
            (&d.item, crate::ntp::now().timestamp() - done as i64)
        })
    }

    fn persist_on_air_if_changed(&mut self) {
        if self.screenshot.is_some() || self.w.restore.writing() {
            return;
        }
        let cur = self.engine.current().map(|d| &d.item);
        let sig = on_air_hash(cur, &self.db.queue, self.engine.on_air_list());
        if sig != self.last_on_air_sig {
            if save_on_air(self.air_started(), &self.db.queue, self.engine.on_air_list()).is_ok() {
                self.last_on_air_sig = sig;
            }
        }
    }

    /// Heure de début (secondes depuis minuit) de chaque objet de la file d'attente.
    pub fn queue_times(&self) -> (Vec<i64>, i64) {
        let now = crate::ntp::now();
        // L'heure avec ses fractions : arrondie, elle ferait avancer et reculer les horaires à chaque seconde.
        let exact = now.num_seconds_from_midnight() as f64 + now.nanosecond() as f64 / 1e9 + self.engine.time_to(&self.db.queue);
        let mut t = steady(self.next_at.get(), exact);
        self.next_at.set(t);
        // Les attentes d'une heure précise retardent la suite.
        let auto = self.engine.mode == engine::Mode::Automatic;
        if let Some(d) = self.engine.current().filter(|_| auto) {
            t += crate::command::waits(&d.item.on_end, t);
        }
        let mut out = Vec::with_capacity(self.db.queue.len());
        for (i, it) in self.db.queue.iter().enumerate() {
            out.push(t as i64);
            t += advance(it, &self.db.queue[i + 1..]);
            if auto {
                t += waits_after(it, t);
            }
        }
        (out, t as i64)
    }

    /// Heures de passage prévues, pour les fichiers qui en dépendent.
    fn expected_times(&mut self) {
        let dated = |c: &crate::command::Command| matches!(c.inner(), crate::command::Command::DatedFile { .. } | crate::command::Command::News { .. });
        let has = |i: &PlaylistItem| i.command.iter().chain(&i.on_start).chain(&i.on_end).any(dated);
        if self.frame % 30 != 0 || !self.db.queue.iter().any(has) {
            return;
        }
        let (times, end) = self.queue_times();
        let day = crate::ntp::now().date_naive().and_time(chrono::NaiveTime::MIN);
        let at = |s: i64| day + chrono::Duration::seconds(s);
        self.engine.picker.times = self.db.queue.iter().enumerate().filter(|(_, i)| has(i)).map(|(k, i)| (i.uid, (at(times[k]), at(times.get(k + 1).copied().unwrap_or(end))))).collect();
    }

    pub fn add_song_to_queue(&mut self, id: u64, at: Option<usize>) {
        if let Some(s) = self.db.song(id).cloned().filter(|_| !self.queue_locked()) {
            let uid = self.db.new_id();
            let item = PlaylistItem::from_song(&s, uid);
            let sel = self.sel;
            self.put_in_queue(at.unwrap_or(self.db.queue.len()), item);
            self.sel = sel.map(|s| if at.is_some_and(|a| a <= s) { s + 1 } else { s });
        }
    }

    /// Note que RT One tourne, et passe devant quand on le relance alors qu'il est déjà ouvert.
    fn alone_tick(&mut self, ctx: &egui::Context) {
        if self.last_seen.is_none_or(|t| t.elapsed().as_secs() >= 20) {
            self.last_seen = Some(Instant::now());
            crate::alone::note_seen(crate::ntp::now().timestamp(), self.engine.mode == Mode::Automatic);
        }
        if self.last_call.elapsed().as_millis() >= 1000 {
            self.last_call = Instant::now();
            if crate::alone::called() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                self.status = t!("RT One est déjà ouvert : le voici").into();
            }
        }
    }

    fn fill_automatic(&mut self) {
        if self.engine.mode != Mode::Automatic {
            return;
        }
        // Si une playlist en boucle est active, ne pas inventer de chansons hors modèle :
        // on attend qu'elle se termine pour qu'elle soit régénérée à partir de son modèle.
        if self.engine.has_nonstop() {
            return;
        }
        // Rien trouvé la dernière fois : on ne recommence pas aussitôt.
        if self.fill_failed.is_some_and(|t| t.elapsed().as_secs() < 10) {
            return;
        }
        self.fill_failed = None;
        // La rotation de secours prend la place du générateur, quand la file touche à sa fin.
        if let Some(p) = self.db.fallback_playlist().filter(|p| !self.engine.loop_lost(p.id)) {
            if self.db.queue.len() > 2 || self.engine.start_fallback(&mut self.db, &p) {
                return;
            }
            self.fill_failed = Some(Instant::now());
        }
        let songs = self.db.queue.iter().filter(|i| i.kind == ItemKind::Song).count();
        if songs < 4 {
            let (_, end) = self.queue_times();
            let base = crate::ntp::now().timestamp() - crate::ntp::now().num_seconds_from_midnight() as i64;
            let mut more = engine::generate(&mut self.db, &mut self.engine.rng, base + end, 6, false);
            more.iter_mut().for_each(|i| i.in_loop = Some(false));
            if more.is_empty() {
                self.fill_failed = Some(Instant::now());
                self.status = t!("Générateur : aucune chanson disponible (fichiers introuvables ou réglages trop stricts)").into();
                crate::logger::log("ERROR", &self.status);
            } else {
                self.engine.announce(&self.db.queue, t!("Générateur automatique"), &more, false);
            }
            self.db.queue.extend(more);
        }
    }

    fn handle_requests(&mut self) {
        let reqs: Vec<Request> = self.engine.requests.drain(..).collect();
        for r in reqs {
            match r {
                Request::StartRecorder => {
                    if self.recorder.is_recording() {
                        self.status = t!("Événement ignoré : un enregistrement est déjà en cours").into();
                        continue;
                    }
                    let lack = self.start_unattended(t!("Emission"));
                    self.recorder.by_event = true;
                    self.status = match &self.recorder.error {
                        Some(e) => e.clone(),
                        None => match lack {
                            Some(e) => tf!("Enregistreur démarré en WAV. {e}"),
                            None => t!("Enregistreur démarré par un événement").into(),
                        },
                    };
                }
                Request::StopRecorder => {
                    // Une prise de voix en cours n'est pas coupée par un événement.
                    if self.recorder.by_event {
                        if let Some((p, _)) = self.recorder.stop_now() {
                            self.status = tf!("Enregistrement sauvé : {}", p.display());
                            if !self.w.recorder && self.w.rec_mix.is_none() {
                                self.recorder.disarm();
                            }
                        }
                    }
                }
                Request::StartRec(r) => self.action_start_rec(&r),
                Request::StopRec(r) => self.action_stop_rec(&r),
                Request::PauseRec(r, on) => self.action_pause_rec(&r, on),
                Request::Do(c) => self.action_do(c),
                Request::SetEncoder { index, enabled } => {
                    let indices: Vec<usize> = match index {
                        Some(i) if i < self.db.webcast.encoders.len() => vec![i],
                        Some(_) => Vec::new(),
                        None => (0..self.db.webcast.encoders.len()).collect(),
                    };
                    for i in indices {
                        self.db.webcast.encoders[i].enabled = enabled;
                        if enabled {
                            if self.encoders.get(i).map(|e| e.is_none()).unwrap_or(true) {
                                self.start_encoder_auto(i);
                            }
                        } else {
                            self.stop_encoder(i);
                        }
                    }
                    self.save();
                }
                Request::Message(m) => {
                    self.messages.push(format!("{}  {}", crate::ntp::now().format("%H:%M:%S"), m));
                    self.status = m;
                }
            }
        }
    }
}

fn on_air_hash(current: Option<&PlaylistItem>, queue: &[PlaylistItem], list: engine::OnAirList) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let hash_item = |h: &mut std::collections::hash_map::DefaultHasher, it: &PlaylistItem| {
        it.uid.hash(h);
        it.song_id.hash(h);
        (it.kind as u8).hash(h);
        it.title.hash(h);
        it.path.hash(h);
        it.marks.start.to_bits().hash(h);
        it.marks.intro.to_bits().hash(h);
        it.marks.outro.to_bits().hash(h);
        it.marks.end.to_bits().hash(h);
        it.marks.fade_in.to_bits().hash(h);
        it.fade_out.to_bits().hash(h);
        it.volume.hash(h);
        (it.mix as u8).hash(h);
        it.nothing_after.hash(h);
        it.stop_bed.hash(h);
        it.over_bed.hash(h);
        it.command.hash(h);
        it.fit.hash(h);
        it.carpet.hash(h);
        it.late.to_bits().hash(h);
        it.on_start.hash(h);
        it.on_end.hash(h);
        it.skip_if.hash(h);
    };
    list.hash(&mut h);
    current.is_some().hash(&mut h);
    if let Some(c) = current {
        hash_item(&mut h, c);
    }
    queue.len().hash(&mut h);
    for it in queue {
        hash_item(&mut h, it);
    }
    h.finish()
}

/// Secondes ajoutées par les actions « Attendre une heure précise » de cet objet, à partir de l'heure `t`.
pub fn waits_after(it: &PlaylistItem, t: f64) -> f64 {
    crate::command::waits(it.command.iter().chain(&it.on_start).chain(&it.on_end), t)
}

/// Secondes entre le départ de `it` et celui de l'objet suivant ; `after` : ce qui vient derrière lui.
pub fn advance(it: &PlaylistItem, after: &[PlaylistItem]) -> f64 {
    use crate::voice_track as vt;
    let cut;
    let it = if it.chorus(false) {
        cut = PlaylistItem { marks: it.chorus_marks(), refrain_only: false, ..it.clone() };
        &cut
    } else {
        it
    };
    // La chanson part la première, et la voix par-dessus.
    if vt::wait(it, after) > 0.0 {
        return 0.0;
    }
    let next = vt::ahead(Some(it), after);
    if vt::auto(it) {
        let intro = vt::intro_of(next);
        if it.kind != ItemKind::VoiceIntro || vt::starts_alone(it, intro) {
            return vt::lead(it, intro);
        }
        return 0.0;
    }
    // Une voix part à l'Outro de l'objet qui la précède.
    if next.is_some_and(|n| matches!(n.kind, ItemKind::VoiceTrack | ItemKind::VoiceOutro))
        && matches!(it.kind, ItemKind::Song | ItemKind::File | ItemKind::Jingle | ItemKind::Overlay)
        && it.mix == MixMode::Standard
        && !it.nothing_after
    {
        return (it.voice_point() - it.marks.start).max(0.0) / it.speed;
    }
    match it.kind {
        ItemKind::SequenceMarker | ItemKind::Command | ItemKind::Comment => 0.0,
        ItemKind::Bed => {
            if it.marks.intro > it.marks.start {
                (it.marks.intro - it.marks.start).max(0.0) / it.speed
            } else {
                0.0
            }
        }
        _ if it.mix == MixMode::Superpose => 0.0,
        ItemKind::VoiceIntro if next.map(|n| n.kind == ItemKind::Song && n.intro_len() > 0.05).unwrap_or(false) => 0.0,
        _ => {
            let mp = if it.nothing_after { it.marks.end } else { it.mix_point() };
            (mp - it.marks.start).max(0.0) / it.speed
        }
    }
}

pub fn recorder_path(db: &Database, prefix: &str, ext: &str) -> PathBuf {
    let dir = if db.settings.voice_folder.is_empty() { data_dir().join("VoiceTracks") } else { PathBuf::from(&db.settings.voice_folder) };
    // Deux prises dans la même seconde ne s'écrasent pas.
    crate::streaming::unique(&dir.join(format!("{} {}.{}", prefix, crate::ntp::now().format("%y%m%d-%H%M%S"), ext)))
}

/// Adresse IP publique de cette connexion. Attend la réponse : jamais dans le fil de l'écran.
pub(crate) fn ask_public_ip() -> Option<std::net::IpAddr> {
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(5)).build();
    agent.get("https://api.ipify.org").call().ok()?.into_string().ok()?.trim().parse().ok()
}

fn fetch_public_ip() -> std::sync::Arc<std::sync::Mutex<String>> {
    let slot = std::sync::Arc::new(std::sync::Mutex::new("…".to_string()));
    let slot2 = slot.clone();
    // Pas encore d'Internet au démarrage : on réessaie chaque minute.
    std::thread::spawn(move || loop {
        let ip = ask_public_ip();
        if let Ok(mut g) = slot2.lock() {
            *g = ip.map_or("—".into(), |a| a.to_string());
        }
        if ip.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_secs(60));
    });
    slot
}

pub fn local_ip() -> String {
    // aucune donnée n'est envoyée : connect() sur UDP choisit seulement l'interface locale
    std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| {
            s.connect("10.255.255.255:1")?;
            s.local_addr()
        })
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|_| "127.0.0.1".into())
}

impl eframe::App for App {
    /// Pendant une capture : un clic demandé toutes les 20 images, sans la vraie souris.
    fn raw_input_hook(&mut self, _ctx: &egui::Context, input: &mut egui::RawInput) {
        if self.screenshot.is_none() || self.clicks.is_empty() {
            return;
        }
        input.events.retain(|e| !matches!(e, egui::Event::PointerMoved(_) | egui::Event::PointerGone | egui::Event::PointerButton { .. }));
        let Some(t) = self.frame.checked_sub(60) else { return };
        let Some((pos, right)) = self.clicks.get(t as usize / 20).copied() else { return };
        input.events.push(egui::Event::PointerMoved(pos));
        let Some(right) = right else { return };
        let button = if right { egui::PointerButton::Secondary } else { egui::PointerButton::Primary };
        if let step @ (5 | 7) = t % 20 {
            input.events.push(egui::Event::PointerButton { pos, button, pressed: step == 5, modifiers: Default::default() });
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // 60 images par seconde, quel que soit le nombre de fenêtres ouvertes.
        std::thread::sleep(FRAME.saturating_sub(self.last_frame.elapsed()));
        self.last_frame = Instant::now();
        self.frame += 1;
        if self.told.0 != self.status {
            self.told = (self.status.clone(), Instant::now());
        }
        ctx.request_repaint();
        // Une capture ne montre que la fenêtre principale : les dialogues y restent dessinés.
        ctx.set_embed_viewports(self.screenshot.is_some());
        show_hints(!self.db.settings.hide_hints);

        self.vault_tick();
        // ---- moteur
        let keys: Vec<(String, f64)> = self.engine.decks.iter().filter(|d| d.item.kind != ItemKind::Stream).map(|d| (item_key(&d.item), d.item.marks.end)).collect();
        for (key, end) in &keys {
            let _ = self.analyzer.get(key, end.max(1.0));
        }
        let results = self.analyzer.results.clone();
        let peak_fn = move |it: &PlaylistItem, pos: f64| -> f32 {
            let key = item_key(it);
            results
                .lock()
                .ok()
                .and_then(|m| m.get(&key).and_then(|a| a.peaks.get((pos.max(0.0) * crate::audio::PEAKS_PER_SEC) as usize).copied()))
                .unwrap_or(0.0)
        };
        self.midi_tick(ctx.input(|i| i.time));
        self.expected_times();
        self.engine.tick(&mut self.db, &self.audio, &peak_fn);
        if self.last_sched.elapsed().as_millis() > 500 {
            self.last_sched = Instant::now();
            self.engine.schedule_tick(&mut self.db, &self.audio);
            self.fill_automatic();
            let index = crate::files::generation();
            if self.missing_checked != index {
                self.missing_checked = index;
                let n = engine::replace_missing(&mut self.db, &mut self.engine.rng);
                if n > 0 {
                    self.status = tf!("{n} chanson(s) introuvable(s) remplacée(s) dans la playlist à l'antenne");
                }
            }
            self.tick_scheduled_recordings();
            self.tick_downloads();
            self.tick_silent();
        }
        if self.screenshot.is_none() && !cfg!(test) {
            self.alone_tick(ctx);
        }
        self.handle_requests();
        self.batch_tick();
        self.bin_tick();
        self.news_tick();
        self.persist_on_air_if_changed();
        if let Some(e) = self.recorder.poll() {
            self.status = e;
        }
        if !cfg!(test) && self.screenshot.is_none() {
            crate::logger::purge_tick();
        }
        self.cards_tick();
        self.sync_outputs();
        self.watch_links();
        self.tick_ftp();
        self.command_tick();
        self.ai_tick();
        // L'écriture prend un moment : pas pendant un enchaînement, sauf si elle attend depuis longtemps.
        let since = self.last_save.elapsed().as_secs();
        if since > 60 && (since > 180 || !self.engine.transition_near()) {
            self.save_now(false);
        }
        if let Some(e) = self.saver.error() {
            self.status = tf!("Erreur de sauvegarde : {}", e);
        }
        if let Some(res) = self.backup.poll() {
            if self.backup_manual {
                self.backup_manual = false;
                match &res {
                    Ok(p) => {
                        let name = p.file_name().unwrap_or_default().to_string_lossy();
                        self.status = tf!("Backup complet terminé : {name}");
                    }
                    Err(e) => {
                        self.status = tf!("Erreur de backup : {e}");
                    }
                }
                self.backup_notice = Some(res);
            }
        }
        self.sync_remote();
        if self.backup.due() {
            self.start_backup();
        }

        // Une fois par jour, les dossiers inutilisés quittent la liste.
        if self.screenshot.is_none() {
            let (gone, extra) = optimize_folders_daily(&mut self.db.settings, crate::ntp::now().timestamp());
            if !gone.is_empty() {
                self.status = tf!("{} dossier(s) inutilisé(s) depuis {FOLDER_DAYS_AUTO} jours retiré(s) de la liste", gone.len());
                crate::logger::log("INFO", &format!("Dossiers retirés de la liste : {}", gone.join(", ")));
            } else if !extra.is_empty() {
                self.status = tf!("{} sous-dossier(s) en double retiré(s) de la liste", extra.len());
            }
            if !extra.is_empty() {
                crate::logger::log("INFO", &format!("Sous-dossiers déjà compris dans un autre, retirés de la liste : {}", extra.join(", ")));
            }
            if !gone.is_empty() || !extra.is_empty() {
                self.folders_changed();
            }
            crate::airlog::shelve_old(&mut self.db);
        }

        // ---- capture d'écran
        if let Some(path) = self.screenshot.clone() {
            if self.frame >= 120 + 20 * self.clicks.len() as u32 && !self.shot_sent {
                self.shot_sent = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot);
            }
            let shots: Vec<std::sync::Arc<egui::ColorImage>> = ctx.input(|i| {
                i.raw
                    .events
                    .iter()
                    .filter_map(|e| if let egui::Event::Screenshot { image, .. } = e { Some(image.clone()) } else { None })
                    .collect()
            });
            if let Some(img) = shots.first() {
                let (w, h) = (img.size[0] as u32, img.size[1] as u32);
                let bytes: Vec<u8> = img.pixels.iter().flat_map(|c| [c.r(), c.g(), c.b(), 255]).collect();
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = image::save_buffer(&path, &bytes, w, h, image::ColorType::Rgba8);
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            if self.allow_close || self.screenshot.is_some() {
                // Nouveaux, et jamais enregistrés : ils ne reviennent pas au prochain lancement.
                self.w.ev.drafts.forget(&mut self.db.events);
                self.w.sched_rec.drafts.forget(&mut self.db.scheduled_recordings);
                self.save();
                self.saver.wait();
                self.recorder.finish();
                crate::airlog::flush();
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.confirm_close = true;
            }
        }

        // ---- interface
        self.follow_queue();
        self.pick_tick();
        self.poll_import();
        self.poll_cuert();
        self.poll_automix();
        self.poll_tempo();
        self.audience_tick();
        self.poll_loudness();
        self.poll_folder_index();
        self.bug_report.poll();
        if let Some(info) = self.updater.poll() {
            let msg = tf!(
                "Nouvelle version disponible : RT One {}",
                crate::updater::display_version(&info.version)
            );
            crate::logger::log("UPDATE", &msg);
            self.status = msg;
            if !self.updater.last_was_manual() {
                self.update_notice = Some(info);
            }
        }
        self.draw(ctx);
        if ctx.input(|i| i.pointer.any_released()) {
            self.drag_history = None;
        }
        self.show_windows(ctx);
        let list = self.act.notices(false);
        if let Some(id) = crate::action_list::notices(ctx, &list) {
            self.act.dismiss(id);
        }
        self.chat_window(ctx);
        self.update_notice_window(ctx);
        self.backup_notice_window(ctx);
        self.confirm_close_window(ctx);
        self.restore_windows(ctx);
        self.missed_window(ctx);
        self.shortcuts(ctx);
        self.note_queue();

        // Titre dynamique de la fenêtre principale.
        // (La fenêtre des propriétés chanson possède sa propre entrée dans la barre des tâches.)
        let ver = crate::updater::display_version(crate::updater::CURRENT_VERSION);
        // Le nom du programme réglé dans la configuration ; celui des premières versions n'avait pas été choisi.
        let program = Some(self.db.settings.program.trim()).filter(|p| !p.is_empty() && *p != "PROGRAMME MUSICAL").map_or(String::new(), |p| format!(" - {p}"));
        let win_title = if !self.engine.current_playlist.trim().is_empty() {
            format!("RT One {ver}{program} - {}", self.engine.current_playlist.trim())
        } else {
            format!("RT One {ver}{program}")
        };
        let title_id = egui::Id::new("last_win_title");
        let changed = ctx.data(|d| d.get_temp::<String>(title_id)).as_deref() != Some(win_title.as_str());
        if changed {
            ctx.data_mut(|d| d.insert_temp(title_id, win_title.clone()));
            crate::dialog::set_main_title(&win_title);
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(win_title));
        }
    }
}

impl App {
    pub fn chat_window(&mut self, ctx: &egui::Context) {
        if !self.chat_open {
            return;
        }
        let mut open = self.chat_open;
        let mut send = false;
        let remote_on = self.remote_server.is_some();
        crate::dialog::dialog(t!("Chat studio — RT One / RT Link"), egui::vec2(420.0, 480.0))
            .id(egui::Id::new("rtone_chat_win"))
            .resizable(egui::vec2(300.0, 260.0))
            .standalone()
            .quiet(self.chat_auto)
            .open(&mut open)
            .show(ctx, |ui| {
                if !remote_on {
                    note(ui, t!("Le serveur de contrôle à distance est arrêté."));
                    ui.add_space(4.0);
                }
                let input_h = 42.0;
                let scroll_h = (ui.available_height() - input_h).max(80.0);
                egui::ScrollArea::vertical()
                    .id_salt("rtone_chat_scroll")
                    .max_height(scroll_h)
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        if self.chat_messages.is_empty() {
                            note(ui, t!("Aucun message pour l'instant."));
                        }
                        for m in &self.chat_messages {
                            let mine = m.from == "RT One";
                            let col = if mine { ACCENT_TEXT() } else { OK() };
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 5.0;
                                ui.label(egui::RichText::new(&m.time).font(mono(10.5)).color(MUTED()));
                                ui.label(egui::RichText::new(format!("{} :", m.from)).font(bold(11.5)).color(col));
                                ui.label(egui::RichText::new(&m.text).font(reg(12.0)).color(TEXT()));
                            });
                            ui.add_space(3.0);
                        }
                    });
                ui.separator();
                ui.horizontal(|ui| {
                    let fw = (ui.available_width() - 88.0).max(120.0);
                    // Serveur arrêté : le message ne partirait vers personne.
                    let resp = ui.add_enabled(
                        remote_on,
                        egui::TextEdit::singleline(&mut self.chat_input)
                            .desired_width(fw)
                            .hint_text(t!("Écrire un message...")),
                    );
                    if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        send = true;
                        resp.request_focus();
                    }
                    if btn(ui, Look::Primary, t!("Envoyer"), egui::vec2(80.0, 28.0), remote_on && !self.chat_input.trim().is_empty()).clicked() {
                        send = true;
                    }
                });
            });
        if send {
            let text = self.chat_input.trim().to_string();
            if !text.is_empty() {
                if let Some(srv) = &self.remote_server {
                    if let Ok(mut st) = srv.state.lock() {
                        if let Some(msg) = st.push_chat("RT One", &text) {
                            self.chat_last_seen = msg.id;
                            self.chat_messages.push(msg);
                        }
                    }
                    self.chat_input.clear();
                }
            }
        }
        self.chat_open = open;
        self.chat_auto &= open;
        if self.chat_open {
            self.chat_unread = 0;
        }
    }

    pub fn update_notice_window(&mut self, ctx: &egui::Context) {
        let Some(info) = self.update_notice.clone() else {
            return;
        };
        let mut open = true;
        let mut close = false;
        let mut download = false;
        crate::dialog::dialog(t!("Mise à jour disponible"), egui::vec2(460.0, 210.0))
            .id(egui::Id::new("update_notice_dlg"))
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_width(428.0);
                heading(
                    ui,
                    &tf!(
                        "RT One {} est disponible",
                        crate::updater::display_version(&info.version)
                    ),
                );
                note(
                    ui,
                    &tf!(
                        "Version actuelle : {}   •   Nouvelle version : {}",
                        crate::updater::display_version(crate::updater::CURRENT_VERSION),
                        crate::updater::display_version(&info.version)
                    ),
                );
                let mut details = Vec::new();
                if !info.file.is_empty() {
                    details.push(info.file.clone());
                }
                if let Some(sz) = info.size {
                    details.push(crate::updater::format_size(sz));
                }
                if let Some(date) = &info.date {
                    if !date.is_empty() {
                        details.push(tf!("publiée le {date}"));
                    }
                }
                if !details.is_empty() {
                    small_label(ui, &details.join("  —  "));
                }
                info.print(ui);
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    if btn(ui, Look::Neutral, t!("Plus tard"), egui::vec2(120.0, 34.0), true).clicked() {
                        close = true;
                    }
                    right(ui, |ui| {
                        if btn(ui, Look::Primary, t!("Télécharger"), egui::vec2(140.0, 34.0), true).clicked() {
                            download = true;
                        }
                    });
                });
            });
        if download {
            crate::updater::open_download(&info.url);
            self.update_notice = None;
        } else if close || !open {
            self.update_notice = None;
        }
    }

    pub fn backup_notice_window(&mut self, ctx: &egui::Context) {
        let Some(res) = self.backup_notice.clone() else {
            return;
        };
        let mut open = true;
        let mut close = false;
        let mut open_dir = false;
        let title = match &res {
            Ok(_) => t!("Backup complet terminé"),
            Err(_) => t!("Erreur de backup"),
        };
        crate::dialog::dialog(title, egui::vec2(480.0, 200.0))
            .id(egui::Id::new("backup_notice_dlg"))
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_width(448.0);
                match &res {
                    Ok(path) => {
                        let file_name = path.file_name().unwrap_or_default().to_string_lossy();
                        let dir_str = path.parent().map(|d| d.display().to_string()).unwrap_or_default();
                        heading(ui, t!("Sauvegarde complète réussie"));
                        note(ui, tf!("Le backup complet a bien été créé : {}", file_name).as_str());
                        ui.add_space(4.0);
                        small_label(ui, &tf!("Dossier : {dir_str}"));
                    }
                    Err(err) => {
                        heading(ui, t!("Échec du backup complet"));
                        ui.add_space(4.0);
                        ui.colored_label(BAD(), err);
                    }
                }
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    if res.is_ok() && btn(ui, Look::Neutral, &tf!("{G_FOLDER}  Ouvrir le dossier"), egui::vec2(170.0, 34.0), true).clicked() {
                        open_dir = true;
                    }
                    right(ui, |ui| {
                        if btn(ui, Look::Primary, t!("OK"), egui::vec2(100.0, 34.0), true).clicked() {
                            close = true;
                        }
                    });
                });
            });
        if open_dir {
            if let Some(d) = res.as_ref().ok().and_then(|p| p.parent()) {
                crate::airlog::open_folder(d);
            }
        }
        if close || !open {
            self.backup_notice = None;
        }
    }

    pub fn confirm_close_window(&mut self, ctx: &egui::Context) {
        if !self.confirm_close {
            return;
        }
        let mut open = true;
        let mut cancel = false;
        let mut quit = false;
        let (drafts, recs) = (self.w.ev.drafts.ids().len(), self.w.sched_rec.drafts.ids().len());
        // Ce que la fermeture ferait perdre ou couperait.
        let mut loss: Vec<String> = vec![];
        if self.w.ple.unsaved() {
            loss.push(tf!("La playlist « {} » a des changements pas encore sauvés : ils seront perdus.", self.w.ple.edit.title));
        }
        if self.w.mix_editor.is_some() {
            loss.push(t!("L'éditeur de mix est ouvert : ce qui n'y est pas appliqué sera perdu.").into());
        }
        if let Some(p) = self.w.props.as_ref().filter(|p| p.dirty) {
            loss.push(tf!("La fiche « {} » a des changements pas encore sauvés : ils seront perdus.", p.song.display()));
        }
        if self.w.rec_mix.as_ref().is_some_and(|m| m.has_take()) {
            loss.push(t!("Une voix enregistrée n'est pas encore insérée : son fichier reste, mais pas son mix.").into());
        }
        if let Some(who) = self.live_user.as_ref().filter(|_| self.engine.live_talk) {
            loss.push(tf!("{who} parle en direct à l'antenne : sa liaison sera coupée."));
        }
        if self.recorder.is_recording() {
            loss.push(t!("Un enregistrement est en cours : il s'arrêtera ici.").into());
        }
        if !self.sched_recs.is_empty() {
            loss.push(tf!("{} enregistrement(s) programmé(s) en cours : ils s'arrêteront ici.", self.sched_recs.len()));
        }
        crate::dialog::dialog(t!("Quitter RT One"), egui::vec2(420.0, 170.0 + 38.0 * ((drafts > 0) as usize + (recs > 0) as usize + loss.len()) as f32))
            .id(egui::Id::new("confirm_close_dlg"))
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_width(388.0);
                note(ui, t!("Voulez-vous vraiment fermer le programme ? La diffusion en cours sera arrêtée."));
                if drafts > 0 {
                    ui.colored_label(CAUTION(), tf!("{drafts} événement(s) modifié(s) ne sont pas enregistrés : ces modifications seront perdues."));
                }
                if recs > 0 {
                    ui.colored_label(CAUTION(), tf!("{recs} enregistrement(s) programmé(s) modifié(s) ne sont pas enregistrés : ces modifications seront perdues."));
                }
                for l in &loss {
                    ui.colored_label(CAUTION(), l);
                }
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    if btn(ui, Look::Neutral, t!("Annuler"), egui::vec2(110.0, 34.0), true).clicked() {
                        cancel = true;
                    }
                    right(ui, |ui| {
                        if btn(ui, Look::Danger, t!("Quitter"), egui::vec2(110.0, 34.0), true).clicked() {
                            quit = true;
                        }
                    });
                });
            });
        if quit {
            self.confirm_close = false;
            self.allow_close = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if cancel || !open {
            self.confirm_close = false;
        }
    }

    /// La liste des dossiers a changé : la recherche des fichiers la reprend.
    pub fn folders_changed(&mut self) {
        let mut dirs = self.db.settings.music_folders.clone();
        if !self.db.settings.voice_folder.is_empty() {
            dirs.push(self.db.settings.voice_folder.clone());
        }
        crate::audio::set_search_dirs(dirs);
        self.refresh_folder_index();
    }

    pub fn refresh_folder_index(&mut self) {
        let mut roots = self.db.settings.music_folders.clone();
        if !self.db.settings.voice_folder.is_empty() {
            roots.push(self.db.settings.voice_folder.clone());
        }
        for d in crate::files::own_dirs().filter(|d| !roots.iter().any(|r| crate::files::covers(r, d))).collect::<Vec<_>>() {
            roots.push(d);
        }
        self.folder_index_started = true;
        if roots.is_empty() {
            self.folder_index.clear();
            self.folder_index_rx = None;
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.folder_index_rx = Some(rx);
        std::thread::spawn(move || {
            let mut out: Vec<(String, String)> = Vec::new();
            let mut seen = std::collections::HashSet::new();
            fn walk(dir: &std::path::Path, depth: usize, out: &mut Vec<(String, String)>, seen: &mut std::collections::HashSet<String>) {
                if depth == 0 || !dir.is_dir() {
                    return;
                }
                let Ok(rd) = std::fs::read_dir(dir) else { return };
                for entry in rd.flatten() {
                    let p = entry.path();
                    if p.is_dir() {
                        walk(&p, depth - 1, out, seen);
                    } else if crate::app::is_audio(&p) {
                        let s = p.to_string_lossy().to_string();
                        let key = s.to_lowercase();
                        if seen.insert(key) {
                            let name = p.file_stem().map(|x| x.to_string_lossy().to_string()).unwrap_or_default();
                            out.push((name, s));
                        }
                    }
                }
            }
            for r in roots {
                walk(std::path::Path::new(&r), 6, &mut out, &mut seen);
            }
            let _ = tx.send(out);
        });
    }

    pub fn poll_folder_index(&mut self) {
        let mut done = None;
        if let Some(rx) = &self.folder_index_rx {
            if let Ok(v) = rx.try_recv() {
                done = Some(v);
            }
        }
        if let Some(v) = done {
            self.relink_queue(&v);
            self.folder_index = v;
            self.folder_index_rx = None;
            self.folder_index_gen = self.folder_index_gen.wrapping_add(1);
            self.analyzer.clear_missing();
        }
        self.poll_relink();
        if let Some((from, dest, len, done)) = crate::reply::take(&mut self.w.rec.copy) {
            match done {
                Ok(()) => {
                    self.status = tf!("Prise copiée : {}", dest.display());
                    // Une autre prise a pu être faite pendant ce temps.
                    if self.w.rec.last.as_ref().is_some_and(|l| l.0 == from) {
                        self.w.rec.last = Some((dest, len));
                    }
                }
                Err(e) => self.status = tf!("Copie impossible : {e}"),
            }
        }
    }

    pub fn poll_loudness(&mut self) {
        // Récupère les résultats mesurés en tâche de fond et les mémorise dans la base.
        let mut updated = false;
        for r in self.loudness.poll() {
            updated = true;
            let gain = crate::loudness::compute_gain(self.db.settings.normalize_lufs, Some(r.lufs), Some(r.peak));
            crate::logger::log("LUFS", &format!("{:.1} LUFS, gain {:+.1} dB : {}", r.lufs, 20.0 * gain.log10(), r.path));
            for s in &mut self.db.songs {
                if s.path.eq_ignore_ascii_case(&r.path) {
                    s.lufs = Some(r.lufs);
                    s.peak = Some(r.peak);
                }
            }
            for j in &mut self.db.jingles {
                if j.path.eq_ignore_ascii_case(&r.path) {
                    j.lufs = Some(r.lufs);
                    j.peak = Some(r.peak);
                }
            }
            for c in self.db.cart_banks.iter_mut().flat_map(|b| &mut b.carts) {
                if c.path.eq_ignore_ascii_case(&r.path) {
                    (c.lufs, c.peak) = (Some(r.lufs), Some(r.peak));
                }
            }
            for it in &mut self.db.queue {
                if it.path.eq_ignore_ascii_case(&r.path) {
                    it.lufs = Some(r.lufs);
                    it.peak = Some(r.peak);
                }
            }
            for d in &mut self.engine.decks {
                if d.item.path.eq_ignore_ascii_case(&r.path) {
                    d.item.lufs = Some(r.lufs);
                    d.item.peak = Some(r.peak);
                }
            }
        }
        if updated {
            self.lufs_due.get_or_insert_with(Instant::now);
        }
        // Une série de mesures ne copie pas toute la base à chacune.
        if self.lufs_due.is_some_and(|t| t.elapsed().as_secs() >= 30) {
            self.lufs_due = None;
            self.save();
        }
        // Pré-analyse des 4 prochains titres en file d'attente (+ titre à l'antenne)
        if self.db.settings.normalize_enabled {
            // Une voix n'est pas toujours l'élément « en cours » : on regarde tout ce qui joue.
            let on_air = self.engine.decks.iter_mut().filter(|d| !matches!(d.role, crate::engine::Role::Cart | crate::engine::Role::Preview)).map(|d| &mut d.item);
            for it in on_air.chain(self.db.queue.iter_mut().take(4)) {
                if it.lufs.is_none() && !it.path.is_empty() {
                    if let Some((lufs, peak)) = self.loudness.request(&it.path) {
                        (it.lufs, it.peak) = (Some(lufs), Some(peak));
                    }
                }
            }
        }
    }

    pub fn request_cuert(&mut self, queries: Vec<crate::cuert::CueQuery>, existing: usize, label: Option<String>) {
        if queries.is_empty() || self.w.cuert_rx.is_some() {
            return;
        }
        if !self.lock_asks(|l| l.songs.edit) {
            return;
        }
        if existing > 0 {
            self.w.confirm_cuert = Some(crate::windows::ConfirmCuertDlg { queries, existing, label });
        } else {
            self.start_cuert(queries);
        }
    }

    pub fn start_cuert(&mut self, queries: Vec<crate::cuert::CueQuery>) {
        // Une recherche a pu être lancée à distance pendant que la confirmation était ouverte.
        if queries.is_empty() || self.w.cuert_rx.is_some() {
            return;
        }
        self.w.cuert_total = queries.len();
        self.w.cuert_done = 0;
        self.w.cuert_found = 0;
        self.status = if queries.len() == 1 {
            t!("Recherche CueRT...").into()
        } else {
            tf!("CueRT : 0/{} en cours...", queries.len())
        };
        self.w.cuert_rx = Some(crate::cuert::spawn_fetch(queries));
        self.w.cue = crate::remote::CueRun { run: crate::ntp::now().timestamp_millis().max(self.w.cue.run as i64 + 1) as u64, ..Default::default() };
        self.tell_cuert();
    }

    /// Abandonne la recherche en cours. Les chansons déjà traitées gardent leurs points.
    pub fn stop_cuert(&mut self) {
        // La tâche s'arrête d'elle-même quand plus personne n'attend ses réponses.
        if self.w.cuert_rx.take().is_none() {
            return;
        }
        self.save();
        self.status = tf!("CueRT arrêté : {}/{} chanson(s) analysée(s), {} trouvée(s)", self.w.cuert_done, self.w.cuert_total, self.w.cuert_found);
        self.tell_cuert();
    }

    /// Avancement de CueRT, pour les compagnons.
    fn tell_cuert(&mut self) {
        let (busy, w) = (self.w.cuert_rx.is_some(), &mut self.w);
        (w.cue.busy, w.cue.total, w.cue.done, w.cue.found) = (busy, w.cuert_total, w.cuert_done, w.cuert_found);
        if let Some(mut s) = self.remote_server.as_ref().and_then(|r| r.state.lock().ok()) {
            s.cue = self.w.cue.clone();
        }
    }

    pub fn poll_cuert(&mut self) {
        let mut finished = false;
        let mut results = vec![];
        if let Some(rx) = &self.w.cuert_rx {
            loop {
                match rx.try_recv() {
                    Ok(r) => results.push(r),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        finished = true;
                        break;
                    }
                }
            }
        }
        let news = finished || !results.is_empty();
        for r in results {
            self.w.cuert_done += 1;
            self.w.cue.message = r.message.clone();
            if r.found {
                self.w.cuert_found += 1;
                self.w.cue.ids.push(r.song_id);
                let longest = self.db.settings.default_fade;
                if let Some(s) = self.db.songs.iter_mut().find(|s| s.id == r.song_id) {
                    let (old, old_fade) = (s.marks.clone(), s.fade_out);
                    r.replace_on(&mut s.marks, &mut s.fade_out, s.duration, longest);
                    if r.next.is_some() {
                        s.points = crate::automix::Points::Done;
                    }
                    let (new, fade) = (s.marks.clone(), s.fade_out);
                    // Les passages déjà prévus et la chanson à l'antenne suivent la fiche.
                    crate::automix::relay(&mut self.db, r.song_id, (&old, old_fade), (&new, fade));
                    self.engine.set_points(|i| i.song_id == Some(r.song_id), &old, &new, fade);
                }
                // Une fiche ouverte pendant une recherche groupée les prend aussi : en se sauvant, elle remettrait les anciens.
                if let Some(ps) = self.w.props.as_mut().filter(|ps| !ps.is_jingle && ps.song.id == r.song_id) {
                    r.replace_on(&mut ps.song.marks, &mut ps.song.fade_out, ps.song.duration, longest);
                    if r.next.is_some() {
                        ps.song.points = crate::automix::Points::Done;
                    }
                }
            }
            if r.is_single_props {
                self.status = r.message.clone();
            } else {
                self.status = tf!(
                    "CueRT : {}/{} analysée(s), {} trouvée(s)",
                    self.w.cuert_done, self.w.cuert_total, self.w.cuert_found
                );
            }
        }
        if finished {
            if self.w.cuert_total > 1 {
                self.status = tf!(
                    "CueRT terminé : {}/{} chanson(s) mise(s) à jour",
                    self.w.cuert_found, self.w.cuert_total
                );
            }
            self.w.cuert_rx = None;
            self.save();
        }
        if news {
            self.tell_cuert();
        }
    }
}

/// Garde l'horaire déjà affiché tant que l'écart reste sous la demi-seconde : un horaire proche d'une seconde
/// ronde ne passe pas sans arrêt de l'une à l'autre.
fn steady(shown: f64, exact: f64) -> f64 {
    if (exact - shown).abs() < 0.5 { shown } else { exact }
}

#[cfg(test)]
mod tests {
    use super::steady;

    #[test]
    fn horaires_stables() {
        // Chanson qui finit à 100 s pile, image toutes les 16 ms, mesure à quelques millisecondes près.
        let mut shown = -1.0;
        let seen: std::collections::BTreeSet<i64> = (0..2000)
            .map(|i| {
                shown = steady(shown, 100.0 + [0.004, -0.003, 0.0][i % 3]);
                shown as i64
            })
            .collect();
        assert_eq!(seen.len(), 1);
        // Un vrai changement (saut, pause, nouveau Next) se voit.
        assert_eq!(steady(100.0, 103.2), 103.2);
        assert_eq!(steady(100.0, 98.9), 98.9);
    }
}

pub fn item_key(it: &PlaylistItem) -> String {
    if it.path.is_empty() {
        format!("#{}", it.title)
    } else {
        it.path.clone()
    }
}

impl App {
    fn shortcuts(&mut self, ctx: &egui::Context) {
        let used = self.control_keys(ctx);
        if ctx.wants_keyboard_input() {
            return;
        }
        // Une touche choisie dans la configuration remplace son rôle habituel.
        // Une touche restée enfoncée ne compte qu'une fois : elle viderait la file ligne par ligne.
        let hit = |k: egui::Key| ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Key { key, pressed: true, repeat: false, .. } if *key == k)));
        let free = |k: egui::Key| hit(k) && !used.iter().any(|u| u == k.name());
        let (del, f5) = (free(egui::Key::Delete), free(egui::Key::F5));
        if del && self.view == View::Antenne {
            if let Some(s) = self.sel {
                self.remove_queue_at(s);
            }
        }
        if f5 {
            self.show(View::Songs);
        }
    }

    /// Actions de la playlist et ouverture des modules.
    /// Retire un élément de la file d'antenne en respectant les options de protection des publicités.
    pub fn remove_queue_at(&mut self, at: usize) {
        if self.engine.block || at >= self.db.queue.len() {
            return;
        }
        if crate::windows::is_ad_queue_item(&self.db.queue, at) {
            if self.db.settings.ads_lock_delete {
                self.status = t!("Suppression des publicités bloquée par la configuration").into();
                return;
            }
            if self.db.settings.ads_as_block {
                if let Some((s, e)) = crate::windows::queue_sequence_bounds(&self.db.queue, at) {
                    let order = self.queue_order();
                    let gone = self.db.queue.drain(s..e).collect();
                    self.note_removed(order, gone);
                    self.sel = None;
                    return;
                }
            }
        }
        let order = self.queue_order();
        let removed = self.db.queue.remove(at);
        self.note_removed(order, vec![removed]);
        // Le choix reste sur son objet ; celui qu'on retire laisse la place au suivant.
        self.sel = self.sel.map(|s| s - (s > at) as usize).and_then(|s| self.db.queue.len().checked_sub(1).map(|last| s.min(last)));
    }

    /// Vide la file, en gardant de quoi la rétablir. Rend ce qu'il faut dire.
    pub fn clear_queue(&mut self) -> String {
        if self.queue_locked() {
            return self.status.clone();
        }
        let keep = self.db.settings.ads_lock_delete;
        let ad = |i: &PlaylistItem| keep && (matches!(i.kind, ItemKind::Spot | ItemKind::SequenceMarker) || i.sequence_id.is_some());
        let order = self.queue_order();
        let (stay, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut self.db.queue).into_iter().enumerate().partition(|(_, i)| ad(i));
        let kept = !stay.is_empty();
        self.db.queue = stay.into_iter().map(|(_, i)| i).collect();
        self.note_removed(order, gone.into_iter().map(|(_, i)| i).collect());
        self.sel = None;
        if kept { t!("Playlist vidée (publicités conservées)") } else { t!("Playlist à l'antenne vidée") }.into()
    }

    /// Remet près de leurs voisins les derniers objets retirés de la file. Rappelée, elle remonte aux retraits d'avant.
    pub fn undo_removed(&mut self) {
        if self.w.removed.is_empty() || self.queue_locked() {
            return;
        }
        let Some(back) = self.w.removed.pop() else { return };
        let n = back.items.len();
        back.put_back(&mut self.db.queue);
        self.mend_ads();
        self.sel = None;
        self.status = if n == 1 { t!("Fichier rétabli avec tous ses paramètres").into() } else { tf!("{n} fichier(s) rétabli(s) avec tous leurs paramètres") };
    }

    /// La file est-elle verrouillée par « Bloc » ? L'animateur est prévenu.
    pub fn queue_locked(&mut self) -> bool {
        if self.engine.block {
            self.status = t!("La playlist est verrouillée (« Bloc ») : rien n'a été changé").into();
        }
        self.engine.block
    }

    /// « Envoi vers n. 1 ». Un écran publicitaire traité comme un bloc y va en entier.
    pub fn send_top(&mut self, s: usize) {
        if s >= self.db.queue.len() || self.engine.block {
            return;
        }
        let whole = crate::windows::queue_sequence_bounds(&self.db.queue, s).filter(|_| self.db.settings.ads_as_block);
        let (a, b) = whole.unwrap_or((s, s + 1));
        let next = self.engine.next_place(&self.db.queue);
        // Un objet de l'écran ou de l'agenda commencé change de place dedans ; un autre attend sa fin.
        let to = if a < next { crate::engine::locked_head_len(&self.db.queue).min(a) } else { next };
        self.db.queue[to..b].rotate_right(b - a);
        self.sel = Some(to);
    }

    /// « Traiter chaque séquence publicitaire comme un bloc » : après un geste sur la file, un écran reste d'un seul tenant.
    pub fn mend_ads(&mut self) {
        if !self.db.settings.ads_as_block {
            return;
        }
        let sel = self.sel.and_then(|s| self.db.queue.get(s)).map(|i| i.uid);
        engine::gather_ads(&mut self.db.queue, self.engine.ads_on_air());
        self.sel = sel.and_then(|u| self.db.queue.iter().position(|i| i.uid == u));
    }

    /// Pose un objet dans la file là où l'animateur le demande, sans couper un écran publicitaire ni passer devant ce qui
    /// est verrouillé en tête.
    pub fn put_in_queue(&mut self, at: usize, item: PlaylistItem) {
        let first = if item.lock_first { 0 } else { engine::locked_head_len(&self.db.queue) };
        let at = at.max(first).min(self.db.queue.len());
        self.db.queue.insert(at, item);
        self.sel = Some(at);
        self.mend_running(at);
    }

    /// Déplace une ligne de la file, avec tout son écran publicitaire quand il est traité comme un bloc.
    pub fn move_in_queue(&mut self, from: usize, to: usize) {
        if from >= self.db.queue.len() || self.queue_locked() {
            return;
        }
        let whole = crate::windows::queue_sequence_bounds(&self.db.queue, from).filter(|_| self.db.settings.ads_as_block);
        let (a, b) = whole.unwrap_or((from, from + 1));
        if (a..=b).contains(&to) {
            return;
        }
        let first = if self.db.queue[a].lock_first { 0 } else { engine::locked_head_len(&self.db.queue) };
        let items: Vec<PlaylistItem> = self.db.queue.drain(a..b).collect();
        let to = if to > a { to - (b - a) } else { to }.max(first.min(a)).min(self.db.queue.len());
        self.db.queue.splice(to..to, items);
        self.sel = Some(to);
        self.mend_running(to);
    }

    /// Un objet posé devant la suite d'un écran commencé passe derrière elle, puis les écrans sont remis d'un seul tenant.
    fn mend_running(&mut self, at: usize) {
        if self.db.settings.ads_as_block && self.db.queue.get(at).is_some_and(|i| i.sequence_id.is_none()) {
            let on_air = self.engine.ads_on_air();
            let lead = crate::engine::locked_head_len(&self.db.queue);
            let run = |i: &PlaylistItem| i.sequence_id.is_some() && i.kind != ItemKind::SequenceMarker && i.sequence_id == on_air;
            if at == lead && self.db.queue.get(at + 1).is_some_and(run) {
                let n = self.db.queue[at + 1..].iter().take_while(|i| run(i)).count();
                self.db.queue[at..=at + n].rotate_left(1);
                self.sel = Some(at + n);
            }
        }
        self.mend_ads();
    }

    pub fn bottom_action(&mut self, i: usize) {
        match i {
            0 => {
                if let Some(s) = self.sel {
                    self.send_top(s);
                }
            }
            1 => {
                if let Some(s) = self.sel {
                    self.remove_queue_at(s);
                }
            }
            2 => self.w.carts = true,
            3 => self.w.load_playlist = true,
            4 => {
                if !self.engine.block && !self.db.queue.is_empty() {
                    self.w.confirm_disable = Some(CriticalToggle::ClearQueue);
                }
            }
            5 => self.show(View::Songs),
            6 => self.show(View::Spots),
            7 => self.show(View::Events),
            _ => self.w.generator = true,
        }
    }

    /// Ouvre une fenêtre au démarrage (option --open, utile pour vérifier les écrans).
    pub fn open_window(&mut self, name: &str) {
        // « verrou-songs » : la même fenêtre, tout étant verrouillé.
        if let Some(name) = name.strip_prefix("verrou-") {
            self.open_window(name);
            let l = &mut self.db.settings.lock;
            l.enabled = true;
            for p in [&mut l.songs, &mut l.jingles, &mut l.playlists, &mut l.ads, &mut l.news, &mut l.events, &mut l.streams, &mut l.recordings] {
                p.set_all(false);
            }
            return;
        }
        match name {
            "songs" => self.show(View::Songs),
            // Titres et fichiers japonais, dans la base et à l'antenne.
            "songsja" | "airja" | "propsja" => {
                let names = [("宇多田ヒカル", "桜流し"), ("東京事変", "群青日和（ライブ）"), ("ＡＢＣ１２３", "ｶﾞﾝﾀﾞﾑのテーマ"), ("サカナクション", "新宝島 - 2015 Remaster"), ("髙橋真梨子", "はがゆい唇")];
                for (s, (a, t)) in self.db.songs.iter_mut().zip(names.into_iter().cycle()).take(12) {
                    (s.artist, s.title, s.path) = (a.into(), t.into(), format!("D:\\音楽\\{a} - {t}.mp3"));
                }
                let new: Vec<_> = self.db.songs.iter().take(5).enumerate().map(|(i, s)| crate::model::PlaylistItem::from_song(s, u64::MAX - i as u64)).collect();
                self.db.queue.splice(1.min(self.db.queue.len())..1.min(self.db.queue.len()), new);
                self.engine.set_mode(crate::engine::Mode::Manual);
                if name != "airja" {
                    self.show(View::Songs);
                    self.w.lib.letter = Some('#');
                }
                if name == "propsja" {
                    self.w.lib.letter = None;
                    self.open_window("props");
                }
            }
            // Chansons en rouge pour la playlist ouverte, et dans l'onglet Recherche de la page à l'antenne.
            "songsedit" => {
                self.open_window("playlist");
                self.show(View::Songs);
            }
            "search" => {
                self.right_tab = RightTab::Recherche;
                self.db.settings.info_collapsed = false;
                self.search = "an".into();
            }
            // Un ajout avec des nouveautés, et des doublons pour « dupes ».
            "newsongs" | "dupes" => {
                self.show(View::Songs);
                let now = crate::ntp::now().timestamp();
                let mut v: Vec<Song> = [("Clara Luciani", "Respire encore"), ("Zaho de Sagazan", "La symphonie des éclairs"), ("Stromae", "Ma meilleure ennemie")]
                    .map(|(a, t)| Song { artist: a.into(), title: t.into(), year: 2024, duration: 201.0, added: now, path: format!("D:\\Nouveautés\\{a} - {t}.mp3"), ..Default::default() })
                    .into();
                if name == "dupes" {
                    v.extend(self.db.songs.iter().take(5).map(|s| Song { title: s.title.to_uppercase(), path: format!("D:\\Nouveautés\\{} - {}.mp3", s.artist, s.title), ..s.clone() }));
                    if let Some(s) = v.last_mut() {
                        s.artist += " feat. Quelqu'un";
                    }
                }
                self.receive_songs(v.into_iter().map(|song| crate::dupes::Found { song, tags: Default::default() }).collect());
            }
            "jingles" | "jingle" | "jinglesheet" => {
                self.show(View::Jingles);
                if self.db.jingles.is_empty() {
                    let j = |i: u64| Jingle { id: 9_100_000 + i, title: format!("Jingle {i}"), family: "Sweeper".into(), group: "Matin".into(), duration: 6.0, months: (0..12).map(|m| m != i as usize).collect(), ..Default::default() };
                    self.db.jingles.extend((0..6).map(j));
                }
                self.w.jingle.batch_when.on = [true; 3];
                self.w.jingle.batch_when.months[11] = false;
                let n = if name == "jingles" { 3 } else { 1 };
                self.w.jingle.selected_ids = self.db.jingles.iter().take(n).map(|j| j.id).collect();
                self.w.jingle.selected = self.db.jingles.first().map(|j| j.id);
                if name == "jinglesheet" {
                    self.w.props = self.db.jingles.first().map(crate::editors::PropsState::new_jingle);
                }
            }
            // Un modèle à élaborer pour les mardis et mercredis des deux semaines à venir.
            "batch" => {
                let slot = PlaylistItem { title: t!("Chanson aléatoire").into(), marks: Marks { end: 180.0, ..Default::default() }, rule: Some(Default::default()), ..Default::default() };
                let id = self.db.new_id();
                self.db.playlists.push(SavedPlaylist { id, title: "Matinale".into(), kind: PlaylistKind::Template, items: vec![slot; 6], ..Default::default() });
                self.show(View::Playlists);
                self.w.ple.list_tab = 1;
                self.open_playlist(id);
                let day = |n| (crate::ntp::now().date_naive() + chrono::Duration::days(n)).format("%Y-%m-%d").to_string();
                self.w.ple.batch = crate::batch::Batch { start_date: day(1), end_date: day(14), days: (0..7).map(|d| d == 1 || d == 2).collect(), start_sec: 8 * 3600 };
            }
            // Une liste élaborée puis complétée à la main, à désélaborer.
            "drawn" => {
                self.open_window("playlist");
                for (i, it) in self.w.ple.edit.items.iter_mut().filter(|i| i.kind == ItemKind::Song).enumerate() {
                    it.rule = (i % 2 == 0).then(|| crate::model::RandomRule { year_from: 1980, ..Default::default() });
                }
            }
            // Trois playlists sélectionnées dans la liste, la première ouverte.
            "plemulti" => {
                for title in ["Matinale", "Midi", "Soirée", "Nuit"] {
                    let id = self.db.new_id();
                    self.db.playlists.push(SavedPlaylist { id, title: title.into(), ..Default::default() });
                }
                self.show(View::Playlists);
                let ids: Vec<u64> = self.db.playlists.iter().filter(|p| p.kind == crate::model::PlaylistKind::Scheduled).map(|p| p.id).collect();
                self.open_playlist(ids[0]);
                let m = &mut self.w.ple.marked;
                m.follow(Some(ids[0]), &ids);
                m.click(&ids, ids[2], false, true);
            }
            // Corbeille : trois playlists expirées, que le passage du jour y met.
            "bin" => {
                let day = |n| (crate::ntp::now().date_naive() - chrono::Duration::days(n)).format("%Y-%m-%d").to_string();
                for (n, title) in [(1, "Matinale"), (2, "Soirée"), (3, "Week-end")] {
                    let id = self.db.new_id();
                    self.db.playlists.push(SavedPlaylist { id, title: title.into(), start_minute: 480 * n as u32 % 1440, start_date: day(n), ..Default::default() });
                }
                self.w.ple.binned = None;
                self.db.settings.bin_days = 30;
                self.show(View::Playlists);
                self.w.ple.list_tab = 3;
            }
            "streams" => self.sample_streams(),
            "streamqueue" => {
                self.sample_streams();
                self.show(View::Antenne);
            }
            "props" => {
                if let Some(id) = self.db.songs.first().map(|s| s.id) {
                    self.open_song_props(id);
                }
            }
            "recorder" => self.w.recorder = true,
            "recmix" => self.open_rec_mix(1, false),
            "mixedit" => self.open_mix_editor(1),
            // Fermeture avec une playlist modifiée.
            "quit" => {
                self.open_window("playlist");
                self.w.ple.edit.title += " bis";
                self.confirm_close = true;
            }
            "mixrec" => {
                self.open_mix_editor(1);
                if let Some(m) = self.w.mix_editor.take() {
                    self.record_in_mix(m, crate::mix_editor::RecAsk { at: 1, from: None });
                }
            }
            "playlist" => {
                if let Some(id) = self.db.playlists.first().map(|p| p.id) {
                    self.open_playlist(id);
                }
                self.w.ple.list_days = [false, true, false, false, false, true, false];
                self.show(View::Playlists);
            }
            "spots" => {
                self.show(View::Spots);
                self.w.spot.sel_seq = self.db.sequences.first().map(|s| s.id);
            }
            "news" | "newsfind" | "newsdress" | "picknews" | "eventnews" => {
                self.sample_news();
                self.show(View::News);
                self.w.news.dress = name == "newsdress";
                if name == "newsfind" {
                    self.w.news.search = "e42".into();
                    self.w.news.story = None;
                    self.w.news.sel = Some(9_200_003);
                }
                if name == "picknews" {
                    self.show(View::Playlists);
                    self.w.pick_news = Some((0, true));
                } else if name == "eventnews" {
                    self.db.events = vec![Event { id: 9_100_000, name: "Agenda".into(), time: 12 * 3600, action: EventAction::LoadNews(9_200_001), ..Default::default() }];
                    self.w.ev.sel = Some(9_100_000);
                    self.show(View::Events);
                }
            }
            "events" | "eventsfind" => {
                if name == "eventsfind" {
                    self.w.ev.search = "concert".into();
                }
                self.show(View::Events);
                let list = [("Agenda Culturel", "Expositions", 9), ("Agenda Culturel", "Concerts", 12), ("Agenda Culturel", "Théâtre", 15), ("Agenda Culturel", "Pas d'agenda", 18), ("Flash infos", "", 8)];
                for (i, (name, comment, h)) in list.into_iter().enumerate() {
                    let action = match i {
                        3 => EventAction::Nothing,
                        4 => EventAction::PlayFile("flash.mp3".into()),
                        _ => EventAction::LoadTemplate { id: 0, insert: QueueInsert::Front },
                    };
                    self.db.events.push(Event { id: 9_100_000 + i as u64, name: name.into(), comment: comment.into(), time: h * 3600, alternate: i < 4, action, ..Default::default() });
                }
                self.w.ev.sel = self.db.events.first().map(|e| e.id);
            }
            "eventfile" => {
                self.show(View::Events);
                let what = crate::tags::Dated { path: format!("{}{}tophoraire_{{HH}}h.wav", std::env::var("RTONE_SONS").unwrap_or_default(), std::path::MAIN_SEPARATOR), ..Default::default() };
                self.db.events = vec![Event { id: 9_100_000, name: "Top horaire".into(), hourly: true, action: EventAction::DatedFile(what), ..Default::default() }];
                self.w.ev.sel = Some(9_100_000);
            }
            "config" => self.open_config(CfgPage::General),
            "remote" => self.open_config(CfgPage::Remote),
            "encoders" => {
                self.open_config(CfgPage::Encoders);
            }
            "audiencecfg" => self.open_config(CfgPage::Audience),
            "quotas" | "quotasdef" => {
                self.sample_quotas(name == "quotasdef");
                self.open_config(CfgPage::Quotas);
            }
            "audience" | "audienceday" | "audiencehours" | "audiencesongs" => self.sample_audience(name),
            "pige" => {
                self.open_config(CfgPage::Pige);
            }
            "mix" => {
                self.open_config(CfgPage::Mixages);
            }
            "insert" => self.w.insert_at = Some(0),
            "voicetrack" => self.sample_voice(ItemKind::VoiceTrack),
            "voiceintro" => self.sample_voice(ItemKind::VoiceIntro),
            "plesearch" | "pleair" => {
                self.sample_nested();
                self.show(View::Playlists);
                if name == "pleair" {
                    self.w.ple.confirm_air = Some(SavedPlaylist { nonstop: true, ..self.w.ple.edit.clone() });
                } else {
                    self.w.ple.search = "aleatoire".into();
                    self.w.ple.sel = Some(2);
                }
            }
            "nested" | "picktemplate" => {
                self.sample_nested();
                let loops = SavedPlaylist { id: 9_000_003, title: "Nuit en continu".into(), nonstop: true, ..Default::default() };
                self.db.playlists.push(loops);
                self.show(View::Playlists);
                self.w.pick_template = (name == "picktemplate").then_some((1, true));
            }
            "generator" => self.w.generator = true,
            "objects" => {
                self.show(View::Spots);
                (self.w.spot.tab, self.w.spot.all_spots) = (1, true);
                self.w.spot.sel_spot = self.db.spots.first().map(|s| s.id);
            }
            // Contenu d'une plage, dans l'onglet Objets et dans « Insérer une publicité ».
            "adcontent" | "pickseq" => {
                let today = crate::ntp::now().format("%Y-%m-%d").to_string();
                let ids: Vec<u64> = self.db.spots.iter().map(|s| s.id).collect();
                if let Some(q) = self.db.sequences.iter_mut().find(|s| s.spot_ids.len() > 1) {
                    self.w.spot.sel_seq = Some(q.id);
                    let extra = ids.iter().find(|id| !q.spot_ids.contains(id)).copied();
                    self.db.spot_plan.extend(extra.map(|spot_id| Placement { date: today, seq_id: q.id, spot_id }));
                }
                let jingle = |t: &str, end| PlaylistItem { kind: ItemKind::Jingle, title: t.into(), marks: Marks { end, ..Default::default() }, ..Default::default() };
                self.db.ad_packaging.before = vec![jingle("Jingle pub", 6.0)];
                self.db.ad_packaging.after = vec![jingle("Jingle fin pub", 4.0)];
                if name == "pickseq" {
                    self.w.pick_seq_sel = self.w.spot.sel_seq;
                    self.w.pick_seq = Some((1, false));
                } else {
                    self.show(View::Spots);
                    self.w.spot.tab = 1;
                }
            }
            "multiseq" | "multispot" => {
                self.show(View::Spots);
                if name == "multiseq" {
                    self.w.spot.sel_seq = self.db.sequences.first().map(|s| s.id);
                    self.w.spot.multi.seqs = self.db.sequences.iter().take(8).map(|s| s.id).collect();
                } else {
                    self.w.spot.tab = 2;
                    self.w.spot.sel_client = self.db.clients.first().map(|c| c.id);
                    self.w.spot.sel_spot = self.db.spots.first().map(|s| s.id);
                    self.w.spot.multi.spots = self.db.spots.iter().take(2).map(|s| s.id).collect();
                }
            }
            "clients" | "clientplan" | "clientcard" | "clientdel" => {
                self.w.spot.plan.page = if name == "clientcard" { 2 } else { (name == "clientplan") as usize };
                self.show(View::Spots);
                self.w.spot.tab = 2;
                let with_files = self.db.clients.iter().find(|c| self.db.spots.iter().any(|s| s.client_id == c.id));
                self.w.spot.sel_client = with_files.or(self.db.clients.first()).map(|c| c.id);
                if name == "clientdel" {
                    self.w.spot.plan.confirm = self.w.spot.sel_client;
                }
            }
            "planning" => {
                self.show(View::Spots);
                self.w.spot.tab = 3;
            }
            "report" => {
                self.show(View::Spots);
                self.w.spot.tab = 4;
                self.sample_report();
            }
            "bulk" => {
                self.show(View::Songs);
                self.w.lib.bulk = true;
                self.w.lib.bulk_when.on = [true; 3];
            }
            "audio" => self.open_config(CfgPage::Audio),
            "daypart" => self.open_config(CfgPage::Music),
            "rotation" => self.open_config(CfgPage::Rotation),
            "lists" => self.open_config(CfgPage::Listes),
            "backup" => self.open_config(CfgPage::Sauvegarde),
            "export" | "import1" | "import2" => self.sample_restore(name),
            "folders" => self.open_config(CfgPage::Dossiers),
            "webcast" => self.open_config(CfgPage::Webcast),
            "encstate" | "encodercfg" => {
                use crate::source::{Link, State};
                use crate::streaming::{EncoderCfg, ServerKind};
                let ic = EncoderCfg { host: "radio.exemple.fr".into(), port: 8005, mount: "/".into(), password: "x".into(), ..Default::default() };
                let two = EncoderCfg { host: "stream.exemple.fr".into(), kind: ServerKind::Shoutcast2, password: "x".into(), ..Default::default() };
                self.db.webcast.encoders = vec![ic.clone(), two.clone()];
                let wc = self.db.webcast.clone();
                let ok = Link::sample(State::Connected, tf!("Connecté au serveur {dest}{note}", dest = "radio.exemple.fr:8005/", note = ""));
                let why = t!("mot de passe ou Stream ID refusé");
                let secs = 42;
                let bad = Link::sample(State::Failed, tf!("Non connecté : {why}. Nouvel essai dans {secs} s"));
                self.encoders = vec![Some(crate::streaming::EncoderRun::sample(&ic, &wc, ok)), Some(crate::streaming::EncoderRun::sample(&two, &wc, bad))];
                self.db.webcast.encoders[1].password = "y".into();
                if name == "encodercfg" {
                    self.open_config(CfgPage::Encoders);
                    self.w.enc_sel = 1;
                }
            }
            "ftp" => self.open_config(CfgPage::Ftp),
            "downloads" => {
                self.show(View::Downloads);
                if self.db.scheduled_downloads.is_empty() {
                    let id = self.db.new_id();
                    self.db.scheduled_downloads.push(crate::download::ScheduledDownload { id, url: "https://site.fr/emission.mp3".into(), ..Default::default() });
                }
                self.w.download_sel = self.db.scheduled_downloads.first().map(|d| d.id);
            }
            "schedrec" => {
                self.show(View::ScheduledRec);
                if self.db.scheduled_recordings.is_empty() {
                    let mut r = ScheduledRecording { id: self.db.new_id(), name: "Matinale".into(), ..Default::default() };
                    self.db.scheduled_recordings.push(r.clone());
                    r.end_time += 1800;
                    self.w.sched_rec.drafts.note(&self.db.scheduled_recordings, &[r]);
                }
                self.w.sched_rec.sel = self.db.scheduled_recordings.first().map(|r| r.id);
            }
            "monitor" => self.open_config(CfgPage::Monitor),
            "silence" => self.open_config(CfgPage::Silence),
            "stretchcfg" => self.open_config(CfgPage::Stretch),
            "stretch" | "stretchev" => self.sample_stretch(name == "stretchev"),
            "missed" | "missedall" => self.sample_missed(name == "missedall"),
            "vst" => self.open_config(CfgPage::Dsp),
            "keys" => self.open_config(CfgPage::Raccourcis),
            "modify" => self.w.modify_at = Some(1),
            "item" => self.w.item_props = self.db.queue.get(1).map(|i| i.uid),
            "carts" => self.sample_carts(false),
            "cartedit" => self.sample_carts(true),
            "action" => self.open_actions(1, false),
            // `RTONE_CSV` : export MB Studio à montrer dans la fenêtre d'import.
            "mbimport" => {
                self.show(View::Songs);
                if let Some(p) = std::env::var_os("RTONE_CSV").map(PathBuf::from) {
                    let list = std::fs::read(&p).map_err(|e| e.to_string()).and_then(|b| crate::csv_io::parse_mb_studio_csv(&b, 2.0, ""));
                    self.w.lib.csv_import = list.ok().map(|l| crate::editors::CsvImportDialog::mb_studio(&p, l));
                }
            }
            // `RTONE_CSV` : base d'un autre logiciel ; `RTONE_AUDIO` : dossier des fichiers audio.
            "otherimport" => {
                self.show(View::Songs);
                if let Some(p) = std::env::var_os("RTONE_CSV").map(PathBuf::from) {
                    let found = crate::other_db::read(&[p.clone()], 2.0);
                    self.w.lib.csv_import = found.ok().map(|f| crate::editors::CsvImportDialog::other(p.to_string_lossy().to_string(), f));
                    if let Some(d) = self.w.lib.csv_import.as_mut() {
                        d.base_folder = std::env::var("RTONE_AUDIO").unwrap_or_default();
                    }
                }
            }
            "colors" => {
                self.sample_colors();
                self.open_config(CfgPage::Couleurs);
            }
            "colorqueue" => {
                self.sample_colors();
                self.sel = Some(1);
            }
            "colorple" => {
                self.sample_colors();
                self.open_window("playlist");
            }
            "newaction" => self.new_action(1, false),
            "recaction" => self.sample_rec_action(),
            "actionlist" => self.sample_actions(),
            "randomfile" => self.sample_files(0),
            "datedfile" => self.sample_files(1),
            "chosenfiles" => self.sample_files(2),
            "actionsets" => {
                self.sample_sets();
                self.open_config(CfgPage::Actions);
            }
            "notices" => self.act.sample(),
            "netdown" => {
                self.net.sample();
                self.enc_watch.retry.insert(0, (Instant::now(), t!("ffmpeg introuvable : indiquez où il est dans Configuration > Encodeurs").into()));
            }
            "randsong" => {
                let rule = RandomRule { styles: vec!["Pop".into()], year_from: 1980, year_to: 1989, years: vec![(2000, 2009)], bpm_min: 95.0, bpm_max: 118.0, ..Default::default() };
                self.w.rand_song = Some((0, false, rule));
            }
            "randsongs" => {
                self.sample_nested();
                self.w.rand_song_edit = vec![0, 2];
                self.w.rand_song = Some((0, true, RandomRule { styles: vec!["Pop".into()], ..Default::default() }));
                self.show(View::Playlists);
            }
            "randjingle" | "randjingles" => {
                let label = |i: u64, l: &[&str]| l[i as usize % l.len()].to_string();
                self.db.jingles.extend((0..40).map(|i| Jingle { id: 9_100_000 + i, family: label(i, &["Sweeper", "Top horaire", "Tapis"]), group: label(i, &["Matin", "Après-midi", "Soir", "Week-end"]), ..Default::default() }));
                self.w.rand_jingle_edit = if name == "randjingles" { vec![0, 1] } else { vec![] };
                self.w.rand_jingle = Some((0, false, RandomRule::jingles(vec!["Sweeper".into()], vec!["Matin".into(), "Soir".into()])));
            }
            "ai" | "aicfg" | "aiprompts" => self.sample_ai(name),
            "delay" => self.w.delay = Some((0, false, 0.0)),
            "eventrun" => {
                let id = self.db.new_id();
                let run = vec![Command::Forcing { what: crate::command::Forced::Both, on: false }, Command::WebTitle("La Matinale".into())];
                self.db.events.push(Event { id, name: "Début de l'émission".into(), enabled: true, time: 57_600, action: EventAction::Run(run), ..Default::default() });
                (self.w.ev.sel, self.w.ev.list_of) = (Some(id), Some(id));
                self.w.ev.list.open = Some(0);
                (self.db.settings.force_events, self.db.settings.force_ads) = (false, false);
                self.show(View::Events);
            }
            "adscfg" => self.open_config(CfgPage::Publicite),
            "swapmenu" | "swapspot" | "swapdelay" => {
                for (k, kind) in [ItemKind::File, ItemKind::Spot, ItemKind::Delay].into_iter().enumerate() {
                    let uid = self.db.new_id();
                    self.db.queue.insert(k, PlaylistItem { uid, kind, title: format!("{kind:?}"), marks: Marks { end: 12.0, ..Default::default() }, ..Default::default() });
                }
                match name {
                    "swapmenu" => self.w.modify_at = Some(0),
                    "swapspot" => self.swap_at(1, false),
                    _ => self.swap_at(2, false),
                }
                (self.db.settings.force_events, self.db.settings.force_ads) = (false, false);
            }
            "recpause" => {
                let id = self.db.new_id();
                self.db.scheduled_recordings.push(ScheduledRecording { id, name: "Matinale".into(), pause_ads: true, ..Default::default() });
                self.named_recs.push(ScheduledRecording { id: id + 1, name: "Débat".into(), ..Default::default() });
                for i in [id, id + 1] {
                    self.sched_recs.push(crate::streaming::ScheduledRecRun::sample(i));
                }
                self.sched_recs[0].pause(true);
                self.show(View::ScheduledRec);
                self.w.sched_rec.sel = Some(id);
            }
            "nosignal" => {
                let id = self.db.new_id();
                self.db.scheduled_recordings.push(ScheduledRecording { id, name: "Matinale".into(), ..Default::default() });
                self.sched_recs.push(crate::streaming::ScheduledRecRun::sample(id));
            }
            "stopaction" => {
                if let Some(it) = self.db.queue.get_mut(1) {
                    it.on_start = vec![Command::StartRec(RecRef { name: t!("Matinale").into(), ..Default::default() })];
                    it.on_end = vec![Command::Refrain(false)];
                }
                self.open_actions(1, false);
                self.tick_stop_rec();
            }
            "load" | "loadmodels" => {
                self.sample_nested();
                let loops = SavedPlaylist { id: 9_000_003, title: "Nuit en continu".into(), nonstop: true, items: self.w.ple.edit.items.clone(), ..Default::default() };
                self.db.playlists.push(loops);
                self.w.load_playlist = true;
                self.w.load_models = name == "loadmodels";
            }
            _ => {}
        }
    }

    pub fn item_from_history(&mut self, h: &LogEntry) -> PlaylistItem {
        let uid = self.db.new_id();
        // 1. Correspondance exacte par song_id
        if let Some(sid) = h.song_id {
            if let Some(s) = self.db.song(sid).cloned() {
                return PlaylistItem::from_song(&s, uid);
            }
        }
        // 2. Correspondance exacte par chemin de fichier
        if !h.path.is_empty() {
            if let Some(s) = self.db.songs.iter().find(|s| s.path.eq_ignore_ascii_case(&h.path)).cloned() {
                return PlaylistItem::from_song(&s, uid);
            }
            if let Some(j) = self.db.jingles.iter().find(|j| j.path.eq_ignore_ascii_case(&h.path)).cloned() {
                return PlaylistItem {
                    uid,
                    kind: ItemKind::Jingle,
                    title: j.title,
                    path: j.path,
                    marks: j.marks,
                    fade_out: j.fade_out,
                    volume: j.volume,
                    note: j.group,
                    lufs: j.lufs,
                    peak: j.peak,
                    ..Default::default()
                };
            }
        }
        if let Some(s) = self.db.ext_streams.iter().find(|s| h.kind == ItemKind::Stream && s.url == h.path) {
            return s.item(uid);
        }
        // 3. Secours pour les anciennes entrées d'historique sans song_id / path
        let hl = h.title.to_lowercase();
        if let Some(s) = self.db.songs.iter().find(|s| {
            let full = format!("{} - {}", s.file_name(), s.display()).to_lowercase();
            let disp = s.display().to_lowercase();
            let art_tit = (!s.artist.is_empty() && !s.title.is_empty())
                && hl.contains(&s.artist.to_lowercase())
                && hl.contains(&s.title.to_lowercase());
            full == hl || disp == hl || art_tit
        }).cloned() {
            return PlaylistItem::from_song(&s, uid);
        }
        if let Some(j) = self.db.jingles.iter().find(|j| {
            !j.title.is_empty() && (j.title.eq_ignore_ascii_case(&h.title) || hl.contains(&j.title.to_lowercase()))
        }).cloned() {
            return PlaylistItem {
                uid,
                kind: ItemKind::Jingle,
                title: j.title,
                path: j.path,
                marks: j.marks,
                fade_out: j.fade_out,
                volume: j.volume,
                note: j.group,
                lufs: j.lufs,
                peak: j.peak,
                ..Default::default()
            };
        }
        let d = if !h.path.is_empty() { crate::audio::quick_duration(&h.path).unwrap_or(0.0) } else { 0.0 };
        PlaylistItem {
            uid,
            kind: h.kind,
            title: h.title.clone(),
            path: h.path.clone(),
            marks: Marks { end: d, ..Default::default() },
            ..Default::default()
        }
    }

    pub fn open_song_props(&mut self, id: u64) {
        if let Some(s) = self.db.song(id).cloned() {
            self.w.props = Some(PropsState::new(s));
        }
    }

    /// Ouvre les propriétés et lance aussitôt l'écoute, depuis le point de début.
    pub fn preview_song(&mut self, id: u64) {
        self.open_song_props(id);
        if let Some(ps) = self.w.props.as_mut().filter(|ps| !ps.is_jingle && ps.song.id == id) {
            ps.preview.play(&self.monitor, &ps.song.path, ps.song.marks.start);
        }
    }
}

pub fn mode_label(m: Mode) -> &'static str {
    match m {
        Mode::Manual => t!("Manuel"),
        Mode::Automatic => t!("AUTOMATIQUE"),
    }
}

pub fn is_audio(p: &std::path::Path) -> bool {
    matches!(
        p.extension().map(|e| e.to_string_lossy().to_lowercase()).as_deref(),
        Some("mp3") | Some("wav") | Some("flac") | Some("ogg") | Some("m4a") | Some("aac") | Some("mp4")
    )
}

/// Nom d'un enregistrement dans une alerte. `named` : lancé par une action sous un simple nom, sans fiche.
fn rec_label(name: &str, named: bool) -> String {
    match (name.is_empty(), named) {
        (true, true) => t!("Enregistreur").into(),
        (true, false) => t!("Enregistrement programmé").into(),
        (false, true) => tf!("Enregistreur « {} »", name),
        (false, false) => tf!("Enregistrement programmé « {} »", name),
    }
}

#[test]
fn alerte_sans_signal_nomme_l_enregistrement() {
    assert_eq!(rec_label("Matinale", false), "Enregistrement programmé « Matinale »");
    assert_eq!(rec_label("Matinale", true), "Enregistreur « Matinale »");
    assert_eq!(rec_label("", false), "Enregistrement programmé");
}
