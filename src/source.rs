//! Liaison d'un encodeur avec son serveur (Icecast, Shoutcast 1 et 2).
//!
//! RT One se présente lui-même au serveur ; ffmpeg ne fait que compresser le son. ffmpeg refuse en
//! effet le point de montage « / », celui des entrées directes d'AzuraCast (Liquidsoap), il ne
//! parle pas la langue des Shoutcast, et ne dit pas ce que le serveur a répondu.

use crate::guard::Whole;
use crate::streaming::{EncoderCfg, ServerKind, SignalWatch, WebcastCfg};
use base64::Engine;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const CONNECT: Duration = Duration::from_secs(6);
const ANSWER: Duration = Duration::from_secs(8);
/// Serveur figé : plus rien ne passe pendant ce temps.
const STUCK: Duration = Duration::from_secs(15);
/// Envoi retenu au point que les auditeurs peuvent l'entendre : noté au journal.
const SLOW: Duration = Duration::from_secs(2);
/// Une coupure plus rapide que cela n'est pas une panne de réseau : le serveur n'a pas voulu du son.
const TOO_SHORT: Duration = Duration::from_secs(6);
/// Liquidsoap dit oui avant de couper s'il a déjà une source : « Connecté » attend que le son passe.
const PROOF: Duration = Duration::from_secs(2);

// ---------------------------------------------------------------- État affiché

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Connecting,
    Connected,
    Failed,
}

/// Où en est la liaison d'un encodeur, partagé avec l'écran.
pub struct Link {
    state: AtomicU8,
    since: Mutex<Option<Instant>>,
    pub text: Arc<Mutex<String>>,
}

impl Link {
    pub fn new() -> Arc<Self> {
        Arc::new(Self { state: AtomicU8::new(0), since: Mutex::new(None), text: Arc::new(Mutex::new(t!("Connexion en cours...").into())) })
    }
    /// Pour une capture.
    pub fn sample(s: State, text: String) -> Arc<Self> {
        let l = Self::new();
        l.set(s, text);
        l
    }
    pub fn state(&self) -> State {
        match self.state.load(Ordering::Relaxed) {
            0 => State::Connecting,
            1 => State::Connected,
            _ => State::Failed,
        }
    }
    /// Depuis quand le serveur reçoit le son ; `None` s'il ne le reçoit pas.
    pub fn since(&self) -> Option<Instant> {
        *self.since.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn set(&self, s: State, text: String) {
        *self.since.lock().unwrap_or_else(|e| e.into_inner()) = (s == State::Connected).then(Instant::now);
        *self.text.lock().unwrap_or_else(|e| e.into_inner()) = text;
        self.state.store(s as u8, Ordering::Relaxed);
    }
}

// ---------------------------------------------------------------- Destination

#[derive(Clone)]
pub struct Dest {
    kind: ServerKind,
    host: String,
    port: u16,
    mount: String,
    user: String,
    password: String,
    sid: u32,
    tls: bool,
    /// Certificat non reconnu accepté pour ce serveur.
    any_cert: bool,
    content_type: String,
    bitrate: u32,
    name: String,
    description: String,
    genre: String,
    url: String,
}

/// Adresse collée depuis un navigateur : « http://serveur/ » devient « serveur ».
pub fn clean_host(host: &str) -> &str {
    let h = host.trim();
    let h = h.split_once("://").map_or(h, |x| x.1);
    let h = h.split('/').next().unwrap_or(h);
    match h.rsplit_once(':') {
        Some((a, p)) if !a.contains(':') && p.parse::<u16>().is_ok() => a,
        _ => h,
    }
}

/// Une ligne d'en-tête ne contient ni retour à la ligne ni caractère de commande.
fn line(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect::<String>().trim().to_string()
}

impl Dest {
    pub fn new(c: &EncoderCfg, wc: &WebcastCfg) -> Dest {
        let shout = c.kind != ServerKind::Icecast;
        let ct = c.codec.content_type();
        Dest {
            kind: c.kind,
            host: clean_host(&c.host).into(),
            port: c.port,
            mount: format!("/{}", c.mount.trim().trim_start_matches('/')),
            user: c.source_user().into(),
            password: c.password.clone(),
            sid: c.stream_id,
            tls: c.https,
            any_cert: c.any_cert(),
            // Le nom que Shoutcast donne à l'AAC.
            content_type: if shout && ct == "audio/aac" { "audio/aacp" } else { ct }.into(),
            bitrate: if c.codec.lossless() { 0 } else { c.bitrate },
            name: line(&wc.name),
            description: line(&wc.description),
            genre: line(&wc.genre),
            url: line(&wc.homepage),
        }
    }

    pub fn label(&self) -> String {
        match self.kind {
            ServerKind::Icecast => format!("{}:{}{}", self.host, self.port, self.mount),
            ServerKind::Shoutcast2 => format!("{}:{} #{}", self.host, self.port, self.sid),
            _ => format!("{}:{}", self.host, self.port),
        }
    }

    fn mount_path(&self) -> String {
        self.mount.split('/').map(crate::cuert::url_encode).collect::<Vec<_>>().join("/")
    }

    fn request(&self, put: bool) -> String {
        let auth = base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", self.user, self.password));
        let (verb, version) = if put { ("PUT", "1.1") } else { ("SOURCE", "1.0") };
        let mut r = format!("{verb} {} HTTP/{version}\r\nHost: {}:{}\r\nAuthorization: Basic {auth}\r\n", self.mount_path(), self.host, self.port);
        r += &format!("User-Agent: RT One/{}\r\nContent-Type: {}\r\n", env!("CARGO_PKG_VERSION"), self.content_type);
        for (k, v) in [("name", &self.name), ("description", &self.description), ("genre", &self.genre), ("url", &self.url)] {
            if !v.is_empty() {
                r += &format!("Ice-{k}: {v}\r\n");
            }
        }
        r += "Ice-Public: 0\r\n";
        if self.bitrate > 0 {
            r += &format!("Ice-Bitrate: {}\r\n", self.bitrate);
        }
        if put {
            r += "Expect: 100-continue\r\n";
        }
        r + "\r\n"
    }
}

// ---------------------------------------------------------------- Échecs

/// Pourquoi le serveur ne reçoit pas le son.
#[derive(Debug, Clone, PartialEq)]
pub struct Fail {
    pub text: String,
    /// Le serveur a dit non : insister trop vite ferait bannir l'adresse.
    pub refused: bool,
}

fn down(text: impl Into<String>) -> Fail {
    Fail { text: text.into(), refused: false }
}

fn refused(text: impl Into<String>) -> Fail {
    Fail { text: text.into(), refused: true }
}

/// Ce que veut dire la réponse d'un Icecast (ou d'un Liquidsoap).
fn explain(code: u16, answer: &str, d: &Dest) -> Fail {
    let low = answer.to_lowercase();
    let mount = &d.mount;
    match code {
        401 => refused(t!("mot de passe ou utilisateur source refusé (code 401)")),
        403 | 409 if low.contains("in use") || low.contains("taken") || low.contains("already") => {
            down(tf!("le point de montage {mount} est déjà utilisé par une autre source (code {code})"))
        }
        403 if low.contains("content") => refused(t!("le serveur ne prend pas ce codec (code 403)")),
        403 if low.contains("too many") || low.contains("limit") => down(t!("le serveur a déjà toutes ses sources (code 403)")),
        403 => refused(tf!("accès refusé par le serveur (code 403) : utilisateur, mot de passe ou point de montage {mount}")),
        404 => refused(tf!("le point de montage {mount} n'existe pas sur ce serveur (code 404)")),
        415 => refused(t!("le serveur ne prend pas ce codec (code 415)")),
        400 if low.contains("https") => refused(t!("ce port attend une liaison HTTPS : cochez « HTTPS / SSL » (code 400)")),
        300..=399 => refused(tf!("le serveur renvoie vers une autre adresse (code {code}) : vérifiez l'adresse, le port et « HTTPS / SSL »")),
        400 | 405 | 501 => refused(tf!("ce port ne reçoit pas de source Icecast (code {code}) : vérifiez le port et le type de serveur")),
        500..=599 => down(tf!("le serveur est en panne ou indisponible (code {code})")),
        _ => refused(tf!("refusé par le serveur (code {code})")),
    }
}

fn io_fail(e: &std::io::Error, d: &Dest, port: u16) -> Fail {
    let host = &d.host;
    match e.kind() {
        ErrorKind::ConnectionRefused => down(tf!("rien ne répond sur {host}, port {port} (connexion refusée) : mauvais port, ou serveur arrêté")),
        ErrorKind::TimedOut | ErrorKind::WouldBlock => down(tf!("{host}, port {port}, ne répond pas (délai dépassé) : vérifiez l'adresse, le port et le pare-feu")),
        ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted | ErrorKind::BrokenPipe | ErrorKind::UnexpectedEof | ErrorKind::WriteZero => {
            down(tf!("le serveur a coupé la liaison (port {port})"))
        }
        k => down(tf!("liaison impossible avec {host}, port {port} : {k}")),
    }
}

// ---------------------------------------------------------------- Liaison

pub enum Wire {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Wire {
    fn sock(&self) -> &TcpStream {
        match self {
            Wire::Plain(s) => s,
            Wire::Tls(s) => &s.sock,
        }
    }
}

impl Read for Wire {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Wire::Plain(s) => s.read(b),
            Wire::Tls(s) => s.read(b),
        }
    }
}

impl Write for Wire {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        match self {
            Wire::Plain(s) => s.write(b),
            Wire::Tls(s) => s.write(b),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Wire::Plain(s) => s.flush(),
            Wire::Tls(s) => s.flush(),
        }
    }
}

pub struct Conn {
    pub wire: Wire,
    /// Précision à montrer avec « Connecté ».
    pub note: String,
}

fn dial(d: &Dest, port: u16) -> Result<TcpStream, Fail> {
    let host = &d.host;
    let addrs = (host.trim_matches(['[', ']']), port).to_socket_addrs().map_err(|_| down(tf!("adresse introuvable : {host}")))?;
    let mut err = down(tf!("adresse introuvable : {host}"));
    for a in addrs {
        match TcpStream::connect_timeout(&a, CONNECT) {
            Ok(s) => {
                let _ = s.set_nodelay(true);
                let _ = s.set_read_timeout(Some(ANSWER));
                let _ = s.set_write_timeout(Some(STUCK));
                return Ok(s);
            }
            Err(e) => err = io_fail(&e, d, port),
        }
    }
    Err(err)
}

/// Ouvre la liaison. En HTTPS, un certificat inconnu n'est accepté que pour un serveur approuvé dans ses réglages : le
/// mot de passe ne part pas vers un inconnu.
fn open(d: &Dest, port: u16) -> Result<Conn, Fail> {
    if !d.tls {
        return Ok(Conn { wire: Wire::Plain(dial(d, port)?), note: String::new() });
    }
    let mut last = String::new();
    for any in [false, true] {
        let name = rustls::pki_types::ServerName::try_from(d.host.trim_matches(['[', ']']).to_string()).map_err(|e| refused(e.to_string()))?;
        let conn = rustls::ClientConnection::new(crate::ftp::tls_config(any).map_err(refused)?, name).map_err(|e| refused(e.to_string()))?;
        let mut s = rustls::StreamOwned::new(conn, dial(d, port)?);
        let res = loop {
            if !s.conn.is_handshaking() {
                break Ok(());
            }
            if let Err(e) = s.conn.complete_io(&mut s.sock) {
                break Err(e);
            }
        };
        match res {
            Ok(()) => {
                let note = if any { t!("certificat HTTPS non vérifié") } else { "" };
                return Ok(Conn { wire: Wire::Tls(Box::new(s)), note: note.into() });
            }
            Err(e) => {
                let mute = matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock);
                last = if mute { t!("délai dépassé").into() } else { e.to_string() };
                if !last.contains("certificate") {
                    break;
                }
                if !d.any_cert {
                    return Err(refused(t!("le certificat HTTPS de ce serveur n'est pas reconnu, le mot de passe n'a pas été envoyé. Si c'est bien le vôtre, cochez « Accepter le certificat de ce serveur » dans les réglages de l'encodeur")));
                }
            }
        }
    }
    Err(refused(tf!("liaison HTTPS impossible sur ce port ({last}) : décochez « HTTPS / SSL » si le serveur n'en a pas")))
}

/// Lit l'en-tête d'une réponse. `Err` : le serveur s'est tu ou a coupé avant la fin.
fn read_head(w: &mut Wire, max: Duration) -> Result<String, std::io::Error> {
    let _ = w.sock().set_read_timeout(Some(max));
    let (t0, mut got, mut b) = (Instant::now(), vec![], [0u8; 1]);
    while !got.ends_with(b"\r\n\r\n") && !got.ends_with(b"\n\n") && got.len() < 8192 {
        match w.read(&mut b) {
            Ok(0) => break,
            Ok(_) => got.push(b[0]),
            Err(e) if got.is_empty() => return Err(e),
            Err(_) => break,
        }
        if t0.elapsed() > max {
            break;
        }
    }
    if got.is_empty() {
        return Err(ErrorKind::UnexpectedEof.into());
    }
    Ok(String::from_utf8_lossy(&got).to_string())
}

/// Suite d'une réponse de refus : c'est là qu'Icecast dit pourquoi.
fn read_rest(w: &mut Wire) -> String {
    let _ = w.sock().set_read_timeout(Some(Duration::from_millis(700)));
    let (mut got, mut b) = (vec![], [0u8; 1024]);
    while got.len() < 4096 {
        match w.read(&mut b) {
            Ok(n) if n > 0 => got.extend_from_slice(&b[..n]),
            _ => break,
        }
    }
    String::from_utf8_lossy(&got).to_string()
}

fn code(head: &str) -> Option<u16> {
    let mut w = head.lines().next()?.split_whitespace();
    (w.next()?.starts_with("HTTP/") || head.starts_with("ICY")).then(|| w.next()?.parse().ok())?
}

fn icecast(d: &Dest) -> Result<Conn, Fail> {
    // SOURCE est compris de tous les Icecast et de Liquidsoap ; derrière un serveur web, seul PUT passe.
    let mut first: Option<Fail> = None;
    for put in if d.tls { [true, false] } else { [false, true] } {
        let mut c = open(d, d.port)?;
        let sent = c.wire.write_all(d.request(put).as_bytes()).and_then(|_| c.wire.flush());
        let fail = match sent.and_then(|_| read_head(&mut c.wire, ANSWER)) {
            Ok(head) => match code(&head) {
                Some(100 | 200) => {
                    if let Some(s) = head.lines().find_map(|l| l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case("server"))) {
                        let s: String = line(s.1).chars().take(40).collect();
                        c.note = if c.note.is_empty() { s } else { format!("{s}, {}", c.note) };
                    }
                    return Ok(c);
                }
                Some(n) => {
                    let all = head + &read_rest(&mut c.wire);
                    let f = explain(n, &all, d);
                    if !matches!(n, 300..=399 | 400 | 405 | 501) {
                        return Err(f);
                    }
                    f
                }
                None => refused(t!("ce port ne répond pas comme un Icecast : vérifiez le port et le type de serveur")),
            },
            Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => return Err(io_fail(&e, d, d.port)),
            Err(e) => io_fail(&e, d, d.port),
        };
        first.get_or_insert(fail);
    }
    Err(first.unwrap_or_else(|| down(t!("aucune réponse"))))
}

/// Shoutcast : le mot de passe, « OK2 », puis la présentation. Le son se reçoit sur la porte qui suit
/// celle des pages, mais certains hébergeurs donnent directement cette porte-là.
fn shoutcast(d: &Dest) -> Result<Conn, Fail> {
    let ports: Vec<u16> = d.port.checked_add(1).into_iter().chain([d.port]).collect();
    let pw = if d.kind == ServerKind::Shoutcast2 { format!("{}:#{}", d.password, d.sid) } else { d.password.clone() };
    let mut fails: Vec<Fail> = vec![];
    for &port in &ports {
        let mut c = match open(d, port) {
            Ok(c) => c,
            Err(f) => {
                fails.push(f);
                continue;
            }
        };
        let sent = c.wire.write_all(format!("{}\r\n", line(&pw)).as_bytes()).and_then(|_| c.wire.flush());
        let head = match sent.and_then(|_| read_head_line(&mut c.wire)) {
            Ok(h) => h,
            Err(e) => {
                fails.push(io_fail(&e, d, port));
                continue;
            }
        };
        let low = head.to_lowercase();
        if low.starts_with("ok") {
            let mut r = format!("icy-name:{}\r\nicy-genre:{}\r\nicy-url:{}\r\nicy-pub:0\r\n", d.name, d.genre, d.url);
            if d.bitrate > 0 {
                r += &format!("icy-br:{}\r\n", d.bitrate);
            }
            r += &format!("content-type:{}\r\n\r\n", d.content_type);
            c.wire.write_all(r.as_bytes()).and_then(|_| c.wire.flush()).map_err(|e| io_fail(&e, d, port))?;
            let s = tf!("port {port}");
            c.note = if c.note.is_empty() { s } else { format!("{s}, {}", c.note) };
            return Ok(c);
        }
        let said: String = line(head.lines().next().unwrap_or("")).chars().take(80).collect();
        fails.push(if low.contains("password") {
            let what = if d.kind == ServerKind::Shoutcast2 { t!("mot de passe ou Stream ID refusé") } else { t!("mot de passe refusé") };
            refused(tf!("{what} par le Shoutcast (port {port} : « {said} »)"))
        } else if low.contains("in use") || low.contains("already") {
            down(tf!("ce flux Shoutcast reçoit déjà une autre source (port {port} : « {said} »)"))
        } else {
            // Une page web, ou une réponse inconnue : ce n'est pas la porte du son.
            down(tf!("le port {port} n'est pas l'entrée d'un Shoutcast (« {said} »)"))
        });
    }
    if let [a, b] = ports[..] {
        if !fails.iter().any(|f| f.refused || f.text.contains('«')) {
            let host = &d.host;
            return Err(down(tf!("aucun Shoutcast ne répond sur {host}, ni sur le port {b} ni sur le port {a} : mauvais port, ou serveur arrêté")));
        }
    }
    // Un refus du serveur en dit plus qu'une porte fermée.
    Err(fails.iter().find(|f| f.refused).or(fails.iter().find(|f| f.text.contains('«'))).or(fails.first()).cloned().unwrap_or_else(|| down(t!("aucune réponse"))))
}

fn read_head_line(w: &mut Wire) -> Result<String, std::io::Error> {
    let _ = w.sock().set_read_timeout(Some(Duration::from_secs(4)));
    let (mut got, mut b) = (vec![], [0u8; 1]);
    while !got.ends_with(b"\n") && got.len() < 400 {
        match w.read(&mut b) {
            Ok(0) => break,
            Ok(_) => got.push(b[0]),
            Err(e) if got.is_empty() => return Err(e),
            Err(_) => break,
        }
    }
    if got.is_empty() {
        return Err(ErrorKind::UnexpectedEof.into());
    }
    Ok(String::from_utf8_lossy(&got).to_string())
}

pub fn connect(d: &Dest) -> Result<Conn, Fail> {
    if d.kind == ServerKind::Icecast {
        icecast(d)
    } else {
        shoutcast(d)
    }
}

// ---------------------------------------------------------------- Marche continue

/// Ce qu'il faut pour couper un encodeur, même pendant une connexion.
#[derive(Default)]
pub struct Cut {
    stop: AtomicBool,
    /// Réessayer tout de suite, sans finir l'attente.
    again: AtomicBool,
    child: Mutex<Option<Child>>,
    sock: Mutex<Option<TcpStream>>,
}

impl Cut {
    pub fn of(child: Child) -> Cut {
        Cut { child: Mutex::new(Some(child)), ..Default::default() }
    }
    pub fn cut(&self) {
        self.stop.store(true, Ordering::SeqCst);
        // La liaison d'abord : le point de montage doit être libre si l'encodeur redémarre aussitôt.
        if let Some(s) = self.sock.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = s.shutdown(Shutdown::Both);
        }
        self.kill();
    }
    fn kill(&self) {
        if let Some(mut c) = self.child.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
    pub fn wake(&self) {
        self.again.store(true, Ordering::SeqCst);
    }
    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }
}

pub struct Job {
    pub dest: Dest,
    pub number: usize,
    pub ffmpeg: String,
    /// Arguments de ffmpeg, qui rend le son compressé sur sa sortie.
    pub args: Vec<String>,
    pub link: Arc<Link>,
    pub cut: Arc<Cut>,
    pub signal: Arc<SignalWatch>,
    pub bytes: Arc<AtomicU64>,
}

/// Lance l'encodeur : il se connecte, envoie le son, et se reconnecte tout seul après une coupure.
pub fn launch(job: Job, rx: Receiver<Vec<i16>>, to_bytes: impl Fn(&[i16]) -> Vec<u8> + Send + 'static) {
    let input: Arc<Mutex<Option<ChildStdin>>> = Arc::default();
    {
        // Le son est toujours consommé, même sans serveur : rien ne s'accumule en attendant.
        let (input, signal, cut) = (input.clone(), job.signal.clone(), job.cut.clone());
        std::thread::spawn(move || {
            crate::priority::high();
            while let Ok(v) = rx.recv() {
                signal.update(&v);
                let mut i = input.lock().unwrap_or_else(|e| e.into_inner());
                if i.as_mut().is_some_and(|s| s.write_all(&to_bytes(&v)).is_err()) {
                    *i = None;
                }
                if cut.stopped() {
                    break;
                }
            }
            *input.lock().unwrap_or_else(|e| e.into_inner()) = None;
        });
    }
    std::thread::spawn(move || {
        crate::priority::high();
        let who = format!("Encodeur {} ({})", job.number, job.dest.label());
        let (mut last, mut tries) = (String::new(), 0u64);
        while !job.cut.stopped() {
            let (fail, ok) = turn(&job, &input, &who);
            // ffmpeg d'abord : il libère l'entrée si l'envoi du son y était bloqué.
            job.cut.kill();
            *input.lock().unwrap_or_else(|e| e.into_inner()) = None;
            *job.cut.sock.lock().unwrap_or_else(|e| e.into_inner()) = None;
            if job.cut.stopped() {
                break;
            }
            tries = if ok { 1 } else { tries + 1 };
            let wait = if fail.refused { 60 } else { (5 * tries).min(30) };
            // Une seule ligne au journal tant que la raison ne change pas.
            if fail.text != last || ok {
                crate::logger::log("ERROR", &format!("{who} : {}", fail.text));
                last = fail.text.clone();
            }
            let end = Instant::now() + Duration::from_secs(wait);
            job.cut.again.store(false, Ordering::SeqCst);
            while !job.cut.stopped() && !job.cut.again.load(Ordering::SeqCst) {
                let left = end.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                let (why, secs) = (&fail.text, left.as_secs() + 1);
                job.link.set(State::Failed, tf!("Non connecté : {why}. Nouvel essai dans {secs} s"));
                std::thread::sleep(left.min(Duration::from_millis(250)));
            }
            if !job.cut.stopped() {
                job.link.set(State::Connecting, tf!("Nouvel essai de connexion... ({})", fail.text));
            }
        }
    });
}

/// Une liaison, de la connexion à la coupure. Le booléen dit si elle a tenu.
fn turn(job: &Job, input: &Mutex<Option<ChildStdin>>, who: &str) -> (Fail, bool) {
    let mut c = match connect(&job.dest) {
        Ok(c) => c,
        Err(f) => return (f, false),
    };
    if let Ok(s) = c.wire.sock().try_clone() {
        *job.cut.sock.lock().unwrap_or_else(|e| e.into_inner()) = Some(s);
    }
    let spawned = crate::ffmpeg::encoder_cmd(&job.ffmpeg).args(&job.args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) => return (down(tf!("ffmpeg : {e}")), false),
    };
    crate::priority::encoder(child.id());
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    *job.cut.child.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);
    if job.cut.stopped() {
        return (down(""), false);
    }
    let said = std::thread::spawn(move || {
        let mut v = vec![];
        if let Some(e) = stderr {
            let _ = e.take(20_000).read_to_end(&mut v);
        }
        String::from_utf8_lossy(&v).lines().last().unwrap_or("").trim().to_string()
    });
    *input.lock().unwrap_or_else(|e| e.into_inner()) = stdin;
    let dest = job.dest.label();
    let note = if c.note.is_empty() { String::new() } else { format!(" ({})", c.note) };
    job.link.set(State::Connecting, t!("Accepté par le serveur, envoi du son...").into());
    let mut proven = false;
    let t0 = Instant::now();
    let held = || t0.elapsed() > TOO_SHORT;
    let Some(mut out) = stdout else { return (down("ffmpeg"), false) };
    let mut buf = [0u8; 4096];
    loop {
        let n = match out.read(&mut buf) {
            Ok(n) if n > 0 => n,
            _ => {
                job.cut.kill();
                let why = said.join().unwrap_or_default();
                let f = if why.is_empty() { down(t!("ffmpeg s'est arrêté")) } else { down(tf!("ffmpeg : {why}")) };
                return (f, held());
            }
        };
        let sent = Instant::now();
        let done = c.wire.write_all(&buf[..n]).and_then(|_| c.wire.flush());
        if sent.elapsed() > SLOW {
            crate::priority::late("Encodeur : Internet ou le serveur a retenu l'envoi du son", sent.elapsed());
        }
        if let Err(e) = done {
            let mut f = io_fail(&e, &job.dest, job.dest.port);
            // Ce que le serveur a dit avant de couper.
            let rest = read_rest(&mut c.wire);
            if let Some(n) = code(&rest).filter(|n| *n >= 300) {
                f = explain(n, &rest, &job.dest);
            } else if !held() {
                f = down(t!("le serveur a accepté la connexion puis l'a coupée aussitôt : flux déjà pris par une autre source, codec non accepté, ou serveur relancé"));
            }
            return (f, held());
        }
        job.bytes.fetch_add(n as u64, Ordering::Relaxed);
        if !proven && t0.elapsed() > PROOF {
            proven = true;
            job.link.set(State::Connected, tf!("Connecté au serveur {dest}{note}"));
            crate::logger::log("INFO", &format!("{who} : connecté au serveur{note}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::streaming::Codec;
    use std::net::TcpListener;
    use std::sync::mpsc::channel;

    /// Faux serveur : répond à chaque visiteur selon ses premiers mots, et rend ce qu'il a reçu.
    fn serve(l: TcpListener, answer: impl Fn(&str) -> &'static str + Send + 'static) -> Receiver<String> {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let mut s = s.unwrap();
                let mut b = [0u8; 4096];
                let n = s.read(&mut b).unwrap_or(0);
                let got = String::from_utf8_lossy(&b[..n]).to_string();
                let _ = s.write_all(answer(&got).as_bytes());
                let _ = s.set_read_timeout(Some(Duration::from_millis(400)));
                let more = s.read(&mut b).unwrap_or(0);
                let _ = tx.send(got + &String::from_utf8_lossy(&b[..more]));
            }
        });
        rx
    }

    fn free() -> (TcpListener, u16) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let p = l.local_addr().unwrap().port();
        (l, p)
    }

    fn dest(kind: ServerKind, port: u16, mount: &str) -> Dest {
        let c = EncoderCfg { kind, host: "127.0.0.1".into(), port, mount: mount.into(), password: "mot@pa:sse#1".into(), stream_id: 3, ..Default::default() };
        Dest::new(&c, &WebcastCfg { name: "Ma\r\nRadio".into(), ..Default::default() })
    }

    #[test]
    fn icecast_accepte() {
        let (l, p) = free();
        let rx = serve(l, |_| "HTTP/1.0 200 OK\r\nServer: Icecast 2.4.0\r\n\r\n");
        for (given, sent) in [("/", "/"), ("", "/"), ("live", "/live"), ("/ma radio.mp3", "/ma%20radio.mp3")] {
            let c = connect(&dest(ServerKind::Icecast, p, given)).unwrap_or_else(|e| panic!("{}", e.text));
            assert_eq!(c.note, "Icecast 2.4.0");
            drop(c);
            let got = rx.recv().unwrap();
            assert!(got.starts_with(&format!("SOURCE {sent} HTTP/1.0\r\n")), "{got}");
            assert!(got.contains("Authorization: Basic c291cmNlOm1vdEBwYTpzc2UjMQ==\r\n") && got.contains("Ice-name: MaRadio\r\n"), "{got}");
        }
        // Un serveur qui ne connaît que PUT.
        let (l, p) = free();
        let _rx = serve(l, |g| if g.starts_with("PUT") { "HTTP/1.1 100 Continue\r\n\r\n" } else { "HTTP/1.1 405 Method Not Allowed\r\n\r\n" });
        assert!(connect(&dest(ServerKind::Icecast, p, "/")).is_ok());
    }

    #[test]
    fn icecast_refuse() {
        for (answer, word, no) in [
            ("HTTP/1.0 401 Authentication Required\r\n\r\n", "401", true),
            ("HTTP/1.0 403 Forbidden\r\n\r\nMountpoint in use", "déjà", false),
            ("HTTP/1.0 403 Forbidden\r\n\r\nContent-type not supported", "codec", true),
            ("HTTP/1.0 404 Not found\r\n\r\n", "404", true),
            ("HTTP/1.0 503 Busy\r\n\r\n", "503", false),
            ("HTTP/1.1 400 Bad Request\r\n\r\nThe plain HTTP request was sent to HTTPS port", "HTTPS", true),
            ("SSH-2.0-OpenSSH\r\n\r\n", "Icecast", true),
        ] {
            let (l, p) = free();
            let _rx = serve(l, move |_| answer);
            let f = connect(&dest(ServerKind::Icecast, p, "/live")).err().unwrap();
            assert!(f.text.contains(word) && !f.text.contains("mot@pa"), "{answer} : {}", f.text);
            assert_eq!(f.refused, no, "{answer}");
        }
        let (l, p) = free();
        drop(l);
        assert!(connect(&dest(ServerKind::Icecast, p, "/")).err().unwrap().text.contains(&p.to_string()));
    }

    #[test]
    fn shoutcast_un_et_deux() {
        // La page est sur la porte donnée, le son sur la suivante.
        let (page, son) = std::iter::repeat_with(free).find_map(|(l, p)| Some((l, TcpListener::bind(("127.0.0.1", p.checked_add(1)?)).ok()?))).unwrap();
        let p = page.local_addr().unwrap().port();
        let _page = serve(page, |_| "HTTP/1.0 400 Bad Request\r\n\r\n");
        let rx = serve(son, |g| if g.starts_with("mot@pa:sse#1\r") || g.starts_with("mot@pa:sse#1:#3\r") { "OK2\r\nicy-caps:11\r\n\r\n" } else { "invalid password\r\n" });
        for (kind, first) in [(ServerKind::Shoutcast, "mot@pa:sse#1\r\n"), (ServerKind::Shoutcast2, "mot@pa:sse#1:#3\r\n")] {
            for port in [p, p + 1] {
                let c = connect(&dest(kind, port, "")).unwrap_or_else(|e| panic!("{kind:?} {}", e.text));
                assert!(c.note.contains(&(p + 1).to_string()));
                drop(c);
                let got = rx.recv().unwrap();
                assert!(got.starts_with(first) && got.contains("icy-name:MaRadio\r\n") && got.contains("content-type:audio/mpeg\r\n\r\n"), "{got}");
            }
        }
        let mut bad = dest(ServerKind::Shoutcast2, p, "");
        bad.password = "secret".into();
        let f = connect(&bad).err().unwrap();
        assert!(f.refused && f.text.contains("invalid password") && !f.text.contains("secret"), "{}", f.text);
    }

    /// Internet revient : l'encodeur n'attend pas la fin de son délai.
    #[test]
    fn nouvel_essai_tout_de_suite() {
        let (l, p) = free();
        drop(l);
        let (_tx, rx) = channel();
        let (link, cut) = (Link::new(), Arc::<Cut>::default());
        let job = Job { dest: dest(ServerKind::Icecast, p, "/"), number: 1, ffmpeg: String::new(), args: vec![], link: link.clone(), cut: cut.clone(), signal: SignalWatch::new(), bytes: Arc::default() };
        launch(job, rx, |_| vec![]);
        let t = Instant::now();
        while link.state() != State::Failed && t.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let l = TcpListener::bind(("127.0.0.1", p)).unwrap();
        l.set_nonblocking(true).unwrap();
        cut.wake();
        let t = Instant::now();
        while l.accept().is_err() {
            assert!(t.elapsed() < Duration::from_secs(3), "n'a pas réessayé");
            std::thread::sleep(Duration::from_millis(10));
        }
        cut.cut();
    }

    #[test]
    fn adresse_nettoyee() {
        for (a, b) in [(" radio.fr ", "radio.fr"), ("http://radio.fr:8000/live", "radio.fr"), ("https://radio.fr/", "radio.fr"), ("[::1]", "[::1]"), ("10.0.0.1", "10.0.0.1")] {
            assert_eq!(clean_host(a), b);
        }
    }

    /// Un encodeur complet vers un vrai serveur, avec une note tenue :
    /// `RTONE_SRC="Icecast 127.0.0.1 8000 / motdepasse OggVorbis" cargo test encodeur_reel -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn encodeur_reel() {
        let v = std::env::var("RTONE_SRC").unwrap();
        let v: Vec<&str> = v.split(' ').collect();
        let pick = |s: &str| ServerKind::ALL.into_iter().find(|k| format!("{k:?}") == s).unwrap();
        let codec = Codec::ALL.into_iter().find(|k| format!("{k:?}") == v[5]).unwrap();
        let cfg = EncoderCfg { kind: pick(v[0]), host: v[1].into(), port: v[2].parse().unwrap(), mount: v[3].into(), password: v[4].into(), codec, bitrate: 96, https: std::env::var("RTONE_TLS").is_ok(), ..Default::default() };
        let secs: u64 = std::env::var("RTONE_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(8);
        let (tx, rx) = channel();
        let run = crate::streaming::start_source(&cfg, &WebcastCfg::default(), 0, rx, 44100, 2, "").unwrap();
        let t0 = Instant::now();
        let (mut n, mut last) = (0u64, String::new());
        while t0.elapsed() < Duration::from_secs(secs) {
            while n < t0.elapsed().as_millis() as u64 * 441 / 10 {
                let part: Vec<i16> = (n..n + 441).flat_map(|i| [((i as f32 * 0.0627).sin() * 8000.0) as i16; 2]).collect();
                tx.send(part).unwrap();
                n += 441;
            }
            std::thread::sleep(Duration::from_millis(10));
            let s = run.link.text.whole().clone();
            if s != last {
                println!("{:>5.1} s  {:?}  {s}  [{} octets]", t0.elapsed().as_secs_f32(), run.link.state(), run.bytes.load(Ordering::Relaxed));
                last = s;
            }
        }
        println!("FIN {:?} {} octets", run.link.state(), run.bytes.load(Ordering::Relaxed));
    }

    /// Chaîne complète sans carte son, de l'antenne au serveur. À lancer pendant que d'autres programmes occupent tout
    /// le processeur : `cargo test flux_regulier -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn flux_regulier_sous_charge() {
        let (l, p) = free();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            crate::priority::high();
            let mut s = l.accept().unwrap().0;
            let mut b = [0u8; 4096];
            let _ = s.read(&mut b);
            let _ = s.write_all(b"HTTP/1.0 200 OK\r\n\r\n");
            while let Ok(n @ 1..) = s.read(&mut b) {
                if tx.send((Instant::now(), n)).is_err() {
                    return;
                }
            }
        });
        crate::priority::process();
        let (air, carts) = (crate::audio::Audio::new(false, crate::audio::INTERNAL_OUT), crate::audio::Audio::new(true, ""));
        let mut bus = crate::bus::Bus::default();
        bus.sync(crate::bus::INTERNAL, &air, &carts, true, &Default::default());
        let cfg = EncoderCfg { host: "127.0.0.1".into(), port: p, password: "x".into(), ..Default::default() };
        let _run = crate::streaming::start_encoder(&cfg, &WebcastCfg::default(), 0, &bus).unwrap();
        std::thread::sleep(Duration::from_secs(3));
        let first = rx.try_iter().last().expect("rien reçu").0;
        std::thread::sleep(Duration::from_secs(12));
        let got: Vec<_> = rx.try_iter().collect();
        let (mut last, mut gap) = (first, Duration::ZERO);
        for (t, _) in &got {
            gap = gap.max(*t - last);
            last = *t;
        }
        let sound = got.iter().map(|g| g.1).sum::<usize>() as f64 / (cfg.bitrate as f64 * 125.0);
        let real = (last - first).as_secs_f64();
        println!("{sound:.2} s de son reçues en {real:.2} s, plus long silence {gap:?}");
        assert!((sound - real).abs() < 0.3 && gap < Duration::from_millis(500));
    }
}
