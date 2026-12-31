//! Envoi vers un serveur FTP ou FTPS : titre et pochette à l'antenne, pige, enregistrements
//! programmés. Deux files indépendantes : un long enregistrement ne retarde jamais le titre.
//! Les fichiers à envoyer sont notés sur disque ; après une coupure, l'envoi reprend.

use crate::guard::Whole;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use suppaftp::rustls;
use suppaftp::types::FileType;
use suppaftp::{FtpError, Mode, RustlsConnector, RustlsFtpStream, Status};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const IO_TIMEOUT: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(500);
/// Côté maximal de la pochette envoyée, en pixels.
const COVER_MAX: u32 = 600;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct FtpCfg {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    /// FTPS explicite (AUTH TLS).
    pub tls: bool,
    /// Accepter un certificat auto-signé ou établi pour un autre nom.
    pub any_cert: bool,
    pub send_title: bool,
    pub title_template: String,
    pub title_file: String,
    pub send_cover: bool,
    pub cover_file: String,
    /// Image envoyée si le fichier n'a pas de pochette (vide = la pochette est retirée du serveur).
    pub cover_default: String,
    /// Dossier distant du titre et de la pochette.
    pub now_dir: String,
    pub send_pige: bool,
    pub pige_dir: String,
    /// Dossier distant des enregistrements programmés.
    pub rec_dir: String,
}

impl Default for FtpCfg {
    fn default() -> Self {
        FtpCfg {
            enabled: false,
            host: String::new(),
            port: 21,
            user: String::new(),
            password: String::new(),
            // Un réglage déjà enregistré garde le sien.
            tls: true,
            any_cert: false,
            send_title: true,
            title_template: "%artist% - %title%".into(),
            title_file: "titre.txt".into(),
            send_cover: true,
            cover_file: "pochette.jpg".into(),
            cover_default: String::new(),
            now_dir: String::new(),
            send_pige: false,
            pige_dir: "pige".into(),
            rec_dir: "enregistrements".into(),
        }
    }
}

impl FtpCfg {
    /// Adresse du serveur, même si l'utilisateur a collé une URL complète.
    fn host_name(&self) -> &str {
        let h = self.host.trim();
        let h = h.split_once("://").map_or(h, |(_, r)| r);
        h.split('/').next().unwrap_or("")
    }
    pub fn ready(&self) -> bool {
        self.enabled && !self.host_name().is_empty()
    }
}

/// Ce qui passe à l'antenne.
#[derive(Clone, Default)]
pub struct NowPlaying {
    pub artist: String,
    pub title: String,
    pub album: String,
    pub year: i32,
    pub style: String,
    pub playlist: String,
    pub station: String,
    pub path: String,
}

impl NowPlaying {
    pub fn text(&self, template: &str) -> String {
        let t = crate::streaming::format_metadata(template, &self.artist, &self.title, &self.album, self.year, &self.style, &self.playlist, &self.station);
        // Sans interprète ou sans titre, le tiret de séparation resterait seul.
        if self.artist.is_empty() || self.title.is_empty() {
            t.trim_matches([' ', '-']).to_string()
        } else {
            t
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Pige,
    Scheduled,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct Job {
    #[serde(skip)]
    id: u64,
    path: PathBuf,
    kind: Kind,
    /// Encore en cours d'écriture. Après un arrêt brutal, le fichier est envoyé tel quel.
    #[serde(skip)]
    recording: bool,
    #[serde(skip)]
    attempts: u32,
    #[serde(skip)]
    due: Option<Instant>,
}

impl Job {
    fn is_due(&self) -> bool {
        !self.recording && self.due.is_none_or(|t| t <= Instant::now())
    }
}

/// Dernier résultat d'une file : réussite et texte.
type Outcome = Option<(bool, String)>;

#[derive(Default)]
struct State {
    cfg: FtpCfg,
    now: Option<NowPlaying>,
    /// Moment du prochain envoi du titre ; `None` quand il est à jour.
    now_due: Option<Instant>,
    now_status: Outcome,
    jobs: Vec<Job>,
    next_id: u64,
    /// Fichier en cours d'envoi et sa taille.
    sending: Option<(String, u64)>,
    file_status: Outcome,
    testing: bool,
    test: Outcome,
    /// Liste sauvegardée des fichiers à envoyer ; absente pour une simple capture d'écran.
    store: Option<PathBuf>,
}

impl State {
    fn persist(&self) {
        if let Some(p) = &self.store {
            if let Err(e) = crate::model::write_atomic(p, &self.jobs) {
                crate::logger::log("ERROR", &format!("File d'envoi FTP non sauvée : {e}"));
            }
        }
    }
    fn add(&mut self, path: &Path, kind: Kind, recording: bool) -> u64 {
        self.next_id += 1;
        // Un fichier réécrit remplace sa version précédente dans la file.
        self.jobs.retain(|j| j.path != path);
        self.jobs.push(Job { id: self.next_id, path: path.to_path_buf(), kind, recording, attempts: 0, due: None });
        self.persist();
        self.next_id
    }
}

/// Vue de l'état pour l'interface.
pub struct FtpStatus {
    pub now: Outcome,
    pub files: Outcome,
    pub sending: Option<String>,
    pub waiting: usize,
    pub testing: bool,
    pub test: Outcome,
}

#[derive(Clone)]
pub struct Ftp {
    st: Arc<Mutex<State>>,
    sent: Arc<AtomicU64>,
}

impl Ftp {
    /// `run` : faux pour une capture d'écran, où rien ne doit partir.
    pub fn new(cfg: &FtpCfg, run: bool) -> Self {
        Self::with_store(cfg, run.then(|| crate::model::sections_dir().join("ftp_queue.json")))
    }

    fn with_store(cfg: &FtpCfg, store: Option<PathBuf>) -> Self {
        let mut st = State { cfg: cfg.clone(), ..Default::default() };
        if let Some(p) = store {
            st.jobs = crate::model::read_json::<Vec<Job>>(&p).unwrap_or_default();
            for j in &mut st.jobs {
                st.next_id += 1;
                j.id = st.next_id;
            }
            st.store = Some(p);
        }
        let run = st.store.is_some();
        let ftp = Ftp { st: Arc::new(Mutex::new(st)), sent: Default::default() };
        if run {
            let f = ftp.clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(POLL);
                f.step_now();
            });
            let f = ftp.clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(POLL);
                f.step_files();
            });
        }
        ftp
    }

    /// Applique les réglages ; tout ce qui attendait repart aussitôt avec les nouveaux.
    pub fn set_cfg(&self, cfg: &FtpCfg) {
        let mut s = self.st.whole();
        if s.cfg == *cfg {
            return;
        }
        s.cfg = cfg.clone();
        s.now_due = s.now.is_some().then(Instant::now);
        for j in &mut s.jobs {
            j.due = None;
        }
    }

    pub fn applied(&self, cfg: &FtpCfg) -> bool {
        self.st.whole().cfg == *cfg
    }

    pub fn set_now(&self, n: NowPlaying) {
        let mut s = self.st.whole();
        s.now = Some(n);
        s.now_due = Some(Instant::now());
    }

    pub fn wants_pige(&self) -> bool {
        let s = self.st.whole();
        s.cfg.ready() && s.cfg.send_pige
    }

    pub fn wants_scheduled(&self) -> bool {
        self.st.whole().cfg.ready()
    }

    /// Suit un fichier qui commence à s'écrire ; il part une fois fermé (`Pending::finish`).
    pub fn track(&self, path: &Path, kind: Kind, wanted: bool) -> Pending {
        let id = wanted.then(|| self.st.whole().add(path, kind, true));
        Pending { ftp: self.clone(), path: path.to_path_buf(), kind, id }
    }

    /// Oublie les fichiers en attente (ceux en cours d'enregistrement restent suivis).
    pub fn clear_waiting(&self) {
        let mut s = self.st.whole();
        s.jobs.retain(|j| j.recording);
        s.file_status = None;
        s.persist();
    }

    pub fn status(&self) -> FtpStatus {
        let s = self.st.whole();
        FtpStatus {
            now: s.now_status.clone(),
            files: s.file_status.clone(),
            sending: s.sending.as_ref().map(|(n, len)| {
                let pct = (self.sent.load(Ordering::Relaxed) * 100 / (*len).max(1)).min(100);
                tf!("Envoi de {n} ({pct} %)")
            }),
            waiting: s.jobs.iter().filter(|j| !j.recording).count(),
            testing: s.testing,
            test: s.test.clone(),
        }
    }

    pub fn clear_test(&self) {
        self.st.whole().test = None;
    }

    /// Vérifie la connexion et l'écriture dans chaque dossier utile, en tâche de fond.
    pub fn start_test(&self, cfg: &FtpCfg) {
        {
            let mut s = self.st.whole();
            if s.testing {
                return;
            }
            s.testing = true;
            s.test = None;
        }
        let (st, cfg) = (self.st.clone(), cfg.clone());
        std::thread::spawn(move || {
            let r = test(&cfg);
            let mut s = st.whole();
            s.testing = false;
            s.test = Some(match r {
                Ok(()) => (true, t!("Connexion réussie, écriture autorisée").into()),
                Err(e) => (false, e),
            });
        });
    }

    fn step_now(&self) {
        let (cfg, now) = {
            let mut s = self.st.whole();
            let due = s.now_due.is_some_and(|t| t <= Instant::now());
            if !due || !s.cfg.ready() || !(s.cfg.send_title || s.cfg.send_cover) {
                return;
            }
            let Some(n) = s.now.clone() else { return };
            s.now_due = None;
            (s.cfg.clone(), n)
        };
        let text = now.text(&cfg.title_template);
        let r = send_now(&cfg, &now, &text);
        let mut s = self.st.whole();
        s.now_status = Some(match r {
            Ok(()) => {
                crate::logger::log("FTP", &format!("À l'antenne envoyé : {text}"));
                (true, tf!("{}  Envoyé : {text}", hour()))
            }
            Err(e) => {
                crate::logger::log("ERROR", &format!("FTP, titre en cours : {e}"));
                // Un nouveau titre arrivé entre-temps garde sa propre échéance.
                s.now_due.get_or_insert(Instant::now() + Duration::from_secs(30));
                (false, format!("{}  {e}", hour()))
            }
        });
    }

    fn step_files(&self) {
        let (cfg, job) = {
            let s = self.st.whole();
            if !s.cfg.ready() {
                return;
            }
            let Some(j) = s.jobs.iter().find(|j| j.is_due()) else { return };
            (s.cfg.clone(), j.clone())
        };
        let name = job.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let len = std::fs::metadata(&job.path).map(|m| m.len());
        // Un disque débranché n'est pas un fichier effacé : dans ce cas, on réessaiera.
        let gone = len.is_err() && job.path.parent().is_some_and(|d| d.is_dir());
        let r = match len {
            _ if gone => Err(t!("fichier introuvable, envoi abandonné").to_string()),
            Err(e) => Err(tf!("fichier inaccessible : {e}")),
            Ok(0) => Err(t!("fichier vide, envoi abandonné").into()),
            Ok(n) => {
                self.sent.store(0, Ordering::Relaxed);
                self.st.whole().sending = Some((name.clone(), n));
                send_file(&cfg, &job, &name, n, &self.sent)
            }
        };
        let drop_job = r.is_ok() || gone || std::fs::metadata(&job.path).is_ok_and(|m| m.len() == 0);
        let mut s = self.st.whole();
        s.sending = None;
        if drop_job {
            s.jobs.retain(|j| j.id != job.id);
            s.persist();
        } else if let Some(j) = s.jobs.iter_mut().find(|j| j.id == job.id) {
            j.attempts += 1;
            j.due = Some(Instant::now() + Duration::from_secs((30 * j.attempts as u64).min(600)));
        }
        s.file_status = Some(match r {
            Ok(()) => {
                crate::logger::log("FTP", &format!("Fichier envoyé : {name}"));
                (true, tf!("{}  Envoyé : {name}", hour()))
            }
            Err(e) => {
                crate::logger::log("ERROR", &format!("FTP, {name} : {e}"));
                (false, format!("{}  {name} : {e}", hour()))
            }
        });
    }
}

/// Fichier en cours d'écriture, à envoyer une fois fermé.
pub struct Pending {
    ftp: Ftp,
    path: PathBuf,
    kind: Kind,
    id: Option<u64>,
}

impl Pending {
    /// Le fichier est fermé. `wanted` : le réglage à cet instant, qui a pu changer entre-temps.
    pub fn finish(self, wanted: bool) {
        let mut s = self.ftp.st.whole();
        match (self.id, wanted) {
            (Some(id), true) => {
                if let Some(j) = s.jobs.iter_mut().find(|j| j.id == id) {
                    j.recording = false;
                }
            }
            (None, true) => {
                s.add(&self.path, self.kind, false);
            }
            (Some(id), false) => {
                s.jobs.retain(|j| j.id != id);
                s.persist();
            }
            (None, false) => {}
        }
    }
}

fn hour() -> String {
    crate::ntp::now().format("%H:%M:%S").to_string()
}

// ---------------------------------------------------------------- Protocole

fn explain(e: FtpError) -> String {
    use std::io::ErrorKind::*;
    match e {
        FtpError::UnexpectedResponse(r) => {
            let body = String::from_utf8_lossy(&r.body).trim().to_string();
            if r.status == Status::NotLoggedIn {
                tf!("identifiant ou mot de passe refusé ({body})")
            } else {
                tf!("refus du serveur ({body})")
            }
        }
        FtpError::ConnectionError(e) => {
            let text = e.to_string();
            if text.contains("certificate") {
                return tf!("certificat du serveur refusé ({text})");
            }
            match e.kind() {
                TimedOut | WouldBlock => t!("le serveur ne répond pas").into(),
                ConnectionRefused => t!("connexion refusée par le serveur").into(),
                _ => tf!("connexion interrompue ({text})"),
            }
        }
        e => e.to_string(),
    }
}

/// Accepte n'importe quel certificat : la liaison est chiffrée, mais le serveur n'est pas vérifié.
#[derive(Debug)]
struct AnyCert(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for AnyCert {
    fn verify_server_cert(
        &self,
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &[rustls::pki_types::CertificateDer<'_>],
        _: &rustls::pki_types::ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &rustls::pki_types::CertificateDer<'_>,
        d: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &rustls::pki_types::CertificateDer<'_>,
        d: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// Réglage TLS partagé par toutes les connexions : beaucoup de serveurs exigent que le transfert
/// reprenne la session TLS de la connexion de commande.
pub(crate) fn tls_config(any_cert: bool) -> Result<Arc<rustls::ClientConfig>, String> {
    static CFG: [OnceLock<Arc<rustls::ClientConfig>>; 2] = [OnceLock::new(), OnceLock::new()];
    let slot = &CFG[any_cert as usize];
    if let Some(c) = slot.get() {
        return Ok(c.clone());
    }
    // Seul défaut signalé de « ring » : pas de chiffrement post-quantique, sans effet pour le FTPS.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let b = rustls::ClientConfig::builder_with_provider(provider.clone()).with_safe_default_protocol_versions().map_err(|e| e.to_string())?;
    let cfg = if any_cert {
        b.dangerous().with_custom_certificate_verifier(Arc::new(AnyCert(provider))).with_no_client_auth()
    } else {
        let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        b.with_root_certificates(roots).with_no_client_auth()
    };
    Ok(slot.get_or_init(|| Arc::new(cfg)).clone())
}

fn open_socket(addr: &std::net::SocketAddr) -> std::io::Result<TcpStream> {
    let s = TcpStream::connect_timeout(addr, CONNECT_TIMEOUT)?;
    s.set_read_timeout(Some(IO_TIMEOUT))?;
    s.set_write_timeout(Some(IO_TIMEOUT))?;
    Ok(s)
}

fn connect(cfg: &FtpCfg) -> Result<RustlsFtpStream, String> {
    let host = cfg.host_name();
    if host.is_empty() {
        return Err(t!("adresse du serveur manquante").into());
    }
    let addrs = (host, cfg.port).to_socket_addrs().map_err(|_| tf!("serveur « {host} » introuvable"))?;
    let mut last = tf!("serveur « {host} » introuvable");
    let mut sock = None;
    for a in addrs {
        match open_socket(&a) {
            Ok(s) => {
                sock = Some((s, a));
                break;
            }
            Err(e) => last = explain(FtpError::ConnectionError(e)),
        }
    }
    let (sock, addr) = sock.ok_or(last)?;
    let mut ftp = RustlsFtpStream::connect_with_stream(sock)
        .map_err(explain)?
        .passive_stream_builder(|a| open_socket(&a).map_err(FtpError::ConnectionError));
    ftp.set_mode(if addr.is_ipv6() { Mode::ExtendedPassive } else { Mode::Passive });
    // Derrière une box, le serveur annonce parfois son adresse privée.
    ftp.set_passive_nat_workaround(true);
    if cfg.tls {
        ftp = ftp.into_secure(RustlsConnector::from(tls_config(cfg.any_cert)?), host).map_err(explain)?;
    }
    let user = if cfg.user.trim().is_empty() { "anonymous" } else { cfg.user.trim() };
    ftp.login(user, cfg.password.as_str()).map_err(explain)?;
    // Facultatif : certains serveurs en ont besoin pour les noms accentués.
    let _ = ftp.custom_command("OPTS UTF8 ON", &[Status::CommandOk]);
    ftp.transfer_type(FileType::Binary).map_err(explain)?;
    Ok(ftp)
}

/// Se place dans un dossier distant, en le créant au besoin.
fn enter(ftp: &mut RustlsFtpStream, dir: &str) -> Result<(), String> {
    let dir = dir.trim().replace('\\', "/");
    if dir.is_empty() || ftp.cwd(&dir).is_ok() {
        return Ok(());
    }
    let fail = |e| tf!("dossier distant « {dir} » : {}", explain(e));
    if dir.starts_with('/') {
        ftp.cwd("/").map_err(fail)?;
    }
    for part in dir.split('/').filter(|p| !p.is_empty()) {
        if ftp.cwd(part).is_err() {
            let made = ftp.mkdir(part);
            ftp.cwd(part).map_err(|e| fail(made.err().unwrap_or(e)))?;
        }
    }
    Ok(())
}

/// Envoie sous un nom provisoire puis renomme : le site ne lit jamais un fichier à moitié écrit.
/// `already` : taille attendue d'un envoi précédent dont la confirmation s'est perdue.
fn put(ftp: &mut RustlsFtpStream, name: &str, data: &mut impl Read, already: Option<u64>) -> Result<(), String> {
    let tmp = format!("{name}.part");
    let there = already.is_some_and(|n| ftp.size(&tmp).is_ok_and(|s| s as u64 == n));
    if !there {
        ftp.put_file(&tmp, data).map_err(explain)?;
    }
    if ftp.rename(tmp.as_str(), name).is_err() {
        // Des serveurs refusent de renommer vers un fichier existant.
        let _ = ftp.rm(name);
        ftp.rename(tmp.as_str(), name).map_err(explain)?;
    }
    Ok(())
}

struct Counted<'a, R>(R, &'a AtomicU64);

impl<R: Read> Read for Counted<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.0.read(buf)?;
        self.1.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

fn send_file(cfg: &FtpCfg, job: &Job, name: &str, len: u64, sent: &AtomicU64) -> Result<(), String> {
    let file = std::fs::File::open(&job.path).map_err(|e| tf!("fichier inaccessible : {e}"))?;
    let mut ftp = connect(cfg)?;
    enter(&mut ftp, if job.kind == Kind::Pige { &cfg.pige_dir } else { &cfg.rec_dir })?;
    put(&mut ftp, name, &mut Counted(file, sent), (job.attempts > 0).then_some(len))?;
    let _ = ftp.quit();
    Ok(())
}

fn or_default<'a>(name: &'a str, default: &'a str) -> &'a str {
    if name.trim().is_empty() { default } else { name.trim() }
}

/// Pochette du fichier, sinon image par défaut, à la taille et au format du nom distant.
fn cover(cfg: &FtpCfg, path: &str, name: &str) -> Option<Vec<u8>> {
    let moved = (!Path::new(path).exists()).then(|| crate::audio::find_moved(path)).flatten();
    let own = crate::views::extract_cover_bytes(moved.as_deref().unwrap_or(path)).and_then(|b| image::load_from_memory(&b).ok());
    let img = own.or_else(|| image::load_from_memory(&std::fs::read(cfg.cover_default.trim()).ok()?).ok())?;
    let img = if img.width().max(img.height()) > COVER_MAX { img.thumbnail(COVER_MAX, COVER_MAX) } else { img };
    let png = name.to_lowercase().ends_with(".png");
    let mut out = std::io::Cursor::new(vec![]);
    let fmt = if png { image::ImageFormat::Png } else { image::ImageFormat::Jpeg };
    image::DynamicImage::ImageRgb8(img.to_rgb8()).write_to(&mut out, fmt).ok()?;
    Some(out.into_inner())
}

fn send_now(cfg: &FtpCfg, now: &NowPlaying, text: &str) -> Result<(), String> {
    let cover_name = or_default(&cfg.cover_file, "pochette.jpg");
    let img = if cfg.send_cover { cover(cfg, &now.path, cover_name) } else { None };
    let mut ftp = connect(cfg)?;
    enter(&mut ftp, &cfg.now_dir)?;
    // La pochette d'abord : quand le titre change, elle est déjà la bonne.
    if let Some(img) = img {
        put(&mut ftp, cover_name, &mut img.as_slice(), None)?;
    } else if cfg.send_cover {
        // Mieux vaut aucune pochette que celle de la chanson d'avant.
        let _ = ftp.rm(cover_name);
    }
    if cfg.send_title {
        put(&mut ftp, or_default(&cfg.title_file, "titre.txt"), &mut text.as_bytes(), None)?;
    }
    let _ = ftp.quit();
    Ok(())
}

fn test(cfg: &FtpCfg) -> Result<(), String> {
    let mut dirs = vec![&cfg.rec_dir];
    if cfg.send_title || cfg.send_cover {
        dirs.push(&cfg.now_dir);
    }
    if cfg.send_pige {
        dirs.push(&cfg.pige_dir);
    }
    for d in dirs {
        // Une connexion par dossier : chacun part du dossier d'accueil du compte.
        let mut ftp = connect(cfg)?;
        enter(&mut ftp, d)?;
        put(&mut ftp, "rtone-test.txt", &mut "RT One".as_bytes(), None).map_err(|e| tf!("écriture impossible : {e}"))?;
        ftp.rm("rtone-test.txt").map_err(explain)?;
        let _ = ftp.quit();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rtone_ftp_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn wait(what: &str, ok: impl Fn() -> bool) {
        let t = Instant::now();
        while !ok() {
            assert!(t.elapsed() < Duration::from_secs(20), "{what}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn adresse_et_titre() {
        let host = |h: &str| FtpCfg { host: h.into(), ..Default::default() }.host_name().to_string();
        assert_eq!(host(" ftp://ftp.site.fr/www/ "), "ftp.site.fr");
        assert_eq!(host("ftp.site.fr"), "ftp.site.fr");
        let n = NowPlaying { title: "Flash info".into(), ..Default::default() };
        assert_eq!(n.text("%artist% - %title%"), "Flash info");
        let n = NowPlaying { artist: "A".into(), ..n };
        assert_eq!(n.text("%artist% - %title%"), "A - Flash info");
    }

    /// Seuls les fichiers terminés et voulus partent, et la file survit à un redémarrage.
    #[test]
    fn file_d_attente() {
        let d = temp("file");
        let (store, a, b) = (d.join("q.json"), d.join("a.wav"), d.join("b.wav"));
        let ftp = Ftp::with_store(&FtpCfg::default(), Some(store.clone()));
        let pa = ftp.track(&a, Kind::Pige, true);
        let pb = ftp.track(&b, Kind::Scheduled, true);
        assert_eq!(ftp.status().waiting, 0);
        pb.finish(false);
        assert_eq!(Ftp::with_store(&FtpCfg::default(), Some(store.clone())).status().waiting, 1);
        pa.finish(true);
        ftp.track(&b, Kind::Scheduled, false).finish(true);
        ftp.track(&b, Kind::Scheduled, false).finish(true);
        assert_eq!(ftp.status().waiting, 2);
        ftp.clear_waiting();
        assert_eq!(Ftp::with_store(&FtpCfg::default(), Some(store)).status().waiting, 0);
        let _ = std::fs::remove_dir_all(d);
    }

    /// Contre un vrai serveur : RTONE_FTP=port:tls:dossier_servi, compte radio / secret.
    #[test]
    #[ignore = "demande un serveur FTP local"]
    fn envoi_reel() {
        let env = std::env::var("RTONE_FTP").unwrap();
        let p: Vec<&str> = env.splitn(3, ':').collect();
        let root = PathBuf::from(p[2]);
        let d = temp("reel");
        let good = FtpCfg {
            enabled: true,
            host: "127.0.0.1".into(),
            port: p[0].parse().unwrap(),
            user: "radio".into(),
            password: "secret".into(),
            tls: p[1] == "1",
            any_cert: true,
            now_dir: "/site/direct".into(),
            send_pige: true,
            pige_dir: "pige/à garder".into(),
            ..Default::default()
        };
        test(&good).unwrap();
        assert!(test(&FtpCfg { password: "faux".into(), ..good.clone() }).unwrap_err().contains("refusé"));
        if good.tls {
            assert!(test(&FtpCfg { any_cert: false, ..good.clone() }).unwrap_err().contains("certificat"));
        }

        // Un MP3 réduit à son étiquette ID3 et sa pochette.
        let mut png = std::io::Cursor::new(vec![]);
        image::DynamicImage::new_rgb8(900, 900).write_to(&mut png, image::ImageFormat::Png).unwrap();
        let mut frame = b"\0image/png\0\x03\0".to_vec();
        frame.extend(png.into_inner());
        let ss = |n: usize| [(n >> 21) as u8 & 127, (n >> 14) as u8 & 127, (n >> 7) as u8 & 127, n as u8 & 127];
        let mut mp3 = b"ID3\x04\0\0".to_vec();
        mp3.extend(ss(frame.len() + 10));
        mp3.extend(b"APIC");
        mp3.extend(ss(frame.len()));
        mp3.extend([0, 0]);
        mp3.extend(frame);
        std::fs::write(d.join("s.mp3"), mp3).unwrap();

        // Démarre avec un mauvais mot de passe : rien ne se perd, tout part une fois corrigé.
        let ftp = Ftp::with_store(&FtpCfg { password: "faux".into(), ..good.clone() }, Some(d.join("q.json")));
        let song = NowPlaying { artist: "Émile".into(), title: "Été".into(), path: d.join("s.mp3").to_string_lossy().into(), ..Default::default() };
        ftp.set_now(song.clone());
        let big: Vec<u8> = (0..30_000_000u32).map(|i| (i * 7) as u8).collect();
        let (pige, prog) = (d.join("Pige_1.wav"), d.join("Émission.wav"));
        let pend = ftp.track(&pige, Kind::Pige, true);
        std::fs::write(&pige, &big).unwrap();
        std::fs::write(&prog, b"\r\n\n\r").unwrap();
        pend.finish(true);
        ftp.track(&prog, Kind::Scheduled, true).finish(true);
        wait("échec attendu", || ftp.status().files.is_some() && ftp.status().now.is_some());
        assert!(!ftp.status().files.unwrap().0 && ftp.status().waiting == 2);
        ftp.set_cfg(&good);
        wait("fichiers envoyés", || ftp.status().waiting == 0);
        let now = root.join("site/direct");
        wait("titre envoyé", || std::fs::read_to_string(now.join("titre.txt")).is_ok_and(|t| t == "Émile - Été"));
        assert!(std::fs::read(root.join("pige/à garder/Pige_1.wav")).unwrap() == big);
        assert_eq!(std::fs::read(root.join("enregistrements/Émission.wav")).unwrap(), b"\r\n\n\r");
        assert_eq!(image::open(now.join("pochette.jpg")).unwrap().width(), COVER_MAX);

        // Chanson suivante, sans pochette : le titre est remplacé et l'ancienne image disparaît.
        ftp.set_now(NowPlaying { title: "Suite".into(), path: String::new(), ..song });
        wait("titre remplacé", || std::fs::read_to_string(now.join("titre.txt")).is_ok_and(|t| t == "Émile - Suite"));
        assert!(!now.join("pochette.jpg").exists());
        assert_eq!(std::fs::read_dir(&now).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(d);
    }
}
