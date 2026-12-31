//! Titres envoyés aux serveurs de streaming (Icecast et Shoutcast), chacun par sa page d'administration.
//!
//! Tout se passe dans un fil à part : un serveur lent ou absent ne retarde rien.

use crate::cuert::url_encode;
use crate::streaming::{EncoderCfg, ServerKind};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

/// Le temps que l'encodeur se présente au serveur.
const SETTLE: Duration = Duration::from_secs(5);
const TRIES: u32 = 3;

/// Encodeur en marche. `since` : son démarrage, pour redonner le titre à chaque reconnexion.
#[derive(Clone, PartialEq)]
pub struct Target {
    pub index: usize,
    pub since: Instant,
    pub kind: ServerKind,
    pub host: String,
    pub port: u16,
    pub mount: String,
    pub username: String,
    pub password: String,
    pub https: bool,
    /// Certificat accepté pour cet encodeur, même s'il n'est signé par personne.
    pub any_cert: bool,
    pub sid: u32,
    /// Son en OGG : Liquidsoap y refuse les titres envoyés à part.
    pub ogg: bool,
}

impl Target {
    pub fn new(index: usize, since: Instant, c: &EncoderCfg) -> Option<Target> {
        (c.kind != ServerKind::Internal && !c.host.trim().is_empty()).then(|| Target {
            index,
            since,
            kind: c.kind,
            host: crate::source::clean_host(&c.host).into(),
            port: c.port,
            mount: format!("/{}", c.mount.trim_start_matches('/')),
            username: c.source_user().into(),
            password: c.password.clone(),
            https: c.https,
            any_cert: c.any_cert(),
            sid: c.stream_id,
            ogg: c.codec.content_type() == "application/ogg",
        })
    }
}

struct Line {
    to: Target,
    sent: Option<String>,
    tries: u32,
    due: Instant,
    /// Porte qui a répondu : celle d'un Shoutcast n'est pas toujours celle de l'encodeur.
    port: Option<u16>,
}

type Order = (Vec<Target>, String);

#[derive(Default)]
pub struct Titles {
    tx: Option<Sender<Order>>,
    last: Option<Order>,
}

impl Titles {
    /// Encodeurs en marche et titre du moment : n'envoie que ce qui change.
    pub fn sync(&mut self, to: Vec<Target>, song: &str) {
        if self.last.as_ref().is_some_and(|l| l.0 == to && l.1 == song) || (self.tx.is_none() && to.is_empty()) {
            return;
        }
        let tx = self.tx.get_or_insert_with(|| {
            let (tx, rx) = channel();
            std::thread::spawn(move || run(rx));
            tx
        });
        let _ = tx.send((to.clone(), song.into()));
        self.last = Some((to, song.into()));
    }
}

fn run(rx: Receiver<Order>) {
    let mut lines: Vec<Line> = vec![];
    let mut song = String::new();
    loop {
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(o) => {
                let (to, s) = rx.try_iter().last().unwrap_or(o);
                lines.retain(|l| to.contains(&l.to));
                for t in to {
                    if !lines.iter().any(|l| l.to == t) {
                        lines.push(Line { due: t.since + SETTLE, to: t, sent: None, tries: 0, port: None });
                    }
                }
                if s != song {
                    lines.iter_mut().for_each(|l| (l.tries, l.due) = (0, l.due.min(Instant::now()).max(l.to.since + SETTLE)));
                    song = s;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        for l in lines.iter_mut() {
            if song.is_empty() || l.sent.as_ref() == Some(&song) || l.tries >= TRIES || l.due > Instant::now() {
                continue;
            }
            match send(&l.to, &mut l.port, &song) {
                Ok(()) => l.sent = Some(song.clone()),
                Err(e) => {
                    l.tries += 1;
                    l.due = Instant::now() + Duration::from_secs(5 * l.tries as u64);
                    if l.tries == TRIES {
                        crate::logger::log("ERROR", &format!("Encodeur {} : titre refusé par le serveur ({e})", l.to.index + 1));
                    }
                }
            }
        }
    }
}

fn path(t: &Target, song: &str) -> String {
    let song = url_encode(song);
    match t.kind {
        ServerKind::Shoutcast => format!("/admin.cgi?mode=updinfo&pass={}&song={song}", url_encode(&t.password)),
        ServerKind::Shoutcast2 => format!("/admin.cgi?sid={}&mode=updinfo&pass={}&song={song}", t.sid, url_encode(&t.password)),
        _ => format!("/admin/metadata?mode=updinfo&mount={}&charset=UTF-8&song={song}", url_encode(&t.mount)),
    }
}

/// Les erreurs ne citent jamais l'adresse complète : elle contient le mot de passe.
fn send(t: &Target, port: &mut Option<u16>, song: &str) -> Result<(), String> {
    let path = path(t, song);
    if t.kind == ServerKind::Icecast {
        return web(t, t.port, &path).map_err(|e| if t.ogg && e.contains("405") { tf!("{e} : ce serveur ne prend les titres qu'avec le codec MP3 ou AAC") } else { e });
    }
    // Un Shoutcast reçoit souvent le son sur la porte qui suit celle de ses pages.
    let ports = port.map_or(vec![t.port, t.port.saturating_sub(1)], |p| vec![p]);
    let mut err = String::new();
    for p in ports {
        match if t.https { web(t, p, &path) } else { raw(t, p, &path) } {
            Ok(()) => {
                *port = Some(p);
                return Ok(());
            }
            Err(e) => err = if err.is_empty() { e } else { format!("{err} ; {e}") },
        }
    }
    *port = None;
    Err(err)
}

/// Pour les pages d'un serveur de streaming, avec les mêmes certificats que l'envoi du son.
pub fn agent(https: bool, any_cert: bool, limit: Duration) -> Result<ureq::Agent, String> {
    let b = ureq::AgentBuilder::new().timeout(limit).user_agent("Mozilla/5.0 (RT One)");
    Ok(if https { b.tls_config(crate::ftp::tls_config(any_cert)?).build() } else { b.build() })
}

fn web(t: &Target, port: u16, path: &str) -> Result<(), String> {
    use base64::Engine;
    let user = if t.username.is_empty() { "source" } else { t.username.as_str() };
    let auth = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{}", t.password));
    let agent = agent(t.https, t.any_cert, Duration::from_secs(6))?;
    match agent.get(&format!("{}://{}:{port}{path}", if t.https { "https" } else { "http" }, t.host)).set("Authorization", &format!("Basic {auth}")).call() {
        Ok(_) => Ok(()),
        Err(e) => Err(format!("porte {port} : {}", why(e))),
    }
}

/// Raison d'un échec, sans l'adresse.
pub fn why(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(c, _) => tf!("réponse {c}"),
        ureq::Error::Transport(t) => t.kind().to_string(),
    }
}

/// Les anciens Shoutcast répondent mal, ou pas du tout, à une demande pourtant acceptée.
fn raw(t: &Target, port: u16, path: &str) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("porte {port} : {}", e.kind());
    let addr = (t.host.as_str(), port).to_socket_addrs().map_err(fail)?.next().ok_or_else(|| format!("porte {port} : adresse inconnue"))?;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(4)).map_err(fail)?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(3)));
    if t.host.chars().chain(path.chars()).any(|c| c.is_control() || c == ' ') {
        return Err(format!("porte {port} : adresse invalide"));
    }
    s.write_all(format!("GET {path} HTTP/1.0\r\nHost: {}:{port}\r\nUser-Agent: Mozilla/5.0 (RT One)\r\n\r\n", t.host).as_bytes()).map_err(fail)?;
    let mut back = vec![];
    let _ = s.take(2048).read_to_end(&mut back);
    let head = String::from_utf8_lossy(&back).to_lowercase();
    let first = head.lines().next().unwrap_or("");
    if head.contains("invalid") || first.contains(" 40") || first.contains(" 50") {
        return Err(format!("porte {port} : mot de passe ou flux refusé"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// Faux serveur : rend la première ligne de chaque demande.
    fn serve(answer: &'static str) -> (u16, Receiver<String>) {
        serve_on(TcpListener::bind("127.0.0.1:0").unwrap(), answer)
    }

    fn serve_on(l: TcpListener, answer: &'static str) -> (u16, Receiver<String>) {
        let port = l.local_addr().unwrap().port();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let mut s = s.unwrap();
                let mut b = [0u8; 2048];
                let n = s.read(&mut b).unwrap_or(0);
                let _ = tx.send(String::from_utf8_lossy(&b[..n]).to_string());
                let _ = s.write_all(answer.as_bytes());
            }
        });
        (port, rx)
    }

    #[test]
    fn titres_vers_les_serveurs() {
        let back = Duration::from_secs(5);
        let old = Instant::now().checked_sub(SETTLE).unwrap();
        let (port, rx) = serve("HTTP/1.0 200 OK\r\nContent-Length: 0\r\n\r\n");
        let cfg = EncoderCfg { host: "127.0.0.1".into(), port, mount: "live".into(), password: "mot&passe".into(), ..Default::default() };
        let mut t = Titles::default();
        let to = Target::new(0, old, &cfg).unwrap();
        t.sync(vec![to.clone()], "Émile - Été & co");
        let got = rx.recv_timeout(back).unwrap();
        assert!(got.starts_with("GET /admin/metadata?mode=updinfo&mount=%2Flive&charset=UTF-8&song=%C3%89mile%20-%20%C3%89t%C3%A9%20%26%20co HTTP"), "{got}");
        assert!(got.contains("Authorization: Basic c291cmNlOm1vdCZwYXNzZQ=="), "{got}");
        // Le même titre ne repart pas ; un nouveau, oui, et un encodeur relancé le reçoit de nouveau.
        t.sync(vec![to.clone()], "Émile - Été & co");
        assert!(rx.recv_timeout(Duration::from_millis(900)).is_err());
        t.sync(vec![to.clone()], "Suite");
        assert!(rx.recv_timeout(back).unwrap().contains("song=Suite"));
        t.sync(vec![Target { since: old + Duration::from_millis(1), ..to }], "Suite");
        assert!(rx.recv_timeout(back).unwrap().contains("song=Suite"));
        // Nom d'utilisateur Icecast personnalisé (« radio:mot&passe »).
        let custom_cfg = EncoderCfg { host: "127.0.0.1".into(), port, mount: "live".into(), username: "radio".into(), password: "mot&passe".into(), ..Default::default() };
        let custom_to = Target::new(1, old, &custom_cfg).unwrap();
        t.sync(vec![custom_to], "Perso");
        let got_custom = rx.recv_timeout(back).unwrap();
        assert!(got_custom.contains("Authorization: Basic cmFkaW86bW90JnBhc3Nl"), "{got_custom}");
    }

    #[test]
    fn shoutcast_et_sa_porte() {
        // L'encodeur vise la porte du son, qui refuse ; la page est sur l'autre.
        let (page, son) = std::iter::repeat_with(|| TcpListener::bind("127.0.0.1:0").unwrap())
            .find_map(|l| {
                let p = l.local_addr().unwrap().port();
                Some((l, TcpListener::bind(("127.0.0.1", p.checked_add(1)?)).ok()?))
            })
            .unwrap();
        let (port, rx) = serve_on(page, "HTTP/1.0 200 OK\r\n\r\n");
        let _son = serve_on(son, "invalid password\r\n");
        let to = |p| Target::new(0, Instant::now(), &EncoderCfg { kind: ServerKind::Shoutcast2, host: "127.0.0.1".into(), port: p, password: "x".into(), stream_id: 2, ..Default::default() }).unwrap();
        let mut found = None;
        send(&to(port + 1), &mut found, "A").unwrap();
        assert_eq!(found, Some(port));
        assert!(rx.recv().unwrap().starts_with("GET /admin.cgi?sid=2&mode=updinfo&pass=x&song=A "));
        let (bad, _rx) = serve("invalid password\r\n");
        let e = raw(&to(bad), bad, "/admin.cgi?pass=secret").unwrap_err();
        assert!(!e.contains("secret"), "{e}");
    }
}
