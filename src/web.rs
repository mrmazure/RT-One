//! Application web « RT Link Mobile » (dossier « RT Link Mobile »), servie par RT One lui-même.
//!
//! - Les pages, sur le port du serveur Remote.
//! - HTTPS sur ce même port : un navigateur ne donne le micro qu'à une adresse sécurisée. Le certificat est
//!   fait ici, une fois ; le téléphone avertit donc à la première visite, sauf avec Let's Encrypt (`cert.rs`).
//! - `/api/live/web` : le direct pour un navigateur, qui ne parle que WebSocket. Chaque message est une trame de
//!   `/api/live` (`[genre][contenu]`), relayée telle quelle : le direct reste celui de RT Link.

use crate::guard::Whole;
use crate::remote::{IMA_INDEX_TABLE, IMA_STEP_TABLE};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const FILES: [(&str, &str, &[u8]); 9] = [
    ("/", "text/html; charset=utf-8", include_bytes!("../web/index.html")),
    ("/styles.css", "text/css; charset=utf-8", include_bytes!("../web/styles.css")),
    ("/app.js", "text/javascript; charset=utf-8", include_bytes!("../web/app.js")),
    ("/live-worker.js", "text/javascript; charset=utf-8", include_bytes!("../web/live-worker.js")),
    ("/worklets.js", "text/javascript; charset=utf-8", include_bytes!("../web/worklets.js")),
    ("/sw.js", "text/javascript; charset=utf-8", include_bytes!("../web/sw.js")),
    ("/manifest.json", "application/manifest+json", include_bytes!("../web/manifest.json")),
    ("/icons/icon-192.png", "image/png", include_bytes!("../web/icons/icon-192.png")),
    ("/icons/icon-512.png", "image/png", include_bytes!("../web/icons/icon-512.png")),
];

/// Envoie un fichier de l'application. Faux si ce n'en est pas un.
/// Rien d'extérieur ne s'exécute dans la page. Elle peut parler à un autre RT One : son adresse se tape à la connexion.
const CSP: &str = "default-src 'self'; connect-src 'self' http: https: ws: wss:; media-src 'self' blob: data:; img-src 'self' data: blob:; object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

pub fn page(w: &mut TcpStream, path: &str) -> bool {
    let path = if path == "/index.html" { "/" } else { path };
    let Some((_, mime, bytes)) = FILES.iter().find(|f| f.0 == path) else { return false };
    let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nCache-Control: no-cache\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nContent-Security-Policy: {CSP}\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n", bytes.len());
    let _ = w.write_all(head.as_bytes()).and_then(|_| w.write_all(bytes)).and_then(|_| w.flush());
    true
}

// ---------------------------------------------------------------- HTTPS

/// Le client commence-t-il une liaison chiffrée ? Son premier octet le dit, sans être retiré.
pub fn is_tls(s: &TcpStream) -> bool {
    let mut b = [0u8];
    matches!(s.peek(&mut b), Ok(1)) && b[0] == 0x16
}

fn tls_config() -> Option<Arc<rustls::ServerConfig>> {
    static CFG: OnceLock<Option<Arc<rustls::ServerConfig>>> = OnceLock::new();
    CFG.get_or_init(|| {
        make_config(&crate::model::data_dir()).inspect_err(|e| crate::logger::log("ERROR", &format!("HTTPS de l'application web : {e}"))).ok()
    })
    .clone()
}

/// Certificat gardé d'un lancement à l'autre, pour que le téléphone n'avertisse qu'une fois. Refait avant
/// deux ans : Apple refuse les certificats plus longs.
fn make_config(dir: &std::path::Path) -> Result<Arc<rustls::ServerConfig>, String> {
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    let (cert_file, key_file) = (dir.join("web-cert.der"), dir.join("web-key.der"));
    // `ring` : déjà là pour le FTP, et se compile partout sans outil de plus.
    #[allow(deprecated)]
    let build = |cert: Vec<u8>, key: Vec<u8>| {
        rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .and_then(|b| b.with_no_client_auth().with_single_cert(vec![CertificateDer::from(cert)], PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key))))
            .map(Arc::new)
            .map_err(|e| e.to_string())
    };
    let recent = std::fs::metadata(&cert_file).and_then(|m| m.modified()).ok().is_some_and(|t| t.elapsed().map_or(true, |e| e < Duration::from_secs(700 * 86_400)));
    if let (true, Ok(c), Ok(k)) = (recent, std::fs::read(&cert_file), std::fs::read(&key_file)) {
        if let Ok(cfg) = build(c, k) {
            return Ok(cfg);
        }
    }
    let day = |plus: i64| {
        let d = crate::ntp::now().date_naive() + chrono::Duration::days(plus);
        rcgen::date_time_ymd(chrono::Datelike::year(&d), chrono::Datelike::month(&d) as u8, chrono::Datelike::day(&d) as u8)
    };
    let mut p = rcgen::CertificateParams::new(vec!["localhost".into(), "127.0.0.1".into(), crate::app::local_ip()]).map_err(|e| e.to_string())?;
    p.distinguished_name.push(rcgen::DnType::CommonName, "RT One");
    p.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    (p.not_before, p.not_after) = (day(-1), day(800));
    let key = rcgen::KeyPair::generate().map_err(|e| e.to_string())?;
    let cert = p.self_signed(&key).map_err(|e| e.to_string())?;
    let (cert, key) = (cert.der().to_vec(), key.serialize_der());
    if let Err(e) = write_pair((&key_file, &key), (&cert_file, &cert)) {
        crate::logger::log("WARN", &format!("Certificat de l'application web non gardé : {e}"));
    }
    build(cert, key)
}

fn peers() -> &'static Mutex<std::collections::HashMap<u16, std::net::IpAddr>> {
    static P: OnceLock<Mutex<std::collections::HashMap<u16, std::net::IpAddr>>> = OnceLock::new();
    P.get_or_init(Default::default)
}

/// Client d'une liaison chiffrée, retrouvé par la porte de sa liaison intérieure.
struct Peer(Option<u16>);

impl Peer {
    fn note(back: &TcpStream, client: &TcpStream) -> Self {
        let port = back.local_addr().ok().map(|a| a.port());
        let ip = real_ip(client);
        if let (Some(p), Some(ip), Ok(mut m)) = (port, ip, peers().lock()) {
            m.insert(p, ip);
        }
        Peer(port)
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        if let (Some(p), Ok(mut m)) = (self.0, peers().lock()) {
            m.remove(&p);
        }
    }
}

/// Adresse de celui qui demande, à travers la liaison chiffrée s'il y en a une.
pub fn real_ip(s: &TcpStream) -> Option<std::net::IpAddr> {
    let a = s.peer_addr().ok()?;
    let inner = a.ip().is_loopback().then(|| peers().lock().ok()?.get(&a.port()).copied()).flatten();
    Some(inner.unwrap_or(a.ip()))
}

/// Déchiffre la liaison et la rend au serveur ordinaire, qui ne voit pas la différence.
pub fn tls(mut sock: TcpStream) {
    let Ok(port) = sock.local_addr().map(|a| a.port()) else { return };
    let _ = sock.set_nodelay(true);
    // Dix secondes en tout : une liaison qui traîne exprès ne garde pas sa place.
    let _ = sock.set_read_timeout(Some(Duration::from_secs(5)));
    let since = std::time::Instant::now();
    // Le premier message dit qui demande : le certificat à montrer en dépend.
    let mut first = rustls::server::Acceptor::default();
    let hello = loop {
        if since.elapsed() > Duration::from_secs(10) || !matches!(first.read_tls(&mut sock), Ok(n) if n > 0) {
            return;
        }
        match first.accept() {
            Ok(Some(h)) => break h,
            Ok(None) => {}
            Err((_, mut alert)) => {
                let _ = alert.write_all(&mut sock);
                return;
            }
        }
    };
    let Some(cfg) = crate::cert::pick(real_ip(&sock), &hello.client_hello()).or_else(tls_config) else { return };
    let mut conn = match hello.into_connection(cfg) {
        Ok(c) => c,
        Err((_, mut alert)) => {
            let _ = alert.write_all(&mut sock);
            return;
        }
    };
    while conn.is_handshaking() {
        while conn.wants_write() {
            if conn.write_tls(&mut sock).is_err() {
                return;
            }
        }
        if !conn.is_handshaking() {
            break;
        }
        if since.elapsed() > Duration::from_secs(10) || !matches!(conn.read_tls(&mut sock), Ok(n) if n > 0) || conn.process_new_packets().is_err() {
            // L'erreur de chiffrement est dite au client avant de fermer.
            let _ = conn.write_tls(&mut sock);
            return;
        }
    }
    while conn.wants_write() {
        if conn.write_tls(&mut sock).is_err() {
            return;
        }
    }
    let Ok(mut back) = TcpStream::connect(("127.0.0.1", port)) else { return };
    // Le serveur ordinaire verrait 127.0.0.1 : la vraie adresse est notée avant le premier octet.
    let _peer = Peer::note(&back, &sock);
    let (Ok(out), Ok(mut from_back)) = (sock.try_clone(), back.try_clone()) else { return };
    let _ = back.set_nodelay(true);
    // Fermer une copie ne réveille pas toujours l'autre : la lecture regarde d'elle-même si c'est fini.
    let _ = sock.set_read_timeout(Some(Duration::from_secs(1)));
    let over = Arc::new(AtomicBool::new(false));
    // Toujours pris dans cet ordre : la sortie, puis le chiffrement. Une sortie lente ne bloque pas la voix qui arrive.
    let (out, conn) = (Arc::new(Mutex::new(out)), Arc::new(Mutex::new(conn)));
    let down = {
        let (out, conn, over) = (out.clone(), conn.clone(), over.clone());
        std::thread::spawn(move || {
            let mut buf = [0u8; 16 * 1024];
            loop {
                let n = from_back.read(&mut buf).unwrap_or(0);
                if !send_tls(&out, &conn, &buf[..n]) || n == 0 {
                    break;
                }
            }
            over.store(true, Ordering::Relaxed);
            let _ = from_back.shutdown(Shutdown::Both);
            if let Ok(o) = out.lock() {
                let _ = o.shutdown(Shutdown::Both);
            }
        })
    };
    let (mut raw, mut n) = ([0u8; 16 * 1024], 0);
    loop {
        // Au premier tour : ce qui est arrivé avec la fin de la poignée de main.
        let mut plain = vec![];
        let (ok, answer) = {
            let Ok(mut c) = conn.lock() else { break };
            let mut left = &raw[..n];
            let ok = loop {
                let read = left.is_empty() || c.read_tls(&mut left).is_ok();
                let ok = match c.process_new_packets() {
                    Ok(st) if read => {
                        let at = plain.len();
                        plain.resize(at + st.plaintext_bytes_to_read(), 0);
                        c.reader().read_exact(&mut plain[at..]).is_ok()
                    }
                    _ => false,
                };
                if left.is_empty() || !ok {
                    break ok;
                }
            };
            (ok, c.wants_write())
        };
        if answer {
            send_tls(&out, &conn, &[]);
        }
        if !ok || (!plain.is_empty() && back.write_all(&plain).is_err()) {
            break;
        }
        n = loop {
            match sock.read(&mut raw) {
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) && !over.load(Ordering::Relaxed) => {}
                r => break r.unwrap_or(0),
            }
        };
        if n == 0 {
            break;
        }
    }
    let _ = back.shutdown(Shutdown::Write);
    let _ = down.join();
}

fn send_tls(out: &Mutex<TcpStream>, conn: &Mutex<rustls::ServerConnection>, plain: &[u8]) -> bool {
    let Ok(mut out) = out.lock() else { return false };
    let mut bytes = vec![];
    {
        let Ok(mut c) = conn.lock() else { return false };
        if c.writer().write_all(plain).is_err() {
            return false;
        }
        while c.wants_write() {
            if c.write_tls(&mut bytes).is_err() {
                return false;
            }
        }
    }
    out.write_all(&bytes).is_ok()
}

// ---------------------------------------------------------------- WebSocket

/// Voix compressée venue du navigateur, sur une liaison lente : décompressée ici, `/api/live` ne la connaît pas.
const WEB_MIC: u8 = 19;
const MIC_PCM: u8 = 1;
const WAVE: u8 = 15;
const BACK_SOUND: u8 = 18;
/// Le navigateur envoie un signe de vie chaque seconde : au-delà, il n'est plus là.
const ALIVE: Duration = Duration::from_secs(4);
/// Paquets de retour casque en attente au-delà desquels on saute au présent.
const LATE: usize = 20;
const MAX_MSG: usize = 2 * 1024 * 1024;

fn accept_key(key: &str) -> String {
    use base64::Engine;
    use sha1::Digest;
    base64::engine::general_purpose::STANDARD.encode(sha1::Sha1::digest(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11")))
}

fn ws_send(w: &Mutex<TcpStream>, op: u8, parts: &[&[u8]]) -> bool {
    let len: usize = parts.iter().map(|p| p.len()).sum();
    let mut b = Vec::with_capacity(len + 10);
    b.push(0x80 | op);
    match len {
        0..=125 => b.push(len as u8),
        126..=65_535 => {
            b.push(126);
            b.extend((len as u16).to_be_bytes());
        }
        _ => {
            b.push(127);
            b.extend((len as u64).to_be_bytes());
        }
    }
    parts.iter().for_each(|p| b.extend_from_slice(p));
    w.lock().is_ok_and(|mut w| w.write_all(&b).is_ok())
}

/// Un message entier, morceaux réunis. `None` : fermé, muet depuis trop longtemps, ou incompréhensible.
fn ws_read(r: &mut impl Read, w: &Mutex<TcpStream>) -> Option<(u8, Vec<u8>)> {
    let (mut kind, mut all) = (0u8, vec![]);
    loop {
        let mut h = [0u8; 2];
        r.read_exact(&mut h).ok()?;
        let (end, op, mut len) = (h[0] & 0x80 != 0, h[0] & 15, (h[1] & 127) as usize);
        if len == 126 {
            let mut b = [0u8; 2];
            r.read_exact(&mut b).ok()?;
            len = u16::from_be_bytes(b) as usize;
        } else if len == 127 {
            let mut b = [0u8; 8];
            r.read_exact(&mut b).ok()?;
            len = usize::try_from(u64::from_be_bytes(b)).ok()?;
        }
        // Un navigateur masque toujours ce qu'il envoie.
        if h[1] & 0x80 == 0 || len > MAX_MSG || all.len() + len > MAX_MSG {
            return None;
        }
        let mut mask = [0u8; 4];
        r.read_exact(&mut mask).ok()?;
        let mut data = vec![0u8; len];
        r.read_exact(&mut data).ok()?;
        data.iter_mut().enumerate().for_each(|(i, b)| *b ^= mask[i % 4]);
        match op {
            8 => return None,
            9 => {
                ws_send(w, 10, &[&data]);
            }
            10 => {}
            _ => {
                if op != 0 {
                    kind = op;
                }
                all.append(&mut data);
                if end {
                    return Some((kind, all));
                }
            }
        }
    }
}

/// Temps laissé au navigateur pour dire qui il est.
const HELLO: Duration = Duration::from_secs(5);

/// Lecture bornée en tout, et non à chaque octet : une liaison qui traîne exprès ne garde pas sa place.
pub struct Until<'a> {
    pub r: &'a mut BufReader<TcpStream>,
    pub end: Instant,
}

impl Until<'_> {
    fn arm(&self) -> std::io::Result<()> {
        if self.r.buffer().is_empty() {
            let left = self.end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            self.r.get_ref().set_read_timeout(Some(left))?;
        }
        Ok(())
    }
}

impl Read for Until<'_> {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.arm()?;
        self.r.read(b)
    }
}

/// Lit dans le tampon de `r` lui-même : ce qui suit l'en-tête y reste pour la suite.
impl BufRead for Until<'_> {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        self.arm()?;
        self.r.fill_buf()
    }
    fn consume(&mut self, n: usize) {
        self.r.consume(n);
    }
}

/// Le premier message : un texte court, d'un seul tenant.
fn ws_hello(r: &mut BufReader<TcpStream>) -> Option<String> {
    let mut r = Until { r, end: Instant::now() + HELLO };
    let mut h = [0u8; 2];
    r.read_exact(&mut h).ok()?;
    let mut len = (h[1] & 127) as usize;
    if h[0] != 0x81 || h[1] & 0x80 == 0 || len == 127 {
        return None;
    }
    if len == 126 {
        let mut b = [0u8; 2];
        r.read_exact(&mut b).ok()?;
        len = u16::from_be_bytes(b) as usize;
    }
    if len > 8192 {
        return None;
    }
    let mut mask = [0u8; 4];
    r.read_exact(&mut mask).ok()?;
    let mut data = vec![0u8; len];
    r.read_exact(&mut data).ok()?;
    data.iter_mut().enumerate().for_each(|(i, b)| *b ^= mask[i % 4]);
    Some(String::from_utf8_lossy(&data).chars().filter(|c| !c.is_control()).take(2000).collect())
}

/// Même paquet que `back_sound.rs`, à 48 kHz : `[fréquence u32][échantillons u16][niveau i16][pas u8][0][codes]`.
fn unpack_mic(p: &[u8]) -> Option<Vec<u8>> {
    let n = u16::from_le_bytes([*p.get(4)?, *p.get(5)?]) as usize;
    if p.len() < 10 + n.div_ceil(2) || p[..4] != 48_000u32.to_le_bytes() {
        return None;
    }
    let (mut l, mut i) = (i16::from_le_bytes([p[6], p[7]]) as i32, p[8].min(88) as i32);
    let mut out = Vec::with_capacity(n * 2);
    for k in 0..n {
        let c = p[10 + k / 2] >> (k % 2 * 4) & 15;
        let s = IMA_STEP_TABLE[i as usize];
        let by = (s >> 3) + if c & 4 != 0 { s } else { 0 } + if c & 2 != 0 { s >> 1 } else { 0 } + if c & 1 != 0 { s >> 2 } else { 0 };
        l = (if c & 8 != 0 { l - by } else { l + by }).clamp(-32768, 32767);
        i = (i + IMA_INDEX_TABLE[c as usize]).clamp(0, 88);
        out.extend((l as i16).to_le_bytes());
    }
    Some(out)
}

/// Lisible par ce compte seulement (sous Windows, le dossier l'est déjà).
pub(crate) fn write_secret(path: &std::path::Path, b: &[u8]) -> std::io::Result<()> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(path)?;
    #[cfg(unix)]
    f.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    f.write_all(b)
}

/// Une clé et son certificat, qui vont ensemble : écrits à côté, puis mis en place l'un après l'autre.
pub(crate) fn write_pair(key: (&std::path::Path, &[u8]), cert: (&std::path::Path, &[u8])) -> std::io::Result<()> {
    let tmp = |p: &std::path::Path| p.with_extension("tmp-ecriture");
    let (k, c) = (key.0.with_extension("tmp-cle"), tmp(cert.0));
    write_secret(&k, key.1)?;
    std::fs::write(&c, cert.1)?;
    std::fs::rename(&k, key.0)?;
    std::fs::rename(&c, cert.0)
}

/// Clé qui signe les sessions de l'application web, gardée d'un lancement à l'autre.
pub(crate) fn session_key() -> &'static ring::hmac::Key {
    static K: OnceLock<ring::hmac::Key> = OnceLock::new();
    K.get_or_init(|| {
        let file = crate::model::data_dir().join("web-session.key");
        let old = std::fs::read(&file).ok().filter(|b| b.len() == 32 && !cfg!(test));
        let bytes = old.unwrap_or_else(|| {
            let mut b = vec![0u8; 32];
            ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b).expect("aléa du système");
            if !cfg!(test) {
                if let Err(e) = write_secret(&file, &b) {
                    crate::logger::log("WARN", &format!("Clé des sessions web non gardée : {e}"));
                }
            }
            b
        });
        ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &bytes)
    })
}

/// Liaison d'un compte : celle d'avant doit être finie avant d'en ouvrir une autre, sinon sa fermeture couperait
/// la nouvelle. C'est courant sur un téléphone qui passe du Wi-Fi à la 4G.
struct Link {
    /// Le compte, quelle que soit sa façon de se présenter.
    who: String,
    client: TcpStream,
    out: Arc<Mutex<TcpStream>>,
    back: TcpStream,
    over: Arc<AtomicBool>,
}

fn links() -> &'static Mutex<Vec<Link>> {
    static L: OnceLock<Mutex<Vec<Link>>> = OnceLock::new();
    L.get_or_init(Default::default)
}

/// Le premier message du navigateur porte ce que RT Link met dans `Authorization` : un navigateur ne peut pas
/// ajouter d'en-tête, et l'adresse d'une liaison se retrouve dans des journaux.
/// `who` : le compte que ce texte ouvre, s'il est bon.
pub fn live(client: TcpStream, mut reader: BufReader<TcpStream>, key: &str, who: &dyn Fn(&str) -> Option<String>) {
    let Ok(port) = client.local_addr().map(|a| a.port()) else { return };
    let _ = client.set_nodelay(true);
    // Sur la copie qui lit : Windows ne partage pas ce réglage entre deux copies d'une liaison.
    let _ = client.set_write_timeout(Some(Duration::from_secs(3)));
    let Ok(mine) = client.try_clone() else { return };
    let out = Arc::new(Mutex::new(client));
    let hello = format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n", accept_key(key));
    if !out.lock().is_ok_and(|mut w| w.write_all(hello.as_bytes()).is_ok()) {
        return;
    }
    // Personne n'est encore reconnu : un seul message court, dans un temps limité.
    let Some(auth) = ws_hello(&mut reader) else { return };
    let _ = reader.get_ref().set_read_timeout(Some(ALIVE));
    let say = |v: serde_json::Value| ws_send(&out, 1, &[v.to_string().as_bytes()]);

    // Sans mot de passe juste, la liaison en cours de ce compte ne bouge pas.
    let name = who(&auth);
    let before: Vec<Arc<AtomicBool>> = links().lock().map_or(vec![], |l| {
        l.iter()
            .filter(|l| name.as_ref() == Some(&l.who))
            .map(|l| {
                let _ = l.back.shutdown(Shutdown::Write);
                // S'il est encore là, il l'apprend, et n'essaie pas de reprendre la place.
                if let Ok(client) = l.client.try_clone() {
                    let out = l.out.clone();
                    std::thread::spawn(move || {
                        let v = serde_json::json!({ "code": 409, "error": "Le direct vient d'être ouvert sur un autre appareil avec ce compte." });
                        ws_send(&out, 1, &[v.to_string().as_bytes()]);
                        std::thread::sleep(Duration::from_millis(300));
                        let _ = client.shutdown(Shutdown::Both);
                    });
                }
                l.over.clone()
            })
            .collect()
    });
    let t0 = Instant::now();
    while before.iter().any(|b| !b.load(Ordering::Relaxed)) && t0.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(10));
    }

    let Some((back, mut from_back, code, why, _peer)) = open_live(port, &auth, &mine) else {
        say(serde_json::json!({ "code": 500, "error": "RT One ne répond pas" }));
        return;
    };
    if code != 101 {
        say(serde_json::json!({ "code": code, "error": why }));
        ws_send(&out, 8, &[&1000u16.to_be_bytes()]);
        return;
    }
    let over = Arc::new(AtomicBool::new(false));
    if let (Ok(back), Ok(mut l)) = (back.try_clone(), links().lock()) {
        l.push(Link { who: name.unwrap_or_default(), client: mine, out: out.clone(), back, over: over.clone() });
    }
    say(serde_json::json!({ "code": 101 }));

    // De RT One vers le navigateur : un fil lit, un autre envoie et saute le retard.
    let (tx, rx) = channel::<(u8, Vec<u8>)>();
    let reading = std::thread::spawn(move || {
        while let Some((kind, body)) = read_frame(&mut from_back) {
            if kind != WAVE {
                let _ = tx.send((kind, body));
            }
        }
    });
    let sending = {
        let (out, over) = (out.clone(), over.clone());
        std::thread::spawn(move || loop {
            let first = match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(f) => f,
                Err(RecvTimeoutError::Timeout) => continue,
                // RT One a tout fini de son côté : la place est libre, même si ce navigateur ne le sait pas encore.
                Err(RecvTimeoutError::Disconnected) => {
                    over.store(true, Ordering::Relaxed);
                    break;
                }
            };
            let mut all = vec![first];
            all.extend(rx.try_iter());
            let sound = all.iter().filter(|f| f.0 == BACK_SOUND).count();
            let mut skip = if sound > LATE { sound - 3 } else { 0 };
            for (kind, body) in all {
                if kind == BACK_SOUND && skip > 0 {
                    skip -= 1;
                    continue;
                }
                ws_send(&out, 2, &[&[kind], &body]);
            }
        })
    };

    let mut back = back;
    while let Some((op, msg)) = ws_read(&mut reader, &out) {
        let Some((&kind, body)) = msg.split_first().filter(|_| op == 2) else { continue };
        let done = match kind {
            WEB_MIC => unpack_mic(body).is_none_or(|pcm| write_frame(&mut back, MIC_PCM, &pcm)),
            _ => write_frame(&mut back, kind, body),
        };
        if !done {
            break;
        }
    }
    // RT One finit la voix reçue, puis ferme : la lecture s'arrête alors d'elle-même.
    let _ = back.shutdown(Shutdown::Write);
    let _ = reading.join();
    let _ = sending.join();
    ws_send(&out, 8, &[&1000u16.to_be_bytes()]);
    if let Ok(mut l) = links().lock() {
        l.retain(|l| !Arc::ptr_eq(&l.over, &over));
    }
}

/// Ouvre `/api/live` comme RT Link. Rend la liaison, le code de réponse et la raison d'un refus.
fn open_live(port: u16, auth: &str, client: &TcpStream) -> Option<(TcpStream, BufReader<TcpStream>, u16, String, Peer)> {
    let mut back = TcpStream::connect(("127.0.0.1", port)).ok()?;
    let peer = Peer::note(&back, client);
    let _ = back.set_nodelay(true);
    let _ = back.set_write_timeout(Some(Duration::from_secs(3)));
    let _ = back.set_read_timeout(Some(Duration::from_secs(10)));
    back.write_all(format!("GET /api/live?v=2&son=2 HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: {auth}\r\nConnection: Upgrade\r\nUpgrade: rt-live\r\n\r\n").as_bytes()).ok()?;
    let mut r = BufReader::new(back.try_clone().ok()?);
    let mut line = String::new();
    r.read_line(&mut line).ok()?;
    let code = line.split_whitespace().nth(1)?.parse().ok()?;
    loop {
        line.clear();
        r.read_line(&mut line).ok()?;
        if line.trim().is_empty() {
            break;
        }
    }
    let mut why = String::new();
    if code != 101 {
        let mut body = vec![];
        let _ = (&mut r).take(4096).read_to_end(&mut body);
        why = serde_json::from_slice::<serde_json::Value>(&body).ok().and_then(|v| v["error"].as_str().map(String::from)).unwrap_or_default();
    }
    Some((back, r, code, why, peer))
}

fn write_frame(w: &mut TcpStream, kind: u8, body: &[u8]) -> bool {
    let mut b = Vec::with_capacity(body.len() + 5);
    b.push(kind);
    b.extend((body.len() as u32).to_le_bytes());
    b.extend_from_slice(body);
    w.write_all(&b).is_ok()
}

fn read_frame(r: &mut impl Read) -> Option<(u8, Vec<u8>)> {
    let mut h = [0u8; 5];
    r.read_exact(&mut h).ok()?;
    let len = u32::from_le_bytes([h[1], h[2], h[3], h[4]]) as usize;
    if len > 4 * MAX_MSG {
        return None;
    }
    let mut b = vec![0u8; len];
    r.read_exact(&mut b).ok()?;
    Some((h[0], b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Database, Perm, PlaylistItem};
    use crate::remote::{start_server, LiveItem, QueueOp, RemoteCfg, RemoteServer, RemoteUser};

    fn serveur(port: u16) -> RemoteServer {
        let srv = start_server(&RemoteCfg { enabled: true, port, ..Default::default() });
        assert!(srv.error.is_none(), "{:?}", srv.error);
        let user = |n: &str, live| RemoteUser { username: n.into(), password: "été".into(), live, playlists: Perm::default(), songs: Perm::default(), ads: Perm::default(), ai: true, news: None, only: vec![], reads: Default::default() };
        srv.state.whole().users = vec![user("Zoé", true), user("Lecteur", false)];
        srv
    }

    /// Un navigateur réduit à l'essentiel.
    struct Page(TcpStream);
    impl Page {
        fn open(port: u16, auth: &str) -> (Page, serde_json::Value) {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            s.write_all(b"GET /api/live/web HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n").unwrap();
            let (mut head, mut b) = (vec![], [0u8]);
            while !head.ends_with(b"\r\n\r\n") {
                s.read_exact(&mut b).unwrap();
                head.push(b[0]);
            }
            // Exemple donné par la norme (RFC 6455).
            assert!(String::from_utf8_lossy(&head).contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="));
            let mut p = Page(s);
            p.send(1, auth.as_bytes());
            let (op, v) = p.get();
            assert_eq!(op, 1);
            (p, serde_json::from_slice(&v).unwrap())
        }
        fn send(&mut self, op: u8, data: &[u8]) {
            let mut b = vec![0x80 | op, 0x80 | 126];
            b.extend((data.len() as u16).to_be_bytes());
            let mask = [7u8, 99, 200, 31];
            b.extend(mask);
            b.extend(data.iter().enumerate().map(|(i, x)| x ^ mask[i % 4]));
            self.0.write_all(&b).unwrap();
        }
        fn get(&mut self) -> (u8, Vec<u8>) {
            let mut h = [0u8; 2];
            self.0.read_exact(&mut h).unwrap();
            let len = match h[1] {
                126 => {
                    let mut b = [0u8; 2];
                    self.0.read_exact(&mut b).unwrap();
                    u16::from_be_bytes(b) as usize
                }
                n => n as usize,
            };
            let mut v = vec![0u8; len];
            self.0.read_exact(&mut v).unwrap();
            (h[0] & 15, v)
        }
    }

    #[test]
    fn direct_par_navigateur() {
        let srv = serveur(39441);
        let auth = "User Zo%C3%A9:%C3%A9t%C3%A9";
        assert_eq!(Page::open(39441, "User Zo%C3%A9:faux").1["code"], 401);
        let (_, v) = Page::open(39441, "User Lecteur:%C3%A9t%C3%A9");
        assert!(v["code"] == 403 && v["error"].as_str().unwrap().contains("Permission"), "{v}");

        let (mut p, v) = Page::open(39441, auth);
        assert_eq!(v["code"], 101);
        let user = || srv.state.whole().live_user.clone();
        assert_eq!(user().as_deref(), Some("Zoé"));
        let mic = srv.state.whole().live_mic.clone();
        // Voix entière, puis allégée : les deux arrivent, et rien ne passe micro fermé.
        let pcm: Vec<u8> = [1000i16; 480].iter().flat_map(|s| s.to_le_bytes()).collect();
        let light = crate::back_sound::Encoder::default().packet(&[1000; 480], 1, 48_000);
        let voice = |k: u8, d: &[u8]| [&[k][..], d].concat();
        p.send(2, &voice(1, &pcm));
        p.send(2, &[2, 1]);
        p.send(2, &voice(1, &pcm));
        p.send(2, &voice(WEB_MIC, &light));
        p.send(2, &voice(WEB_MIC, &light[..20]));
        let t0 = Instant::now();
        while mic.waiting_ms() < 20 && t0.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!((mic.waiting_ms(), srv.state.whole().live_talk), (20, true));

        // Le téléphone change de réseau : la nouvelle liaison remplace l'ancienne, dont la fin ne la coupe pas.
        let t0 = Instant::now();
        let (mut q, v) = Page::open(39441, auth);
        assert!(v["code"] == 101 && t0.elapsed() < Duration::from_secs(2), "{:?}", t0.elapsed());
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(user().as_deref(), Some("Zoé"));
        assert!(!srv.state.whole().live_talk);
        // Le premier appareil sait pourquoi il a perdu la place.
        let why = (0..200).map(|_| p.get()).find(|m| m.0 == 1).unwrap().1;
        assert!(String::from_utf8_lossy(&why).contains("autre appareil"));
        // Quelqu'un d'autre l'apprend, avec le nom.
        srv.state.whole().users.iter_mut().for_each(|u| u.live = true);
        let (_, v) = Page::open(39441, "User Lecteur:%C3%A9t%C3%A9");
        assert!(v["code"] == 409 && v["error"].as_str().unwrap().contains("Zoé"), "{v}");
        // Muet plus de quatre secondes : le micro ne reste pas à l'antenne.
        q.send(2, &[2, 1]);
        let t0 = Instant::now();
        while user().is_some() && t0.elapsed() < Duration::from_secs(6) {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(user().is_none() && !srv.state.whole().live_talk);
    }

    #[test]
    fn pages_et_certificat() {
        let _srv = serveur(39442);
        let get = |path: &str| {
            let mut s = TcpStream::connect(("127.0.0.1", 39442)).unwrap();
            s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes()).unwrap();
            let mut v = vec![];
            s.read_to_end(&mut v).unwrap();
            String::from_utf8_lossy(&v).to_string()
        };
        for f in FILES {
            let r = get(f.0);
            assert!(r.starts_with("HTTP/1.1 200") && r.contains(f.1), "{}", f.0);
        }
        assert!(get("/../station.json").starts_with("HTTP/1.1 401") && get("/api/air").starts_with("HTTP/1.1 401"));
        let dir = std::env::temp_dir().join(format!("rtone-cert-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        make_config(&dir).unwrap();
        let first = std::fs::read(dir.join("web-cert.der")).unwrap();
        make_config(&dir).unwrap();
        assert_eq!(first, std::fs::read(dir.join("web-cert.der")).unwrap(), "gardé d'un lancement à l'autre");
        std::fs::write(dir.join("web-key.der"), b"abime").unwrap();
        make_config(&dir).unwrap();
        assert_ne!(first, std::fs::read(dir.join("web-cert.der")).unwrap(), "refait s'il est abîmé");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Serveur d'essai pour un vrai navigateur (port 39440, compte « Zoé », mot de passe « été ») : tient le rôle
    /// du reste de RT One, et écrit dans `WEB_OUT` la voix telle que l'antenne la jouerait. `WEB_SECS` : durée.
    #[test]
    #[ignore]
    fn web_demo() {
        let mut db: Database = crate::demo::demo_database();
        db.jingles = vec![crate::model::Jingle { id: 9, title: "Top horaire".into(), group: "Tops".into(), path: "C:/top.mp3".into(), enabled: true, duration: 6.0, marks: crate::model::Marks { end: 6.0, ..Default::default() }, ..Default::default() }];
        let srv = serveur(39440);
        {
            let mut s = srv.state.whole();
            s.catalog = Arc::new(crate::remote::build_catalog(&db));
            s.base = Arc::new(crate::remote::light_base(&db));
            s.push_chat("RT One", "Bonjour Zoé, on t'entend bien ?");
        }
        // La première ligne est celle à l'antenne.
        db.queue = db.songs.iter().take(14).enumerate().map(|(i, s)| PlaylistItem::from_song(s, 500 + i as u64)).collect();
        let secs: f64 = std::env::var("WEB_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(40.0);
        let out = std::env::var("WEB_OUT").unwrap_or_else(|_| "web_demo.wav".into());
        let mut wav = hound::WavWriter::create(&out, hound::WavSpec { channels: 1, sample_rate: 48_000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int }).unwrap();
        let (t0, mut blocks, mut feed, mut pcm) = (Instant::now(), 0u64, None::<std::sync::mpsc::Sender<Vec<i16>>>, vec![]);
        let (mut auto, mut paused, mut started) = (true, false, 0.0);
        // `WEB_CUT` : la liaison tombe à cette seconde ; `WEB_KICK` : le droit de parler est retiré.
        let at = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<f64>().ok()).unwrap_or(f64::MAX);
        let (mut cut, mut kick) = (at("WEB_CUT"), at("WEB_KICK"));
        while t0.elapsed().as_secs_f64() < secs {
            std::thread::sleep(Duration::from_millis(2));
            let mic = srv.state.whole().live_mic.clone();
            while (blocks as f64) * 0.01 < t0.elapsed().as_secs_f64() {
                mic.read(480, 48_000, &mut pcm);
                pcm.resize(960, 0);
                pcm.iter().step_by(2).for_each(|s| wav.write_sample(*s).unwrap());
                // Le retour : un son de 700 Hz.
                let tone: Vec<i16> = (blocks * 480..(blocks + 1) * 480).flat_map(|i| [((i as f64 * 700.0 * std::f64::consts::TAU / 48_000.0).sin() * 9000.0) as i16; 2]).collect();
                if feed.as_ref().is_some_and(|f| f.send(tone).is_err()) {
                    feed = None;
                }
                blocks += 1;
            }
            let mut s = srv.state.whole();
            if std::mem::take(&mut s.want_sync) {
                s.sync_count += 1;
            }
            if std::mem::take(&mut s.want_live_feed) {
                let (f, tx) = crate::bus::test_feed();
                (s.live_feed, feed) = (Some(f), Some(tx));
            }
            for (op, done) in std::mem::take(&mut s.pending_queue_ops) {
                let _ = done.send(None);
                match op {
                    QueueOp::MoveTop(u) => {
                        let i = db.queue.iter().position(|q| q.uid == u).unwrap();
                        let it = db.queue.remove(i);
                        db.queue.insert(1, it);
                    }
                    QueueOp::Remove(u) => db.queue.retain(|q| q.uid != u),
                    QueueOp::Insert(at, items) => {
                        let at = (at + 1).min(db.queue.len());
                        for (k, mut it) in items.into_iter().enumerate() {
                            it.uid = db.new_id() + 1000;
                            db.queue.insert(at + k, it);
                        }
                    }
                }
            }
            for c in std::mem::take(&mut s.air.controls) {
                println!("bouton {} {}", c.what, c.on);
                match c.what.as_str() {
                    "auto" => auto = c.on,
                    "pause" => paused = c.on,
                    _ => {}
                }
            }
            let now = t0.elapsed().as_secs_f64();
            if now > cut {
                cut = f64::MAX;
                println!("coupure à {now:.1}");
                links().whole().iter().for_each(|l| drop(l.client.shutdown(Shutdown::Both)));
            }
            if now > kick {
                kick = f64::MAX;
                s.users.iter_mut().for_each(|u| u.live = false);
            }
            if std::mem::take(&mut s.pending_next) {
                println!("suivant à {now:.1}");
                db.queue.remove(0);
                started = now;
            }
            let item = |i: &PlaylistItem| {
                let (artist, title) = crate::theme::names(&i.title);
                LiveItem { uid: i.uid, kind: format!("{:?}", i.kind), title, artist, intro: if i.uid % 3 == 0 { 0.0 } else { 6.6 * (i.uid % 5) as f64 }, duration: i.length(), song_id: i.song_id, time_label: "20:31:05".into(), ..Default::default() }
            };
            let pos = now - started;
            s.status.queue_len = db.queue.len() - 1;
            let live_talk = s.live_talk;
            s.live_snapshot = crate::remote::LiveSnapshot {
                station: "Radio Démo".into(),
                current: db.queue.first().map(item),
                current_pos: pos,
                current_len: 214.0,
                current_intro_left: (14.0 - pos).max(0.0),
                current_outro_left: (200.0 - pos).max(0.0),
                queue: db.queue.iter().skip(1).take(40).map(item).collect(),
                history: db.songs.iter().skip(20).take(3).map(|x| item(&PlaylistItem::from_song(x, 0))).collect(),
                current_playlist: "MATINALE".into(),
                next_playlist: "12:00  MIDI EN MUSIQUE".into(),
                next_ad: "20:45:00  Écran du soir".into(),
                next_event: "—".into(),
                automatic: auto,
                paused,
                live_talk,
                server_ms: t0.elapsed().as_millis() as u64 + 1,
                ..Default::default()
            };
        }
        wav.finalize().unwrap();
    }
}
