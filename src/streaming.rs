//! Webcast : encodeurs (serveur interne, Shoutcast, Icecast), pige (enregistrement légal continu)
//! et sortie pré-écoute du signal final. Tous reçoivent le son du bus webcast (`bus.rs`), traité
//! ou non par le VST, puis l'encodent :
//! WAV directement, les autres formats via ffmpeg (comme l'original qui livre ffmpeg.exe).

use crate::guard::Whole;
use crate::bus::{live_pair, Bus, SubHandle, INTERNAL};
pub use crate::ffmpeg::{encoder_cmd, ffmpeg_cmd, ffmpeg_ok, find_ffmpeg, resolve_ffmpeg};
use crate::ffmpeg::Codecs;
use crate::model::RecQuality;
use crate::ftp::{Ftp, Kind, Pending};
use crate::source::{Cut, Dest, Job, Link, State};
use rodio::cpal;
use rodio::cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerKind {
    Internal,
    Shoutcast,
    Shoutcast2,
    Icecast,
}

impl ServerKind {
    pub const ALL: [ServerKind; 4] = [ServerKind::Internal, ServerKind::Shoutcast, ServerKind::Shoutcast2, ServerKind::Icecast];
    pub fn label(&self) -> &'static str {
        match self {
            ServerKind::Internal => t!("Serveur interne"),
            ServerKind::Shoutcast => "Shoutcast",
            ServerKind::Shoutcast2 => "Shoutcast 2",
            ServerKind::Icecast => "Icecast",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Codec {
    Mp3,
    OggVorbis,
    Opus,
    Aac,
    Flac,
    Wav,
}

impl Codec {
    pub const ALL: [Codec; 6] = [Codec::Mp3, Codec::OggVorbis, Codec::Opus, Codec::Aac, Codec::Flac, Codec::Wav];
    pub fn label(&self) -> &'static str {
        match self {
            Codec::Mp3 => "MP3",
            Codec::OggVorbis => "OGG Vorbis",
            Codec::Opus => "Opus",
            Codec::Aac => "AAC",
            Codec::Flac => "FLAC",
            Codec::Wav => "WAV",
        }
    }
    pub fn ext(&self) -> &'static str {
        match self {
            Codec::Mp3 => "mp3",
            Codec::OggVorbis => "ogg",
            Codec::Opus => "opus",
            Codec::Aac => "aac",
            Codec::Flac => "flac",
            Codec::Wav => "wav",
        }
    }
    pub fn lossless(&self) -> bool {
        matches!(self, Codec::Flac | Codec::Wav)
    }
    pub(crate) fn content_type(&self) -> &'static str {
        match self {
            Codec::Mp3 => "audio/mpeg",
            Codec::OggVorbis | Codec::Opus | Codec::Flac => "application/ogg",
            Codec::Aac => "audio/aac",
            Codec::Wav => "audio/wav",
        }
    }
    /// Nom de son encodeur dans ffmpeg.
    pub fn encoder(&self) -> String {
        self.ffmpeg_args(0, false)[1].clone()
    }
    /// arguments ffmpeg (codec + conteneur)
    fn ffmpeg_args(&self, bitrate: u32, for_stream: bool) -> Vec<String> {
        let br = format!("{}k", bitrate);
        let v: Vec<&str> = match self {
            Codec::Mp3 => vec!["-c:a", "libmp3lame", "-b:a", &br, "-f", "mp3"],
            Codec::OggVorbis => vec!["-c:a", "libvorbis", "-b:a", &br, "-f", "ogg"],
            Codec::Opus => vec!["-c:a", "libopus", "-b:a", &br, "-f", "ogg"],
            Codec::Aac => vec!["-c:a", "aac", "-b:a", &br, "-f", "adts"],
            Codec::Flac => {
                if for_stream {
                    vec!["-c:a", "flac", "-f", "ogg"]
                } else {
                    vec!["-c:a", "flac", "-f", "flac"]
                }
            }
            Codec::Wav => vec!["-c:a", "pcm_s16le", "-f", "wav"],
        };
        v.into_iter().map(String::from).collect()
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct EncoderCfg {
    pub enabled: bool,
    pub kind: ServerKind,
    pub codec: Codec,
    pub bitrate: u32,
    pub mono: bool,
    pub host: String,
    pub port: u16,
    pub mount: String,
    pub username: String,
    pub password: String,
    pub admin_user: String,
    pub admin_password: String,
    pub stream_id: u32,
    pub https: bool,
    /// Serveur (« adresse:port ») dont le certificat non reconnu a été accepté ; vide : aucun. `None` : réglage d'une
    /// version d'avant, qui les acceptait tous ; il continue de marcher, et la page de l'encodeur propose de choisir.
    #[serde(default = "Option::default")]
    pub trusted: Option<String>,
    pub level: u8,
    /// Appliquer le traitement VST (MasterMe / Stereo Tools) à cet encodeur.
    pub apply_dsp: bool,
    /// Page où lire le nombre d'auditeurs ; vide : celle du serveur de l'encodeur.
    pub stats_url: String,
}

impl Default for EncoderCfg {
    fn default() -> Self {
        EncoderCfg {
            enabled: false,
            kind: ServerKind::Icecast,
            codec: Codec::Mp3,
            bitrate: 128,
            mono: false,
            host: String::new(),
            port: 8000,
            mount: "/live".into(),
            username: String::new(),
            password: String::new(),
            admin_user: String::new(),
            admin_password: String::new(),
            stream_id: 1,
            https: false,
            trusted: Some(String::new()),
            level: 100,
            apply_dsp: true,
            stats_url: String::new(),
        }
    }
}

impl EncoderCfg {
    pub fn profile(&self) -> String {
        if self.codec.lossless() {
            format!("{}{}", self.codec.label(), if self.mono { t!(" Mono") } else { "" })
        } else {
            format!("{} {}k{}", self.codec.label(), self.bitrate, if self.mono { t!(" Mono") } else { "" })
        }
    }
    /// Ce serveur-ci, pour retenir qu'on accepte son certificat.
    pub fn cert_key(&self) -> String {
        format!("{}:{}", crate::source::clean_host(&self.host).to_lowercase(), self.port)
    }
    /// Accepte-t-on ce serveur sans certificat reconnu ?
    pub fn any_cert(&self) -> bool {
        self.trusted.as_ref().is_none_or(|t| !t.is_empty() && *t == self.cert_key())
    }
    pub fn server(&self) -> String {
        match self.kind {
            ServerKind::Internal => format!(":{}", self.port),
            _ => format!("{}:{}{}", self.host, self.port, if self.kind == ServerKind::Icecast { self.mount.as_str() } else { "" }),
        }
    }
    /// Nom d'utilisateur source Icecast (« source » par défaut si vide).
    pub fn source_user(&self) -> &str {
        let u = self.username.trim();
        if u.is_empty() { "source" } else { u }
    }
    /// Nom d'utilisateur administrateur Icecast (« admin » par défaut si vide).
    pub fn admin_username(&self) -> &str {
        let u = self.admin_user.trim();
        if u.is_empty() { "admin" } else { u }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct LoggerCfg {
    pub enabled: bool,
    pub codec: Codec,
    pub bitrate: u32,
    pub mono: bool,
    pub folder: String,
    /// Fermer fichier après (heures)
    pub split_hours: u32,
    /// Conserver pendant (jours)
    pub keep_days: u32,
    /// Appliquer le traitement VST à la pige.
    pub apply_dsp: bool,
}

impl Default for LoggerCfg {
    fn default() -> Self {
        LoggerCfg {
            enabled: false,
            codec: Codec::Opus,
            bitrate: 32,
            mono: true,
            folder: crate::model::data_dir().join("Pige").to_string_lossy().to_string(),
            split_hours: 1,
            keep_days: 90,
            apply_dsp: false,
        }
    }
}

impl LoggerCfg {
    pub fn quality(&self) -> RecQuality {
        RecQuality { codec: self.codec, bitrate: self.bitrate, mono: self.mono }
    }
    /// Les mêmes réglages, dans la qualité demandée s'il y en a une.
    pub fn with(&self, q: Option<RecQuality>) -> LoggerCfg {
        let q = q.unwrap_or_else(|| self.quality());
        LoggerCfg { codec: q.codec, bitrate: q.bitrate, mono: q.mono, ..self.clone() }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct WebcastCfg {
    /// Carte d'acquisition webcast : la source des encodeurs, de la pige et de la pré-écoute.
    pub capture_device: String,
    pub monitor_output_device: String,
    /// Gabarit du titrage envoyé aux encodeurs (balises `%artist%`, `%title%`, `%playlist%`, `%date%`, etc.)
    pub metadata_template: String,
    pub name: String,
    pub description: String,
    pub genre: String,
    pub homepage: String,
    pub ffmpeg: String,
    pub encoders: Vec<EncoderCfg>,
    pub logger: LoggerCfg,
    pub dsp: crate::dsp::DspCfg,
}

impl Default for WebcastCfg {
    fn default() -> Self {
        let internal = EncoderCfg { kind: ServerKind::Internal, port: 8090, ..Default::default() };
        let sc = EncoderCfg { kind: ServerKind::Shoutcast, bitrate: 32, mono: true, ..Default::default() };
        let ic = EncoderCfg { kind: ServerKind::Icecast, bitrate: 48, mono: true, ..Default::default() };
        let ogg = EncoderCfg { kind: ServerKind::Icecast, codec: Codec::OggVorbis, bitrate: 96, mount: "/live.ogg".into(), ..Default::default() };
        WebcastCfg {
            capture_device: INTERNAL.into(),
            monitor_output_device: String::new(),
            metadata_template: "%artist% - %title%".into(),
            name: "RT One".into(),
            description: "RT One".into(),
            genre: "Pop".into(),
            homepage: "https://".into(),
            ffmpeg: find_ffmpeg().unwrap_or_default(),
            encoders: vec![internal, sc, ic, ogg],
            logger: LoggerCfg::default(),
            dsp: crate::dsp::DspCfg::default(),
        }
    }
}

/// Remplace les balises `%...%` d'un gabarit de titrage webcast.
pub fn format_metadata(
    tpl: &str,
    artist: &str,
    title: &str,
    album: &str,
    year: i32,
    style: &str,
    playlist: &str,
    station: &str,
) -> String {
    let now = crate::ntp::now();
    let date = now.format("%d/%m/%Y").to_string();
    let time = now.format("%H:%M").to_string();
    let datetime = now.format("%d/%m/%Y %H:%M").to_string();
    let year_s = if year > 0 { year.to_string() } else { String::new() };
    let mut out = if tpl.trim().is_empty() {
        "%artist% - %title%".to_string()
    } else {
        tpl.to_string()
    };
    for (tag, val) in [
        ("%artist%", artist),
        ("%title%", title),
        ("%album%", album),
        ("%year%", year_s.as_str()),
        ("%style%", style),
        ("%playlist%", playlist),
        ("%station%", station),
        ("%date%", date.as_str()),
        ("%time%", time.as_str()),
        ("%datetime%", datetime.as_str()),
    ] {
        out = out.replace(tag, val);
    }
    out.trim().to_string()
}

/// Sources webcast : son interne, entrées, et boucle (loopback) des sorties.
pub fn capture_devices() -> Vec<String> {
    let host = cpal::default_host();
    let mut v = vec![
        INTERNAL.to_string(),
        crate::audio::NONE_DEVICE.to_string(),
        "Entrée : Entrée par défaut".to_string(),
        "Boucle : Sortie par défaut".to_string(),
    ];
    if let Ok(devs) = host.input_devices() {
        for d in devs {
            if let Ok(n) = d.name() {
                v.push(format!("Entrée : {}", n));
            }
        }
    }
    if let Ok(devs) = host.output_devices() {
        for d in devs {
            if let Ok(n) = d.name() {
                v.push(format!("Boucle : {}", n));
            }
        }
    }
    v
}

/// Ouvre une capture ; les échantillons (i16 entrelacés) sont envoyés sur le canal.
pub(crate) fn open_capture(device: &str, tx: Sender<Vec<i16>>) -> Result<(crate::audio::Capture, u32, u16), String> {
    let host = cpal::default_host();
    let (is_loop, name) = if let Some(n) = device.strip_prefix("Boucle : ") {
        (true, n.to_string())
    } else if let Some(n) = device.strip_prefix("Entrée : ") {
        (false, n.to_string())
    } else {
        (true, "Sortie par défaut".to_string())
    };
    let dev = if is_loop {
        if name == "Sortie par défaut" {
            host.default_output_device()
        } else {
            host.output_devices().ok().and_then(|mut it| it.find(|d| d.name().map(|n| n == name).unwrap_or(false)))
        }
    } else if name == "Entrée par défaut" {
        host.default_input_device()
    } else {
        host.input_devices().ok().and_then(|mut it| it.find(|d| d.name().map(|n| n == name).unwrap_or(false)))
    }
    .ok_or_else(|| tf!("Carte introuvable : {}", device))?;
    if let Some(e) = crate::mic_right::refused().filter(|_| !is_loop) {
        return Err(e.into());
    }
    let cfg = if is_loop { dev.default_output_config() } else { dev.default_input_config() }.map_err(|e| e.to_string())?;
    let rate = cfg.sample_rate().0;
    let ch = cfg.channels();
    let sc: cpal::StreamConfig = cfg.clone().into();
    let lost = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = lost.clone();
    let err_fn = move |e: cpal::StreamError| {
        // Un simple accroc continue tout seul ; une carte partie, non.
        if !flag.swap(true, std::sync::atomic::Ordering::Relaxed) {
            crate::logger::log("ERROR", &format!("Carte captée : {e}"));
        }
    };
    let stream = match cfg.sample_format() {
        cpal::SampleFormat::F32 => dev.build_input_stream(
            &sc,
            move |d: &[f32], _| {
                crate::priority::card();
                let _ = tx.send(d.iter().map(|s| (s.clamp(-1.0, 1.0) * 32767.0) as i16).collect());
            },
            err_fn,
            None,
        ),
        cpal::SampleFormat::I16 => dev.build_input_stream(
            &sc,
            move |d: &[i16], _| {
                crate::priority::card();
                let _ = tx.send(d.to_vec());
            },
            err_fn,
            None,
        ),
        cpal::SampleFormat::U16 => dev.build_input_stream(
            &sc,
            move |d: &[u16], _| {
                crate::priority::card();
                let _ = tx.send(d.iter().map(|s| (*s as i32 - 32768) as i16).collect());
            },
            err_fn,
            None,
        ),
        f => return Err(tf!("Format non pris en charge : {:?}", f)),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok((crate::audio::Capture::watched(stream, lost), rate, ch))
}

fn to_bytes(v: &[i16], gain: f32, in_ch: u16, mono: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.len() * 2);
    if mono && in_ch > 1 {
        for frame in v.chunks(in_ch as usize) {
            let s: i32 = frame.iter().map(|x| *x as i32).sum::<i32>() / frame.len() as i32;
            let s = ((s as f32) * gain).clamp(-32768.0, 32767.0) as i16;
            out.extend_from_slice(&s.to_le_bytes());
        }
    } else {
        for s in v {
            let s = ((*s as f32) * gain).clamp(-32768.0, 32767.0) as i16;
            out.extend_from_slice(&s.to_le_bytes());
        }
    }
    out
}

// ---------------------------------------------------------------- Enregistreur

/// Codecs de l'enregistreur : tous ceux que le programme sait relire à l'antenne.
pub const REC_CODECS: [Codec; 5] = [Codec::Wav, Codec::Mp3, Codec::OggVorbis, Codec::Aac, Codec::Flac];

/// Entrée des échantillons d'un fichier en cours d'encodage, et tâche qui l'écrit.
pub type FileEncoder = (std::sync::mpsc::SyncSender<Vec<i16>>, std::thread::JoinHandle<Result<(), String>>);

/// Encode un fichier au fil de l'enregistrement. Fermer le canal termine le fichier.
pub fn file_encoder(ffmpeg: &str, codec: Codec, bitrate: u32, rate: u32, ch: u16, path: &Path) -> Result<FileEncoder, String> {
    let Some(ffmpeg_path) = resolve_ffmpeg(ffmpeg) else {
        return Err(t!("ffmpeg introuvable").into());
    };
    let mut args: Vec<String> = ["-hide_banner", "-loglevel", "error", "-y", "-f", "s16le"].map(String::from).to_vec();
    args.extend(["-ar".into(), rate.to_string(), "-ac".into(), ch.to_string(), "-i".into(), "pipe:0".into()]);
    args.extend(["-ac".into(), ch.min(2).to_string()]);
    args.extend(codec.ffmpeg_args(bitrate, false));
    args.push(path.to_string_lossy().to_string());
    let mut child = encoder_cmd(&ffmpeg_path)
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| tf!("ffmpeg : {e}"))?;
    crate::priority::encoder(child.id());
    let mut stdin = child.stdin.take().ok_or_else(|| t!("ffmpeg : entrée fermée").to_string())?;
    let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<i16>>(crate::audio::REC_LATE);
    let task = std::thread::spawn(move || {
        // À la première erreur, la tâche se termine : l'enregistreur le voit et prévient aussitôt.
        let res = rx.into_iter().try_for_each(|v| stdin.write_all(&to_bytes(&v, 1.0, ch, false)).map_err(|e| tf!("ffmpeg : {e}")));
        drop(stdin);
        let status = child.wait().map_err(|e| tf!("ffmpeg : {e}"))?;
        res?;
        if status.success() {
            Ok(())
        } else {
            Err(t!("ffmpeg n'a pas pu écrire le fichier").into())
        }
    });
    Ok((tx, task))
}

// ---------------------------------------------------------------- Encodeurs

/// Seuil d'alerte l'absence de signal audio sur un encodeur / pige / enregistrement (secondes).
pub const NO_SIGNAL_ALERT_SECS: f64 = 5.0;
/// Amplitude minimale (en échantillons 16 bits, ~-66 dBFS) considérée comme un signal audio présent.
const SIGNAL_THRESHOLD: u16 = 16;

/// Surveille la présence de signal audio sur un flux (encodeur, pige, enregistrement programmé).
pub struct SignalWatch {
    started: std::time::Instant,
    last_signal_ms: AtomicU64,
    alerted: AtomicBool,
    /// Échantillons écrits dans le fichier en cours, et leur nombre par seconde.
    count: AtomicU64,
    per_sec: AtomicU64,
    /// Titres passés pendant le fichier en cours.
    pub titles: crate::rec_titles::Sheet,
}

impl SignalWatch {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            started: std::time::Instant::now(),
            last_signal_ms: AtomicU64::new(0),
            alerted: AtomicBool::new(false),
            count: AtomicU64::new(0),
            per_sec: AtomicU64::new(0),
            titles: Default::default(),
        })
    }

    /// Un nouveau fichier commence.
    fn opened(&self, rate: u32, ch: u16) {
        self.per_sec.store(rate as u64 * ch as u64, Ordering::Relaxed);
        self.count.store(0, Ordering::Relaxed);
    }

    /// Position dans le fichier en cours, en secondes.
    pub fn pos(&self) -> f64 {
        self.count.load(Ordering::Relaxed) as f64 / self.per_sec.load(Ordering::Relaxed).max(1) as f64
    }

    pub fn update(&self, samples: &[i16]) {
        self.count.fetch_add(samples.len() as u64, Ordering::Relaxed);
        self.hear(samples);
    }

    /// Le son arrive, mais n'est pas écrit : l'enregistrement est en pause.
    fn hear(&self, samples: &[i16]) {
        if samples.iter().any(|s| s.unsigned_abs() >= SIGNAL_THRESHOLD) {
            let ms = self.started.elapsed().as_millis() as u64;
            self.last_signal_ms.store(ms, Ordering::Relaxed);
            self.alerted.store(false, Ordering::Relaxed);
        }
    }

    pub fn no_signal_secs(&self) -> f64 {
        let now_ms = self.started.elapsed().as_millis() as u64;
        let last_ms = self.last_signal_ms.load(Ordering::Relaxed);
        now_ms.saturating_sub(last_ms) as f64 / 1000.0
    }

    pub fn is_silent(&self) -> bool {
        self.no_signal_secs() >= NO_SIGNAL_ALERT_SECS
    }

    /// Renvoie `true` une seule fois au début de chaque épisode de silence.
    pub fn take_alert_edge(&self) -> bool {
        self.is_silent() && !self.alerted.swap(true, Ordering::Relaxed)
    }
}

pub struct EncoderRun {
    cut: Arc<Cut>,
    /// Le serveur reçoit-il le son ? État et message à montrer.
    pub link: Arc<Link>,
    pub bytes: Arc<AtomicU64>,
    pub listeners: Arc<AtomicUsize>,
    pub signal: Arc<SignalWatch>,
    pub sub: SubHandle,
    pub started: std::time::Instant,
    /// Réglages avec lesquels il tourne.
    used: String,
}

impl Drop for EncoderRun {
    fn drop(&mut self) {
        self.cut.cut();
    }
}

/// Ce qui oblige à relancer un encodeur en marche quand on le change.
fn wiring(cfg: &EncoderCfg, wc: &WebcastCfg) -> String {
    let c = EncoderCfg { enabled: false, admin_user: String::new(), admin_password: String::new(), stats_url: String::new(), level: 0, apply_dsp: false, ..cfg.clone() };
    format!("{c:?}{:?}", (&wc.name, &wc.description, &wc.genre, &wc.homepage, &wc.ffmpeg))
}

impl EncoderRun {
    /// Internet est revenu : nouvel essai tout de suite.
    pub fn wake(&self) {
        self.cut.wake();
    }

    /// Pour une capture : un encodeur dans l'état voulu, qui n'envoie rien.
    pub fn sample(cfg: &EncoderCfg, wc: &WebcastCfg, link: Arc<Link>) -> Self {
        let signal = SignalWatch::new();
        Self { cut: Arc::default(), link, bytes: Arc::new(AtomicU64::new(3_481_600)), listeners: Arc::default(), signal, sub: Default::default(), started: std::time::Instant::now(), used: wiring(cfg, wc) }
    }

    /// Les réglages ont changé depuis son démarrage : il tourne encore avec les anciens.
    pub fn outdated(&self, cfg: &EncoderCfg, wc: &WebcastCfg) -> bool {
        self.used != wiring(cfg, wc)
    }
}

pub fn start_encoder(cfg: &EncoderCfg, wc: &WebcastCfg, index: usize, bus: &Bus) -> Result<EncoderRun, String> {
    let Some(ffmpeg_path) = resolve_ffmpeg(&wc.ffmpeg) else {
        return Err(t!("ffmpeg introuvable : indiquez où il est dans Configuration > Encodeurs").into());
    };
    if cfg.kind != ServerKind::Internal && crate::source::clean_host(&cfg.host).is_empty() {
        return Err(t!("Serveur non indiqué").into());
    }
    if let Some(e) = Codecs::wait(&wc.ffmpeg).error(cfg.codec) {
        return Err(e);
    }
    let feed = bus.subscribe(cfg.apply_dsp)?;
    let mut run = if cfg.kind == ServerKind::Internal {
        start_internal(cfg, wc, index, feed.rx, feed.rate, feed.ch, &ffmpeg_path)?
    } else {
        start_source(cfg, wc, index, feed.rx, feed.rate, feed.ch, &ffmpeg_path)?
    };
    run.sub = feed.handle;
    Ok(run)
}

/// Arguments de ffmpeg : le son brut entre, le son compressé sort.
fn encoder_args(cfg: &EncoderCfg, rate: u32, ch: u16) -> Vec<String> {
    let mut args: Vec<String> = ["-hide_banner", "-loglevel", "error", "-f", "s16le", "-ar"].map(String::from).to_vec();
    args.extend([rate.to_string(), "-ac".into(), (if cfg.mono { 1 } else { ch }).to_string(), "-i".into(), "pipe:0".into()]);
    args.extend(["-ac".into(), (if cfg.mono { 1 } else { ch.min(2) }).to_string()]);
    args.extend(cfg.codec.ffmpeg_args(cfg.bitrate, true));
    args
}

/// Encodeur vers un serveur Icecast ou Shoutcast : il se connecte et se reconnecte tout seul (`source.rs`).
pub(crate) fn start_source(cfg: &EncoderCfg, wc: &WebcastCfg, index: usize, rx: Receiver<Vec<i16>>, rate: u32, ch: u16, ffmpeg: &str) -> Result<EncoderRun, String> {
    let mut args = encoder_args(cfg, rate, ch);
    // Le format est connu : ffmpeg n'a pas à écouter deux secondes de son pour le deviner.
    args.splice(3..3, ["-probesize", "32", "-analyzeduration", "0"].map(String::from));
    // Sans quoi ffmpeg garde plusieurs secondes de son avant de les livrer d'un coup.
    args.extend(["-flush_packets", "1", "pipe:1"].map(String::from));
    let run = EncoderRun {
        cut: Arc::default(),
        link: Link::new(),
        bytes: Arc::default(),
        listeners: Arc::default(),
        signal: SignalWatch::new(),
        sub: Default::default(),
        started: std::time::Instant::now(),
        used: wiring(cfg, wc),
    };
    let job = Job {
        dest: Dest::new(cfg, wc),
        number: index + 1,
        ffmpeg: if ffmpeg.is_empty() { resolve_ffmpeg("").unwrap_or_default() } else { ffmpeg.into() },
        args,
        link: run.link.clone(),
        cut: run.cut.clone(),
        signal: run.signal.clone(),
        bytes: run.bytes.clone(),
    };
    let mono = cfg.mono;
    crate::source::launch(job, rx, move |v| to_bytes(v, 1.0, ch, mono));
    Ok(run)
}

fn start_internal(cfg: &EncoderCfg, wc: &WebcastCfg, index: usize, rx: Receiver<Vec<i16>>, rate: u32, ch: u16, ffmpeg: &str) -> Result<EncoderRun, String> {
    let mut args = encoder_args(cfg, rate, ch);
    args.push("pipe:1".into());
    let mut child = encoder_cmd(ffmpeg)
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| tf!("ffmpeg : {}", e))?;
    let (link, bytes, listeners, signal) = (Link::new(), Arc::<AtomicU64>::default(), Arc::<AtomicUsize>::default(), SignalWatch::new());
    crate::priority::encoder(child.id());
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let cut = Arc::new(Cut::of(child));
    let who = format!("Encodeur {} (interne:{})", index + 1, cfg.port);
    {
        let (link, bytes, signal, cut, who, mono) = (link.clone(), bytes.clone(), signal.clone(), cut.clone(), who.clone(), cfg.mono);
        std::thread::spawn(move || pump(rx, stdin, ch, mono, link, bytes, signal, cut, who));
    }
    if let Some(mut err) = stderr {
        let (link, cut) = (link.clone(), cut.clone());
        std::thread::spawn(move || {
            let mut buf = String::new();
            let _ = err.read_to_string(&mut buf);
            let msg = crate::logger::hide_passwords(buf.lines().last().unwrap_or(""));
            if !cut.stopped() {
                crate::logger::log("ERROR", &format!("{who} : {}", if msg.is_empty() { "codeur coupé" } else { &msg }));
                link.set(State::Failed, if msg.is_empty() { t!("Codeur coupé").into() } else { tf!("Erreur : {}", msg) });
            }
        });
    }
    if let Some(out) = stdout {
        let (port, ct, name) = (cfg.port, cfg.codec.content_type().to_string(), wc.name.clone());
        let (listeners, link) = (listeners.clone(), link.clone());
        std::thread::spawn(move || internal_server(out, port, ct, name, listeners, link));
    }
    Ok(EncoderRun { cut, link, bytes, listeners, signal, sub: Default::default(), started: std::time::Instant::now(), used: wiring(cfg, wc) })
}

#[allow(clippy::too_many_arguments)]
fn pump(
    rx: Receiver<Vec<i16>>,
    stdin: Option<std::process::ChildStdin>,
    ch: u16,
    mono: bool,
    link: Arc<Link>,
    bytes: Arc<AtomicU64>,
    signal: Arc<SignalWatch>,
    cut: Arc<Cut>,
    who: String,
) {
    crate::priority::high();
    let Some(mut stdin) = stdin else { return };
    while let Ok(v) = rx.recv() {
        signal.update(&v);
        let b = to_bytes(&v, 1.0, ch, mono);
        if stdin.write_all(&b).is_err() {
            if !cut.stopped() {
                crate::logger::log("ERROR", &format!("{who} : flux audio coupé"));
                if link.state() != State::Failed {
                    link.set(State::Failed, t!("Flux audio coupé").into());
                }
            }
            return;
        }
        bytes.fetch_add(b.len() as u64, Ordering::Relaxed);
    }
}

/// Auditeurs du serveur interne, et paquets qu'un auditeur lent peut avoir en retard.
const MAX_LISTENERS: usize = 500;
const LISTENER_LATE: usize = 128;

/// Petit serveur HTTP qui diffuse la sortie de l'encodeur à tous les auditeurs connectés.
fn internal_server(mut src: impl std::io::Read, port: u16, ct: String, name: String, listeners: Arc<AtomicUsize>, link: Arc<Link>) {
    crate::priority::high();
    // Chaque auditeur a son fil et sa réserve : une connexion lente ou figée ne retarde qu'elle-même.
    let clients: Arc<Mutex<Vec<SyncSender<Arc<[u8]>>>>> = Arc::new(Mutex::new(vec![]));
    let name: String = name.chars().filter(|c| !c.is_control()).collect();
    let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let listener = match std::net::TcpListener::bind(("0.0.0.0", port)) {
        Ok(l) => l,
        Err(e) => {
            crate::logger::log("ERROR", &format!("Serveur interne port {port} : {e}"));
            link.set(State::Failed, tf!("Erreur : porte {} : {}", port, e));
            return;
        }
    };
    link.set(State::Connected, tf!("Serveur interne en écoute sur la porte {}", port));
    {
        let clients = clients.clone();
        let stopped = stopped.clone();
        let waiting = Arc::new(AtomicUsize::new(0));
        // Sans blocage, pour rendre la porte dès l'arrêt de l'encodeur.
        let _ = listener.set_nonblocking(true);
        std::thread::spawn(move || {
            while !stopped.load(Ordering::Relaxed) {
                let Ok((mut s, _)) = listener.accept() else {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    continue;
                };
                let _ = s.set_nonblocking(false);
                if waiting.load(Ordering::Relaxed) >= MAX_LISTENERS || clients.whole().len() >= MAX_LISTENERS {
                    let _ = s.set_nonblocking(true);
                    let _ = s.write_all(b"HTTP/1.0 503 Service Unavailable\r\n\r\n");
                    continue;
                }
                waiting.fetch_add(1, Ordering::Relaxed);
                let (clients, waiting) = (clients.clone(), waiting.clone());
                let hdr = format!("HTTP/1.0 200 OK\r\nContent-Type: {}\r\nicy-name: {}\r\nCache-Control: no-cache\r\n\r\n", ct, name);
                std::thread::spawn(move || {
                    let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(2)));
                    let _ = s.set_write_timeout(Some(std::time::Duration::from_secs(10)));
                    let _ = s.read(&mut [0u8; 1024]);
                    let ok = s.write_all(hdr.as_bytes()).is_ok();
                    waiting.fetch_sub(1, Ordering::Relaxed);
                    if !ok {
                        return;
                    }
                    let (tx, rx) = sync_channel::<Arc<[u8]>>(LISTENER_LATE);
                    clients.whole().push(tx);
                    while rx.recv().is_ok_and(|b| s.write_all(&b).is_ok()) {}
                });
            }
        });
    }
    let mut buf = vec![0u8; 8192];
    loop {
        let n = match src.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let mut c = clients.whole();
        let part: Arc<[u8]> = buf[..n].into();
        // Réserve pleine ou liaison fermée : cet auditeur est débranché.
        c.retain(|s| s.try_send(part.clone()).is_ok());
        listeners.store(c.len(), Ordering::Relaxed);
    }
    stopped.store(true, Ordering::Relaxed);
}

// ---------------------------------------------------------------- Pige

pub struct LoggerRun {
    pub status: Arc<Mutex<String>>,
    pub current_file: Arc<Mutex<String>>,
    pub signal: Arc<SignalWatch>,
    pub sub: SubHandle,
}

pub fn start_logger(cfg: &LoggerCfg, ffmpeg: &str, bus: &Bus, ftp: &Ftp) -> Result<LoggerRun, String> {
    let ff = resolve_ffmpeg(ffmpeg).unwrap_or_default();
    if !cfg.codec.lossless() || cfg.codec == Codec::Flac {
        if ff.is_empty() {
            return Err(t!("ffmpeg introuvable : choisissez le codec WAV ou indiquez ffmpeg").into());
        }
        if let Some(e) = Codecs::wait(ffmpeg).file_error(cfg.codec) {
            return Err(e);
        }
    }
    crate::files::make_dir(&cfg.folder).map_err(|e| tf!("Impossible créer le dossier : {}", e))?;
    let feed = bus.subscribe(cfg.apply_dsp)?;
    let (rx, rate, ch) = (feed.rx, feed.rate, feed.ch);
    let status = Arc::new(Mutex::new(t!("Pige active").to_string()));
    let current = Arc::new(Mutex::new(String::new()));
    let signal = SignalWatch::new();
    let cfg2 = cfg.clone();
    let (s2, c2, sig2) = (status.clone(), current.clone(), signal.clone());
    let ftp = ftp.clone();
    std::thread::spawn(move || logger_loop(rx, cfg2, ff, rate, ch, s2, c2, ftp, sig2));
    Ok(LoggerRun { status, current_file: current, signal, sub: feed.handle })
}

// ---------------------------------------------------------------- Enregistrements programmés

pub struct ScheduledRecRun {
    pub id: u64,
    pub status: Arc<Mutex<String>>,
    pub current_file: Arc<Mutex<String>>,
    pub signal: Arc<SignalWatch>,
    pub sub: SubHandle,
    /// Envoyer le fichier sur le serveur FTP une fois terminé (modifiable en cours de route).
    pub ftp: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    /// En pause à la demande, et pendant les publicités.
    hold: bool,
    ads: bool,
}

impl ScheduledRecRun {
    pub fn paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }
    /// En pause à cause d'une publicité, et non à la demande.
    pub fn in_ads(&self) -> bool {
        self.ads && !self.hold
    }
    /// À la demande. Reprendre pendant une publicité enregistre aussi la publicité.
    pub fn pause(&mut self, on: bool) {
        self.hold = on;
        self.ads &= on;
        self.apply();
    }
    /// Une publicité commence ou se termine à l'antenne.
    pub fn ad_break(&mut self, on: bool) {
        self.ads = on;
        self.apply();
    }
    fn apply(&self) {
        self.paused.store(self.hold || self.ads, Ordering::Relaxed);
    }
    /// Pour une capture : en cours, sans aucun son depuis 12 s.
    pub fn sample(id: u64) -> Self {
        let mut signal = SignalWatch::new();
        if let (Some(s), Some(t)) = (Arc::get_mut(&mut signal), std::time::Instant::now().checked_sub(std::time::Duration::from_secs(12))) {
            s.started = t;
        }
        Self { id, status: Default::default(), current_file: Default::default(), signal, sub: Default::default(), ftp: Default::default(), paused: Default::default(), hold: false, ads: false }
    }
}

pub(crate) fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .trim()
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        t!("Enregistrement").into()
    } else {
        trimmed.chars().take(80).collect()
    }
}

pub fn scheduled_rec_stem(name: &str, conflict: crate::model::RecConflict, now: chrono::DateTime<chrono::Local>) -> String {
    let base = sanitize_filename(name);
    match conflict {
        crate::model::RecConflict::AddDateTime => format!("{}_{}", base, now.format("%Y-%m-%d_%Hh%M")),
        crate::model::RecConflict::AddDate => format!("{}_{}", base, now.format("%Y-%m-%d")),
        crate::model::RecConflict::Overwrite | crate::model::RecConflict::NumberSuffix => base,
    }
}

pub fn start_scheduled_rec(
    rec: &crate::model::ScheduledRecording,
    logger_cfg: &LoggerCfg,
    ffmpeg: &str,
    bus: &Bus,
    ftp: &Ftp,
) -> Result<ScheduledRecRun, String> {
    let logger_cfg = &logger_cfg.with(rec.format);
    let ff = resolve_ffmpeg(ffmpeg).unwrap_or_default();
    if !logger_cfg.codec.lossless() || logger_cfg.codec == Codec::Flac {
        if ff.is_empty() {
            return Err(t!("ffmpeg introuvable : choisissez le codec WAV ou indiquez ffmpeg").into());
        }
        if let Some(e) = Codecs::wait(ffmpeg).file_error(logger_cfg.codec) {
            return Err(e);
        }
    }
    let folder = if !rec.folder.trim().is_empty() {
        PathBuf::from(rec.folder.trim())
    } else if !logger_cfg.folder.trim().is_empty() {
        PathBuf::from(logger_cfg.folder.trim())
    } else {
        crate::model::data_dir().join("Enregistrements")
    };
    crate::files::make_dir(&folder.to_string_lossy()).map_err(|e| tf!("Impossible de créer le dossier : {}", e))?;

    let feed = bus.subscribe(rec.apply_dsp)?;
    let (rx, rate, ch) = (feed.rx, feed.rate, feed.ch);
    let now = crate::ntp::now();
    let stem = scheduled_rec_stem(&rec.name, rec.conflict, now);
    let raw_path = folder.join(format!("{}.{}", stem, logger_cfg.codec.ext()));
    let path = if rec.conflict == crate::model::RecConflict::Overwrite { raw_path } else { unique(&raw_path) };
    let path_str = path.to_string_lossy().to_string();

    let status = Arc::new(Mutex::new(tf!("Enregistrement : {}", short(&path))));
    let current = Arc::new(Mutex::new(path_str));
    let cfg2 = logger_cfg.clone();
    let overwrite = rec.conflict == crate::model::RecConflict::Overwrite;
    let (s2, c2) = (status.clone(), current.clone());
    let send = Arc::new(AtomicBool::new(rec.ftp));
    let signal = SignalWatch::new();
    let paused = Arc::new(AtomicBool::new(false));
    let (ftp, send2, sig2, paused2) = (ftp.clone(), send.clone(), signal.clone(), paused.clone());
    std::thread::spawn(move || scheduled_rec_loop(rx, cfg2, ff, path, overwrite, rate, ch, s2, c2, ftp, send2, sig2, paused2));
    Ok(ScheduledRecRun { id: rec.id, status, current_file: current, signal, sub: feed.handle, ftp: send, paused, hold: false, ads: false })
}

fn scheduled_rec_loop(
    rx: Receiver<Vec<i16>>,
    cfg: LoggerCfg,
    ffmpeg: String,
    path: PathBuf,
    overwrite: bool,
    rate: u32,
    ch: u16,
    status: Arc<Mutex<String>>,
    current: Arc<Mutex<String>>,
    ftp: Ftp,
    send: Arc<AtomicBool>,
    signal: Arc<SignalWatch>,
    paused: Arc<AtomicBool>,
) {
    let busy = crate::rec_titles::Busy::new();
    let out_ch = if cfg.mono { 1 } else { ch.min(2) };
    let first = path.clone();
    let mut path = path;
    let mut overwrite = overwrite;
    let mut out: Option<Out> = None;
    let mut pending: Option<Pending> = None;
    // Après un échec (disque plein, clé retirée) : pas de nouvel essai avant ce moment, et la fin le dira.
    let mut retry: Option<std::time::Instant> = None;
    let mut cut = false;
    signal.opened(rate, ch);
    let wanted = || send.load(Ordering::Relaxed) && ftp.wants_scheduled();
    let mut next = rx.recv().ok();
    // Un enregistrement vide crée quand même son fichier, comme avant.
    loop {
        if out.is_none() && retry.is_none_or(|t| std::time::Instant::now() >= t) && (next.is_some() || !cut) {
            if cut {
                // Ce qui est déjà enregistré reste : la suite va dans un autre fichier.
                path = unique(&first);
            }
            out = open_out_mode(&cfg, &ffmpeg, &path, rate, out_ch, ch, overwrite);
            if out.is_some() {
                if overwrite {
                    // Les repères de l'enregistrement remplacé ne valent plus rien.
                    let _ = std::fs::remove_file(crate::command_run::marks_file(&path));
                    overwrite = false;
                }
                pending = Some(ftp.track(&path, Kind::Scheduled, wanted()));
                *current.whole() = path.to_string_lossy().to_string();
                *status.whole() = if cut { tf!("Repris après une coupure : {}", short(&path)) } else { tf!("Enregistrement en cours : {}", short(&path)) };
                retry = None;
            } else {
                *status.whole() = tf!("Erreur : impossible d'ouvrir {}", path.display());
                retry = Some(std::time::Instant::now() + LOGGER_RETRY);
                cut = true;
            }
        }
        let Some(v) = next else { break };
        if paused.load(Ordering::Relaxed) {
            signal.hear(&v);
        } else {
            signal.update(&v);
            let b = to_bytes(&v, 1.0, ch, cfg.mono);
            if !out.as_mut().is_none_or(|o| o.put(&b)) {
                *status.whole() = tf!("Erreur d'écriture : {} est coupé, nouvel essai dans 10 s", short(&path));
                crate::logger::log("ERROR", &format!("Enregistrement programmé : écriture impossible dans {}", path.display()));
                retry = Some(std::time::Instant::now() + LOGGER_RETRY);
                cut = true;
                let (len, titles) = (signal.pos(), signal.titles.turn());
                signal.opened(rate, ch);
                seal(out.take(), &path, titles, len, &ffmpeg, crate::rec_titles::Busy::new());
                if let Some(p) = pending.take() {
                    p.finish(wanted());
                }
                // Rien d'utile n'y est entré : pas de fichier vide à chaque essai.
                if std::fs::metadata(&path).is_ok_and(|m| m.len() < 1024) {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
        next = rx.recv().ok();
    }
    // Sans fichier ouvert, l'erreur reste affichée.
    let Some(o) = out else { return };
    let len = signal.pos();
    seal(Some(o), &path, signal.titles.turn(), len, &ffmpeg, busy);
    if let Some(p) = pending {
        p.finish(wanted());
    }
    *status.whole() = if cut { tf!("Terminé avec une coupure : {}", short(&path)) } else { tf!("Terminé : {}", short(&path)) };
}

// ---------------------------------------------------------------- Sortie pré-écoute (signal final)

pub struct MonitorRun {
    _sink: rodio::Sink,
    _audio: crate::audio::Audio,
    pub sub: SubHandle,
}

/// Nom réel d'une carte de sortie (« Sortie par défaut » suit le réglage de Windows).
fn output_name(device: &str) -> String {
    if device == "Sortie par défaut" {
        cpal::default_host().default_output_device().and_then(|d| d.name().ok()).unwrap_or_default()
    } else {
        device.to_string()
    }
}

/// Rejoue le bus webcast sur `device`. `capture` : source du bus, `air` : carte antenne.
pub fn start_monitor(device: &str, capture: &str, air: &str, bus: &Bus, wet: bool) -> Result<MonitorRun, String> {
    let out = output_name(device);
    if capture.strip_prefix("Boucle : ").is_some_and(|c| output_name(c) == out) {
        return Err(t!("Cette carte est celle qui est capturée pour les encodeurs : le son tournerait en boucle. Choisissez-en une autre.").into());
    }
    if output_name(air) == out {
        return Err(t!("Cette carte est celle de l'antenne : le son serait diffusé deux fois. Choisissez-en une autre.").into());
    }
    let audio = crate::audio::Audio::monitor(false, device);
    if let Some(e) = &audio.error {
        return Err(e.clone());
    }
    let feed = bus.subscribe(wet)?;
    let (tx, live) = live_pair(feed.rate, feed.ch);
    let rx = feed.rx;
    std::thread::spawn(move || while rx.recv().is_ok_and(|v| tx.send(v)) {});
    let sink = audio.play_live(live).ok_or(t!("Pré-écoute : la carte son n'est pas disponible"))?;
    Ok(MonitorRun { _sink: sink, _audio: audio, sub: feed.handle })
}

enum Out {
    Wav(hound::WavWriter<std::io::BufWriter<std::fs::File>>),
    Ff(Child),
}

impl Out {
    /// Ajoute du son 16 bits. Faux si le disque ou ffmpeg le refuse. Toutes les cinq secondes, un WAV est remis à
    /// jour en entier, en-tête compris : il se lit donc encore après une coupure de courant.
    fn put(&mut self, b: &[u8]) -> bool {
        match self {
            Out::Wav(w) => {
                let step = w.spec().sample_rate * 5;
                let before = w.duration() / step;
                let ok = b.chunks_exact(2).all(|c| w.write_sample(i16::from_le_bytes([c[0], c[1]])).is_ok());
                ok && (w.duration() / step == before || w.flush().is_ok())
            }
            Out::Ff(c) => c.stdin.as_mut().is_some_and(|s| s.write_all(b).is_ok()),
        }
    }
}

fn period_key(split_hours: u32) -> (String, i64) {
    use chrono::Timelike;
    let now = crate::ntp::now();
    let h = split_hours.clamp(1, 24) as i64;
    let slot = (now.hour() as i64 / h) * h;
    let name = format!("Pige_{}_{:02}h00", now.format("%Y-%m-%d"), slot);
    (name, now.date_naive().and_hms_opt(0, 0, 0).map(|d| d.and_utc().timestamp()).unwrap_or(0) + slot * 3600)
}

/// Ferme un fichier terminé, qui dure `len` secondes, et y écrit ses titres.
fn seal(out: Option<Out>, path: &Path, titles: Vec<crate::rec_titles::Title>, len: f64, ffmpeg: &str, _busy: crate::rec_titles::Busy) {
    if out.is_some() {
        close(out);
        // Le son est complet même si les titres n'ont pas pu être écrits ; la raison est au journal.
        let _ = crate::rec_titles::write(path, &titles, len, ffmpeg);
    }
}

/// Attente avant de reprendre une pige que le disque a refusée.
const LOGGER_RETRY: std::time::Duration = std::time::Duration::from_secs(10);

fn logger_loop(
    rx: Receiver<Vec<i16>>,
    cfg: LoggerCfg,
    ffmpeg: String,
    rate: u32,
    ch: u16,
    status: Arc<Mutex<String>>,
    current: Arc<Mutex<String>>,
    ftp: Ftp,
    signal: Arc<SignalWatch>,
) {
    let out_ch = if cfg.mono { 1 } else { ch.min(2) };
    let mut out: Option<Out> = None;
    let mut file: Option<(PathBuf, Pending)> = None;
    // Le fichier de l'heure passée : titres et envoi.
    let done = |out: Option<Out>, file: Option<(PathBuf, Pending)>, busy| {
        let len = signal.pos();
        signal.opened(rate, ch);
        let titles = signal.titles.turn();
        let (ftp, ffmpeg) = (ftp.clone(), ffmpeg.clone());
        move || {
            if let Some((path, pending)) = file {
                seal(out, &path, titles, len, &ffmpeg, busy);
                pending.finish(ftp.wants_pige());
            }
        }
    };
    let busy = crate::rec_titles::Busy::new();
    let mut key = String::new();
    // Après un échec (disque plein, réseau coupé) : pas de nouvel essai avant ce moment.
    let mut retry: Option<std::time::Instant> = None;
    purge_old(&cfg);
    while let Ok(v) = rx.recv() {
        signal.update(&v);
        if retry.is_some_and(|t| std::time::Instant::now() < t) {
            continue;
        }
        let (k, _) = period_key(cfg.split_hours);
        if k != key || out.is_none() {
            retry = None;
            // À côté : l'heure suivante s'enregistre déjà.
            std::thread::spawn(done(out.take(), file.take(), crate::rec_titles::Busy::new()));
            key = k.clone();
            let path = unique(&Path::new(&cfg.folder).join(format!("{}.{}", k, cfg.codec.ext())));
            *current.whole() = path.to_string_lossy().to_string();
            out = open_out(&cfg, &ffmpeg, &path, rate, out_ch, ch);
            if out.is_none() {
                *status.whole() = tf!("Erreur : impossible d'ouvrir {}", path.display());
                retry = Some(std::time::Instant::now() + LOGGER_RETRY);
                continue;
            }
            file = Some((path.clone(), ftp.track(&path, Kind::Pige, ftp.wants_pige())));
            *status.whole() = tf!("Pige en cours : {}", short(&path));
            purge_old(&cfg);
        }
        let b = to_bytes(&v, 1.0, ch, cfg.mono);
        if !out.as_mut().is_none_or(|o| o.put(&b)) {
            *status.whole() = t!("Erreur en écriture de la pige").into();
            crate::logger::log("ERROR", &format!("Pige : écriture impossible dans {}", current.whole()));
            retry = Some(std::time::Instant::now() + LOGGER_RETRY);
            let empty = file.as_ref().map(|f| f.0.clone());
            let end = done(out.take(), file.take(), crate::rec_titles::Busy::new());
            std::thread::spawn(move || {
                end();
                // Rien d'utile n'y est entré : le prochain essai reprend ce nom au lieu d'en ajouter un.
                if let Some(p) = empty.filter(|p| std::fs::metadata(p).is_ok_and(|m| m.len() < 1024)) {
                    let _ = std::fs::remove_file(p);
                }
            });
        }
    }
    done(out, file, busy)();
}

fn short(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()
}

fn open_out(cfg: &LoggerCfg, ffmpeg: &str, path: &Path, rate: u32, out_ch: u16, in_ch: u16) -> Option<Out> {
    open_out_mode(cfg, ffmpeg, path, rate, out_ch, in_ch, false)
}

fn open_out_mode(cfg: &LoggerCfg, ffmpeg: &str, path: &Path, rate: u32, out_ch: u16, in_ch: u16, overwrite: bool) -> Option<Out> {
    let p = if overwrite { path.to_path_buf() } else { unique(path) };
    if cfg.codec == Codec::Wav {
        let spec = hound::WavSpec { channels: out_ch, sample_rate: rate, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        return hound::WavWriter::create(p, spec).ok().map(Out::Wav);
    }
    let mut args: Vec<String> = vec![
        "-hide_banner".into(), "-loglevel".into(), "error".into(), "-y".into(),
        "-f".into(), "s16le".into(), "-ar".into(), rate.to_string(), "-ac".into(), (if cfg.mono { 1 } else { in_ch }).to_string(),
        "-i".into(), "pipe:0".into(), "-ac".into(), out_ch.to_string(),
    ];
    args.extend(cfg.codec.ffmpeg_args(cfg.bitrate, false));
    args.push(p.to_string_lossy().to_string());
    let child = encoder_cmd(ffmpeg).args(&args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().ok()?;
    crate::priority::encoder(child.id());
    Some(Out::Ff(child))
}

pub(crate) fn unique(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let ext = path.extension().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    // Jamais le fichier d'origine : il serait écrasé.
    (2..u64::MAX).map(|i| path.with_file_name(format!("{}_{}.{}", stem, i, ext))).find(|p| !p.exists()).unwrap_or_else(|| path.to_path_buf())
}

fn close(o: Option<Out>) {
    match o {
        Some(Out::Wav(w)) => {
            let _ = w.finalize();
        }
        Some(Out::Ff(mut c)) => {
            drop(c.stdin.take());
            let _ = c.wait();
        }
        None => {}
    }
}

/// Supprime les fichiers de pige plus vieux que « Conserver pendant ».
pub fn purge_old(cfg: &LoggerCfg) -> usize {
    let mut n = 0;
    let limit = std::time::Duration::from_secs(cfg.keep_days.max(1) as u64 * 86400);
    if let Ok(rd) = std::fs::read_dir(&cfg.folder) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if !name.starts_with("Pige_") {
                continue;
            }
            if let Ok(m) = e.metadata() {
                if let Ok(modified) = m.modified() {
                    if modified.elapsed().map(|d| d > limit).unwrap_or(false) && std::fs::remove_file(e.path()).is_ok() {
                        n += 1;
                    }
                }
            }
        }
    }
    n
}

#[cfg(test)]
mod ftp_tests {
    use super::*;

    /// En pause : rien n'est écrit, la suite se colle dans le même fichier, et les titres suivent.
    #[test]
    fn pause_et_titres_d_un_enregistrement() {
        let d = std::env::temp_dir().join(format!("rtone_rec_pause_{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let cfg = LoggerCfg { codec: Codec::Wav, folder: d.to_string_lossy().into(), mono: false, ..Default::default() };
        let (tx, rx) = std::sync::mpsc::channel();
        let signal = SignalWatch::new();
        let mut run = ScheduledRecRun::sample(1);
        let (path, sig, paused) = (d.join("e.wav"), signal.clone(), run.paused.clone());
        let file = path.clone();
        let t = std::thread::spawn(move || scheduled_rec_loop(rx, cfg, String::new(), file, true, 48_000, 2, Default::default(), Default::default(), Ftp::new(&Default::default(), false), Default::default(), sig, paused));
        // Une seconde de son de cette valeur, entièrement lue avant la suite.
        let send = |v: i16| {
            (0..10).for_each(|_| tx.send(vec![v; 9600]).unwrap());
            std::thread::sleep(std::time::Duration::from_millis(300));
        };
        signal.titles.now(signal.pos(), "A - Un");
        send(100);
        send(100);
        run.ad_break(true);
        assert!(run.paused() && run.in_ads());
        send(999);
        assert!(!signal.is_silent());
        assert_eq!(signal.pos(), 2.0);
        run.ad_break(false);
        signal.titles.now(signal.pos(), "B - Deux");
        send(200);
        // Reprise à la main au milieu d'une publicité.
        run.ad_break(true);
        run.pause(true);
        run.ad_break(false);
        assert!(run.paused() && !run.in_ads());
        run.ad_break(true);
        run.pause(false);
        assert!(!run.paused());
        send(300);
        drop(tx);
        t.join().unwrap();
        let v: Vec<i16> = hound::WavReader::open(&path).unwrap().into_samples().map(|s| s.unwrap()).collect();
        assert_eq!(v.len(), 4 * 96_000);
        assert_eq!([0, 1, 2, 3].map(|s| v[s * 96_000 + 5]), [100, 100, 200, 300]);
        assert_eq!(crate::rec_titles::read(&path, ""), [(0.0, "A - Un".to_string()), (2.0, "B - Deux".into())]);
        let _ = std::fs::remove_dir_all(d);
    }

    /// La pige et un enregistrement programmé rejoignent la file FTP une fois leur fichier fermé.
    #[test]
    fn enregistrements_vers_la_file_ftp() {
        let d = std::env::temp_dir().join(format!("rtone_rec_ftp_{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let cfg = LoggerCfg { codec: Codec::Wav, folder: d.to_string_lossy().into(), ..Default::default() };
        let on = crate::ftp::FtpCfg { enabled: true, host: "x".into(), send_pige: true, ..Default::default() };
        let run = |ftp: &Ftp, send: Option<bool>| {
            let (tx, rx) = channel();
            tx.send(vec![1i16; 960]).unwrap();
            drop(tx);
            let (s, c) = (Arc::new(Mutex::new(String::new())), Arc::new(Mutex::new(String::new())));
            match send {
                None => logger_loop(rx, cfg.clone(), String::new(), 48_000, 2, s, c.clone(), ftp.clone(), SignalWatch::new()),
                Some(on) => scheduled_rec_loop(rx, cfg.clone(), String::new(), d.join("e.wav"), true, 48_000, 2, s, c.clone(), ftp.clone(), Arc::new(AtomicBool::new(on)), SignalWatch::new(), Arc::default()),
            }
            let file = c.whole().clone();
            assert!(Path::new(&file).exists(), "{file}");
            ftp.status().waiting
        };
        let ftp = Ftp::new(&on, false);
        assert_eq!(run(&ftp, None), 1);
        // Relancée dans la même heure, la pige écrit un autre fichier : il part aussi.
        assert_eq!(run(&ftp, None), 2);
        assert_eq!(run(&ftp, Some(false)), 2);
        assert_eq!(run(&ftp, Some(true)), 3);
        let off = Ftp::new(&crate::ftp::FtpCfg { enabled: false, ..on }, false);
        assert_eq!(run(&off, None) + run(&off, Some(true)), 0);
        let _ = std::fs::remove_dir_all(d);
    }
}

#[cfg(test)]
mod listener_tests {
    use super::*;
    use std::io::{Read, Write};

    struct Flux(Arc<std::sync::atomic::AtomicBool>);
    impl Read for Flux {
        fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
            std::thread::sleep(std::time::Duration::from_millis(1));
            b.fill(7);
            Ok(if self.0.load(Ordering::Relaxed) { 0 } else { b.len() })
        }
    }

    /// Le vrai ffmpeg se connecte avec un mot de passe plein de signes spéciaux, vers un faux serveur Icecast.
    #[test]
    #[ignore]
    fn mot_de_passe_special() {
        let audio = crate::audio::Audio::new(false, crate::audio::INTERNAL_OUT);
        let mut bus = crate::bus::Bus::default();
        bus.sync(crate::bus::INTERNAL, &audio, &crate::audio::Audio::new(true, ""), true, &Default::default());
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let pw = "a@b:c#d/é %41";
        let wc = WebcastCfg { ffmpeg: std::env::var("RTONE_FFMPEG").unwrap(), ..Default::default() };
        let cfg = EncoderCfg { host: "127.0.0.1".into(), port: l.local_addr().unwrap().port(), mount: "/live".into(), password: pw.into(), ..Default::default() };
        println!("{:?}", cfg.kind);
        let run = start_encoder(&cfg, &wc, 0, &bus).unwrap();
        let (mut s, _) = l.accept().unwrap();
        let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(5)));
        let (mut t, mut b) = (String::new(), [0u8; 4096]);
        while !t.contains("\r\n\r\n") {
            let n = s.read(&mut b).unwrap();
            assert!(n > 0, "{t}");
            t += &String::from_utf8_lossy(&b[..n]);
        }
        println!("{t}");
        let want = "c291cmNlOmFAYjpjI2Qvw6kgJTQx";
        assert!(t.contains(want));
        s.write_all(b"HTTP/1.0 401 Unauthorized\r\n\r\n").unwrap();
        drop(s);
        std::thread::sleep(std::time::Duration::from_secs(1));
        let st = run.link.text.whole().clone();
        println!("affiché : {st}");
        assert!(!st.contains("a%40b") && !st.contains("a@b"));
    }

    /// Un auditeur figé ne prive plus les autres de son, et finit débranché.
    #[test]
    fn auditeur_fige_ne_bloque_personne() {
        let (end, n) = (Arc::new(std::sync::atomic::AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
        let (e2, n2) = (end.clone(), n.clone());
        // Une porte libre à cet instant.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let link = Link::new();
        let st2 = link.clone();
        let t = std::thread::spawn(move || internal_server(Flux(e2), port, "audio/mpeg".into(), "R\r\nX: 1".into(), n2, st2));
        std::thread::sleep(std::time::Duration::from_millis(400));
        assert!(link.text.whole().contains(&port.to_string()) && link.state() == State::Connected && !t.is_finished());
        let open = || {
            let mut c = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
            c.write_all(b"GET / HTTP/1.0\r\n\r\n").unwrap();
            c
        };
        let stuck = open();
        let mut good = open();
        let mut b = vec![0u8; 8192];
        let (t0, mut got, mut longest) = (std::time::Instant::now(), 0, std::time::Duration::ZERO);
        while t0.elapsed().as_secs() < 3 {
            let t = std::time::Instant::now();
            got += good.read(&mut b).unwrap();
            longest = longest.max(t.elapsed());
        }
        assert!(got > 1_000_000 && longest.as_millis() < 500, "{got} {longest:?}");
        assert_eq!(n.load(Ordering::Relaxed), 1, "l'auditeur figé est débranché");
        end.store(true, Ordering::Relaxed);
        t.join().unwrap();
        drop(stuck);
    }
}

#[cfg(test)]
mod coupures_tests {
    use super::*;

    /// Coupure de courant : le WAV en cours se lit quand même, à cinq secondes près.
    #[test]
    fn wav_lisible_sans_sa_fin() {
        let p = std::env::temp_dir().join(format!("rtone-coupe-{}.wav", std::process::id()));
        let cfg = LoggerCfg { codec: Codec::Wav, ..Default::default() };
        let mut o = open_out_mode(&cfg, "", &p, 8000, 1, 1, true).unwrap();
        (0..70).for_each(|_| assert!(o.put(&[7; 1600])));
        let copy = p.with_extension("copie.wav");
        std::fs::copy(&p, &copy).unwrap();
        let n = hound::WavReader::open(&copy).unwrap().duration();
        assert!((8000 * 4..=8000 * 7).contains(&n), "{n}");
        close(Some(o));
        assert_eq!(hound::WavReader::open(&p).unwrap().duration(), 56_000);
        let _ = (std::fs::remove_file(p), std::fs::remove_file(copy));
    }

    /// Dossier disparu en cours d'enregistrement : l'erreur reste affichée, sans « Terminé ».
    #[test]
    fn enregistrement_impossible_dit_pourquoi() {
        let (tx, rx) = std::sync::mpsc::sync_channel(8);
        (0..3).for_each(|_| tx.send(vec![5i16; 800]).unwrap());
        drop(tx);
        let status = Arc::new(Mutex::new(String::new()));
        let p = std::env::temp_dir().join(format!("rtone-absent-{}", std::process::id())).join("x.wav");
        let cfg = LoggerCfg { codec: Codec::Wav, ..Default::default() };
        scheduled_rec_loop(rx, cfg, String::new(), p, false, 8000, 1, status.clone(), Default::default(), crate::ftp::Ftp::new(&Default::default(), false), Default::default(), SignalWatch::new(), Default::default());
        assert!(status.whole().starts_with("Erreur"), "{}", status.whole());
    }

    #[test]
    fn certificat_accepte_pour_un_seul_serveur() {
        let mut e = EncoderCfg { host: "https://Radio.example.org/".into(), port: 8443, https: true, ..Default::default() };
        assert!(!e.any_cert());
        e.trusted = Some(e.cert_key());
        assert!(e.any_cert());
        e.host = "autre.example.org".into();
        assert!(!e.any_cert(), "un autre serveur redemande");
        let old: EncoderCfg = serde_json::from_str("{\"host\":\"a\",\"https\":true}").unwrap();
        assert!(old.any_cert(), "réglage d'avant : il continue de marcher");
    }

}
