//! Lecture d'un flux externe (webradio) : connexion, titres envoyés par le serveur, décodage par
//! ffmpeg et reconnexion. Le son passe par une réserve qui absorbe les à-coups du réseau.

use crate::dtmf::{self, Detector};
use crate::streaming::{encoder_cmd, resolve_ffmpeg};
use rodio::Source;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const RATE: u32 = 48_000;
/// Échantillons par seconde, deux voies comprises.
const SEC: usize = RATE as usize * 2;
/// Son gardé prêt avant le passage à l'antenne : assez pour démarrer net, sans trop de retard.
const READY: usize = SEC * 3;
/// Réserve nécessaire pour (re)partir.
const PRIME: usize = SEC * 3 / 2;
const MAX: usize = SEC * 20;
/// Avance de l'écoute sur l'antenne, pour un flux coupé par un signal DTMF.
const AHEAD: usize = (dtmf::AHEAD * RATE as f64) as usize * 2;
const TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Clone, PartialEq, Debug)]
pub enum Status {
    Connecting,
    Live,
    Lost(String),
}

struct State {
    buf: VecDeque<i16>,
    /// Échantillons reçus et rendus depuis l'ouverture ; un titre est daté sur `pushed`.
    pushed: u64,
    played: u64,
    titles: VecDeque<(u64, String)>,
    /// Titre du son entendu, et ceux apparus depuis le passage à l'antenne.
    title: String,
    known: bool,
    fresh: Vec<String>,
    recent: Vec<String>,
    status: Status,
    on_air: bool,
    primed: bool,
    heard: bool,
    /// Un fichier entier, qui a une fin, et non un direct.
    finite: bool,
    ended: bool,
    silent_since: Option<Instant>,
    level: f32,
    close: bool,
    /// Signal DTMF qui met fin au flux, son écoute, et le rang du premier échantillon qu'elle a reçu.
    seq: String,
    ear: Option<Detector>,
    ear_from: u64,
    /// Signal reçu avant l'antenne : la fin de sa dernière touche est encore à jeter.
    tail: bool,
    /// Signal reçu à l'antenne : le flux s'arrête au bout de `buf`.
    cut: bool,
}

impl State {
    fn new() -> State {
        State {
            buf: VecDeque::new(),
            pushed: 0,
            played: 0,
            titles: VecDeque::new(),
            title: String::new(),
            known: false,
            fresh: vec![],
            recent: vec![],
            status: Status::Connecting,
            on_air: false,
            primed: false,
            heard: false,
            finite: false,
            ended: false,
            silent_since: None,
            level: 0.0,
            close: false,
            seq: String::new(),
            ear: None,
            ear_from: 0,
            tail: false,
            cut: false,
        }
    }

    /// Remet l'écoute du signal à zéro : elle commence à l'échantillon `from`.
    fn arm(&mut self, from: u64) {
        self.ear = Detector::new(&self.seq, RATE);
        self.ear_from = from;
        self.tail = false;
    }

    /// Son reçu, écouté avant d'entrer dans la réserve.
    fn push(&mut self, pcm: &[i16]) {
        if self.cut {
            return;
        }
        self.pushed += pcm.len() as u64;
        self.buf.extend(pcm);
        let hit = self.ear.as_mut().and_then(|e| e.feed(pcm.iter().copied()));
        self.heed(hit);
    }

    /// Signal reconnu à l'image `hit` : à l'antenne, tout s'arrête juste avant lui.
    fn heed(&mut self, hit: Option<u64>) {
        // Un direct pas encore à l'antenne : ce signal finissait autre chose. Il est jeté, bips compris.
        if !self.finite && (self.tail || (hit.is_some() && !self.on_air)) {
            if hit.is_some() {
                crate::logger::log("INFO", &format!("Signal DTMF {} reçu avant le passage à l'antenne : ignoré", self.seq));
            }
            self.tail = hit.is_some() || self.ear.as_ref().is_some_and(Detector::ringing);
            self.played += self.buf.len() as u64;
            self.buf.clear();
            return;
        }
        let Some(at) = hit else { return };
        let start = self.ear_from + at * 2;
        let keep = start.saturating_sub(self.played + (dtmf::MARGIN * RATE as f64) as u64 * 2) as usize;
        self.buf.truncate(keep.min(self.buf.len()));
        // Fondu de 20 ms sur ce qui reste.
        let fade = (RATE as usize / 50 * 2).min(self.buf.len());
        let first = self.buf.len() - fade;
        for (i, s) in self.buf.iter_mut().skip(first).enumerate() {
            *s = (*s as f32 * (1.0 - (i / 2 + 1) as f32 / (fade / 2).max(1) as f32)) as i16;
        }
        crate::logger::log("INFO", &format!("Signal DTMF {} reçu : fin du flux dans {:.2} s", self.seq, self.buf.len() as f64 / SEC as f64));
        self.cut = true;
        self.ended = true;
        self.close = true;
    }

    /// Le titre suit le son : il change quand on arrive à l'endroit où le serveur l'a annoncé.
    fn follow_titles(&mut self) {
        while self.titles.front().is_some_and(|t| t.0 <= self.played) {
            let t = self.titles.pop_front().unwrap().1;
            // Le titre déjà affiché au départ n'est pas un changement.
            let change = self.known && t != self.title && !t.is_empty();
            self.known = true;
            if change && self.on_air {
                self.fresh.push(t.clone());
            }
            if !t.is_empty() && self.recent.last() != Some(&t) {
                self.recent.push(t.clone());
                if self.recent.len() > 30 {
                    self.recent.remove(0);
                }
            }
            self.title = t;
        }
    }

    /// Son pour la carte. `None` : terminé. Du silence tant que la réserve est vide.
    fn pull(&mut self, out: &mut Vec<i16>, n: usize) -> bool {
        out.clear();
        // Son retenu tant que le signal d'arrêt peut encore s'y trouver. Connexion perdue : plus rien à attendre.
        let hold = if self.ear.is_none() || self.ended || matches!(self.status, Status::Lost(_)) { 0 } else { AHEAD };
        if !self.primed && (self.buf.len() >= PRIME + hold || self.ended) {
            self.primed = true;
        }
        if self.primed && self.buf.len() <= hold {
            if self.ended {
                return false;
            }
            self.primed = false;
        }
        if self.primed {
            let k = n.min(self.buf.len() - hold);
            out.extend(self.buf.drain(..k));
            self.played += k as u64;
            self.heard = true;
            self.silent_since = None;
            self.follow_titles();
        } else {
            self.silent_since.get_or_insert_with(Instant::now);
            out.resize(n, 0);
        }
        self.level = out.iter().map(|s| (*s as f32 / 32768.0).abs()).fold(0.0, f32::max);
        true
    }
}

/// Échantillons écoutés d'un coup, en stéréo : une vingtaine de millisecondes.
const DTMF_PART: usize = 2048;

/// Une adresse pour le journal, sans mot de passe ni jeton.
pub fn shown(url: &str) -> String {
    let u = url.split(['?', '#']).next().unwrap_or("");
    let (kind, rest) = u.split_once("://").map_or(("", u), |(k, r)| (&u[..k.len() + 3], r));
    let (host, path) = rest.find('/').map_or((rest, ""), |i| rest.split_at(i));
    let host = host.rsplit('@').next().unwrap_or("");
    let more = if u.len() < url.len() { "?…" } else { "" };
    format!("{kind}{host}{path}{more}")
}

type Shared = Arc<Mutex<State>>;

fn lock(s: &Shared) -> MutexGuard<'_, State> {
    s.lock().unwrap_or_else(|e| e.into_inner())
}

/// Un flux ouvert. La connexion se ferme quand il est libéré.
pub struct LiveStream {
    pub url: String,
    st: Shared,
}

impl LiveStream {
    pub fn open(url: &str, ffmpeg: &str) -> LiveStream {
        let st: Shared = Arc::new(Mutex::new(State::new()));
        let (sh, u, ff) = (st.clone(), url.trim().to_string(), ffmpeg.to_string());
        std::thread::spawn(move || {
            let mut wait = 1;
            while !lock(&sh).close {
                let t0 = Instant::now();
                let res = run(&sh, &u, &ff);
                let mut s = lock(&sh);
                match res {
                    Ok(()) => {
                        s.ended = true;
                        break;
                    }
                    Err(_) if s.close => break,
                    Err(e) => {
                        crate::logger::log("ERROR", &format!("Flux {} : {e}", shown(&u)));
                        s.status = Status::Lost(e);
                    }
                }
                drop(s);
                // Nouvel essai vite après une coupure, puis de moins en moins souvent.
                wait = if t0.elapsed().as_secs() > 20 { 1 } else { (wait * 2).min(8) };
                for _ in 0..wait * 5 {
                    if lock(&sh).close {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        });
        LiveStream { url: url.trim().to_string(), st }
    }

    /// Séquence DTMF qui met fin au flux ; vide : aucune.
    pub fn stop_signal(&self, seq: &str) {
        let mut s = lock(&self.st);
        let seq = dtmf::clean(seq);
        if s.seq == seq {
            return;
        }
        s.seq = seq;
        // Le son déjà en réserve est écouté lui aussi.
        let from = s.played;
        s.arm(from);
        let s = &mut *s;
        let hit = s.ear.as_mut().and_then(|e| e.feed(s.buf.iter().copied()));
        s.heed(hit);
    }
    /// Le flux a été coupé par son signal DTMF, et tout ce qui le précédait est passé.
    pub fn cut(&self) -> bool {
        let s = lock(&self.st);
        s.cut && s.buf.is_empty()
    }

    /// Le son, à donner une seule fois à une sortie : le flux passe à l'antenne.
    pub fn source(&self) -> LiveSource {
        let mut s = lock(&self.st);
        s.follow_titles();
        s.on_air = true;
        s.silent_since = Some(Instant::now());
        LiveSource { st: self.st.clone(), block: vec![], at: 0 }
    }
    pub fn status(&self) -> Status {
        lock(&self.st).status.clone()
    }
    pub fn title(&self) -> String {
        lock(&self.st).title.clone()
    }
    /// Derniers titres entendus, du plus ancien au plus récent.
    pub fn recent(&self) -> Vec<String> {
        lock(&self.st).recent.clone()
    }
    /// Titres apparus depuis le dernier appel.
    pub fn fresh(&self) -> Vec<String> {
        std::mem::take(&mut lock(&self.st).fresh)
    }
    pub fn level(&self) -> f32 {
        lock(&self.st).level
    }
    /// Secondes écoulées sans aucun son reçu.
    pub fn silent(&self) -> f64 {
        lock(&self.st).silent_since.map_or(0.0, |t| t.elapsed().as_secs_f64())
    }
    /// En pause, l'attente ne compte pas.
    pub fn hold(&self) {
        if let Some(t) = &mut lock(&self.st).silent_since {
            *t = Instant::now();
        }
    }
    /// Raison pour laquelle le flux n'a encore jamais donné de son, s'il est en échec.
    pub fn failed(&self) -> Option<String> {
        let s = lock(&self.st);
        match &s.status {
            Status::Lost(e) if !s.heard && s.buf.is_empty() => Some(e.clone()),
            _ => None,
        }
    }
}

impl Drop for LiveStream {
    fn drop(&mut self) {
        lock(&self.st).close = true;
    }
}

pub struct LiveSource {
    st: Shared,
    block: Vec<i16>,
    at: usize,
}

impl Iterator for LiveSource {
    type Item = i16;
    fn next(&mut self) -> Option<i16> {
        if self.at >= self.block.len() {
            self.at = 0;
            if !lock(&self.st).pull(&mut self.block, 960) || self.block.is_empty() {
                return None;
            }
        }
        self.at += 1;
        Some(self.block[self.at - 1])
    }
}

impl Source for LiveSource {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> u16 {
        2
    }
    fn sample_rate(&self) -> u32 {
        RATE
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

// ---------------------------------------------------------------- lecture

/// Une connexion, de l'ouverture à la coupure. `Ok` : le fichier est arrivé à sa fin.
fn run(sh: &Shared, url: &str, ffmpeg: &str) -> Result<(), String> {
    let Some(ffmpeg) = resolve_ffmpeg(ffmpeg) else {
        return Err(t!("ffmpeg introuvable : indiquez où il est dans Configuration > Encodeurs").into());
    };
    let body = find_body(url)?;
    crate::priority::high();
    let mut cmd = encoder_cmd(&ffmpeg);
    cmd.args(["-hide_banner", "-loglevel", "quiet", "-probesize", "65536", "-analyzeduration", "1000000"]);
    match &body {
        Body::Hls { url: u, .. } => cmd.args(["-rw_timeout", "8000000", "-i", u]).stdin(Stdio::null()),
        Body::Raw { .. } => cmd.args(["-i", "pipe:0"]).stdin(Stdio::piped()),
    };
    // Sans ce réglage, ffmpeg baisse de 3 dB un flux mono.
    cmd.args(["-map", "0:a:0", "-vn", "-af", "pan=stereo|FL=FL+FC|FR=FR+FC", "-f", "s16le", "-ar", &RATE.to_string(), "-ac", "2", "pipe:1"]);
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| tf!("ffmpeg : {e}"))?;
    crate::priority::encoder(child.id());
    let out = child.stdout.take().ok_or(t!("ffmpeg : sortie fermée"))?;
    let stdin = child.stdin.take();
    let finite = matches!(&body, Body::Raw { finite: true, .. } | Body::Hls { finite: true, .. });
    lock(sh).finite = finite;
    let dec = {
        let sh = sh.clone();
        std::thread::spawn(move || decode(&sh, out))
    };
    let closed = || lock(sh).close;

    let mut why = Ok(());
    match body {
        Body::Hls { .. } => {
            while !dec.is_finished() && !closed() {
                std::thread::sleep(Duration::from_millis(100));
            }
            // Une émission à la demande est arrivée à sa fin : rien à reprendre.
            if !finite || !child.wait().is_ok_and(|s| s.success()) {
                why = Err(t!("connexion perdue").to_string());
            }
        }
        Body::Raw { read, metaint, .. } => {
            let mut stdin = stdin.ok_or(t!("ffmpeg : entrée fermée"))?;
            let mut icy = Icy { inner: read, metaint, left: metaint, last: None };
            let mut buf = [0u8; 4096];
            while !closed() {
                let got = icy.read(&mut buf, |t| {
                    let mut s = lock(sh);
                    let at = s.pushed;
                    s.titles.push_back((at, t));
                    if !s.on_air {
                        s.follow_titles();
                    }
                });
                match got {
                    Ok(0) => {
                        if !finite {
                            why = Err(t!("connexion perdue").into());
                        }
                        break;
                    }
                    Ok(n) => {
                        if stdin.write_all(&buf[..n]).is_err() {
                            why = Err(t!("lecture interrompue").into());
                            break;
                        }
                    }
                    Err(e) => {
                        why = Err(tf!("connexion perdue ({e})"));
                        break;
                    }
                }
            }
            // Entrée fermée : ffmpeg rend ce qui lui reste, puis s'arrête.
            drop(stdin);
        }
    }
    if closed() {
        let _ = child.kill();
    }
    let sound = dec.join().unwrap_or(false);
    let _ = child.kill();
    let _ = child.wait();
    if !sound {
        return Err(t!("aucun son lisible à cette adresse").into());
    }
    why
}

/// Range le son décodé dans la réserve. Vrai si du son est arrivé.
fn decode(sh: &Shared, mut out: impl Read) -> bool {
    crate::priority::high();
    {
        // Nouvelle connexion : une séquence ne peut pas être à cheval sur la coupure.
        let mut s = lock(sh);
        let from = s.pushed;
        s.arm(from);
    }
    let t0 = Instant::now();
    let (mut raw, mut have, mut total) = ([0u8; 8192], 0, 0usize);
    loop {
        let n = match out.read(&mut raw[have..]) {
            Ok(0) | Err(_) => return total > 0,
            Ok(n) => n + have,
        };
        // Une image complète : deux voies de 16 bits.
        let whole = n - n % 4;
        let pcm: Vec<i16> = raw[..whole].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
        raw.copy_within(whole..n, 0);
        have = n - whole;
        if pcm.is_empty() {
            continue;
        }
        total += pcm.len();
        loop {
            let mut s = lock(sh);
            if s.close {
                return total > 0;
            }
            // Réserve pleine, ou serveur qui envoie un fichier plus vite que le temps réel.
            let full = if s.on_air || s.finite { s.buf.len() >= MAX } else { total as f64 / SEC as f64 > t0.elapsed().as_secs_f64() + 12.0 };
            if full {
                drop(s);
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            s.status = Status::Live;
            // Par petits morceaux : la recherche du signal DTMF ne retient pas la carte son.
            for part in pcm.chunks(DTMF_PART) {
                s.push(part);
                drop(s);
                s = lock(sh);
            }
            // Avant l'antenne, un direct ne garde que ses dernières secondes.
            if !s.on_air && !s.finite && s.buf.len() > READY {
                let old = s.buf.len() - READY;
                s.buf.drain(..old);
                s.played += old as u64;
                s.follow_titles();
            }
            break;
        }
    }
}

/// Retire du son les titres glissés par le serveur tous les `metaint` octets.
struct Icy {
    inner: Box<dyn Read + Send>,
    metaint: usize,
    left: usize,
    last: Option<String>,
}

impl Icy {
    fn read(&mut self, buf: &mut [u8], mut title: impl FnMut(String)) -> std::io::Result<usize> {
        if self.metaint == 0 {
            return self.inner.read(buf);
        }
        if self.left == 0 {
            let mut len = [0u8];
            self.inner.read_exact(&mut len)?;
            if len[0] > 0 {
                let mut meta = vec![0u8; len[0] as usize * 16];
                self.inner.read_exact(&mut meta)?;
                if let Some(t) = stream_title(&meta).filter(|t| self.last.as_ref() != Some(t)) {
                    self.last = Some(t.clone());
                    title(t);
                }
            }
            self.left = self.metaint;
        }
        let n = buf.len().min(self.left);
        let n = self.inner.read(&mut buf[..n])?;
        self.left -= n;
        Ok(n)
    }
}

fn stream_title(meta: &[u8]) -> Option<String> {
    let s = text(meta);
    let rest = s.split_once("StreamTitle='")?.1;
    let end = rest.find("';").or_else(|| rest.rfind('\'')).unwrap_or(rest.len());
    Some(rest[..end].trim_matches(['\0', ' ']).to_string())
}

/// Texte en UTF-8, sinon en codage Windows occidental, encore courant sur les serveurs.
fn text(b: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(b) {
        return s.to_string();
    }
    b.iter()
        .map(|c| match c {
            0x80 => '€',
            0x85 => '…',
            0x91 => '‘',
            0x92 => '’',
            0x93 => '“',
            0x94 => '”',
            0x96 => '–',
            0x97 => '—',
            0x9c => 'œ',
            c => *c as char,
        })
        .collect()
}

// ---------------------------------------------------------------- connexion

enum Body {
    Raw { read: Box<dyn Read + Send>, metaint: usize, finite: bool },
    /// Flux découpé en morceaux (.m3u8) : ffmpeg le suit lui-même, sans titres.
    Hls { url: String, finite: bool },
}

struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    read: Box<dyn Read + Send>,
}

impl Reply {
    fn get(&self, name: &str) -> &str {
        self.headers.iter().find(|h| h.0.eq_ignore_ascii_case(name)).map_or("", |h| h.1.as_str())
    }
}

/// Suit les redirections et les listes (.m3u, .pls) jusqu'au flux.
/// Une liste qui dit où elle finit est une émission à la demande, pas un direct. Une liste de qualités renvoie à
/// d'autres listes : la première suffit pour le savoir.
fn ends(url: &str, t: &str) -> bool {
    if t.contains("#EXT-X-ENDLIST") {
        return true;
    }
    if !t.contains("#EXT-X-STREAM-INF") {
        return false;
    }
    let Some(next) = t.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#')) else { return false };
    let mut b = vec![];
    get(&join(url, next)).is_ok_and(|r| (200..300).contains(&r.status) && r.read.take(4 << 20).read_to_end(&mut b).is_ok()) && text(&b).contains("#EXT-X-ENDLIST")
}

fn find_body(url: &str) -> Result<Body, String> {
    let mut url = url.trim().to_string();
    for _ in 0..8 {
        if !url.starts_with("http://") && !url.starts_with("https://") {
            return Err(t!("l'adresse doit commencer par http:// ou https://").into());
        }
        // Une liste ou une redirection ne peut pas glisser d'autres lignes dans la demande.
        if url.contains(|c: char| c.is_control() || c == ' ') {
            return Err(t!("adresse invalide").into());
        }
        let r = get(&url)?;
        if (300..400).contains(&r.status) && !r.get("Location").is_empty() {
            url = join(&url, r.get("Location"));
            continue;
        }
        match r.status {
            200..=299 => {}
            401 | 403 => return Err(tf!("accès refusé par le serveur ({})", r.status)),
            404 => return Err(t!("flux introuvable sur le serveur (404)").into()),
            c => return Err(tf!("erreur du serveur ({c})")),
        }
        let mime = r.get("Content-Type").split(';').next().unwrap_or("").trim().to_lowercase();
        if mime == "text/html" {
            return Err(t!("l'adresse mène à une page web, pas à un flux").into());
        }
        let path = url.split(['?', '#']).next().unwrap_or("").to_lowercase();
        let list = mime.contains("mpegurl") || mime.contains("scpls") || mime.contains("pls+xml") || [".m3u", ".m3u8", ".pls"].iter().any(|e| path.ends_with(e));
        if list && mime != "audio/mpeg" && mime != "audio/aac" {
            let mut b = vec![];
            let _ = r.read.take(65_536).read_to_end(&mut b);
            let t = text(&b);
            if t.contains("#EXT-X-") {
                let finite = ends(&url, &t);
                return Ok(Body::Hls { url, finite });
            }
            url = t.lines().find_map(list_entry).map(|u| join(&url, u)).ok_or(t!("la liste ne contient aucune adresse"))?;
            continue;
        }
        let metaint = r.get("icy-metaint").parse().unwrap_or(0);
        let finite = metaint == 0 && r.get("Content-Length").parse::<u64>().is_ok_and(|n| n > 0);
        return Ok(Body::Raw { read: r.read, metaint, finite });
    }
    Err(t!("trop de redirections").into())
}

/// Adresse portée par une ligne de liste .m3u ou .pls.
fn list_entry(line: &str) -> Option<&str> {
    let l = line.trim();
    let l = if l.len() > 4 && l.is_char_boundary(4) && l[..4].eq_ignore_ascii_case("file") { l.split_once('=')?.1.trim() } else { l };
    l.starts_with("http").then_some(l)
}

fn join(base: &str, to: &str) -> String {
    if to.contains("://") {
        return to.to_string();
    }
    let root = base.find("://").map_or(0, |i| i + 3);
    // « //serveur/flux » : même protocole, autre serveur.
    if to.starts_with("//") {
        return format!("{}{to}", &base[..root.saturating_sub(2)]);
    }
    let host_end = base[root..].find('/').map_or(base.len(), |i| root + i);
    if to.starts_with('/') {
        return format!("{}{to}", &base[..host_end]);
    }
    let dir = base[host_end..].rfind('/').map_or(host_end, |i| host_end + i);
    format!("{}/{to}", &base[..dir])
}

fn get(url: &str) -> Result<Reply, String> {
    match url.strip_prefix("http://") {
        Some(rest) => {
            let r = get_plain(rest)?;
            // Réponse en morceaux malgré HTTP/1.0 : laissée à la bibliothèque.
            if r.get("Transfer-Encoding").eq_ignore_ascii_case("chunked") { get_lib(url) } else { Ok(r) }
        }
        None => get_lib(url),
    }
}

fn get_lib(url: &str) -> Result<Reply, String> {
    let agent = ureq::AgentBuilder::new().timeout_connect(TIMEOUT).timeout_read(TIMEOUT).redirects(0).user_agent("RTOne").build();
    let r = match agent.get(url).set("Icy-MetaData", "1").call() {
        Ok(r) | Err(ureq::Error::Status(_, r)) => r,
        Err(ureq::Error::Transport(t)) => return Err(tf!("connexion impossible ({t})")),
    };
    let headers = r.headers_names().into_iter().filter_map(|n| r.header(&n).map(|v| (n.clone(), v.to_string()))).collect();
    Ok(Reply { status: r.status(), headers, read: Box::new(r.into_reader()) })
}

/// Requête écrite à la main : les serveurs SHOUTcast répondent « ICY 200 OK », ce qu'une
/// bibliothèque HTTP refuse.
fn get_plain(rest: &str) -> Result<Reply, String> {
    let bad = |e: std::io::Error| tf!("connexion impossible ({e})");
    let cut = rest.find(['/', '?']).unwrap_or(rest.len());
    let (host, path) = rest.split_at(cut);
    let path = if path.starts_with('/') { path.to_string() } else { format!("/{path}") };
    let addr = if host.rsplit(':').next().is_some_and(|p| host.contains(':') && p.parse::<u16>().is_ok()) { host.to_string() } else { format!("{host}:80") };
    let mut sock = Err(t!("adresse introuvable").to_string());
    for a in addr.to_socket_addrs().map_err(|_| tf!("serveur « {host} » introuvable"))? {
        sock = TcpStream::connect_timeout(&a, TIMEOUT).map_err(bad);
        if sock.is_ok() {
            break;
        }
    }
    let mut sock = sock?;
    let _ = sock.set_read_timeout(Some(TIMEOUT));
    let _ = sock.set_write_timeout(Some(TIMEOUT));
    // En un seul envoi : certains serveurs ne lisent que le premier paquet.
    let req = format!("GET {path} HTTP/1.0\r\nHost: {host}\r\nUser-Agent: RTOne\r\nIcy-MetaData: 1\r\nAccept: */*\r\nConnection: close\r\n\r\n");
    sock.write_all(req.as_bytes()).map_err(bad)?;
    let mut r = BufReader::new(sock);
    let mut line = || -> Result<String, String> {
        let mut b = vec![];
        (&mut r).take(8192).read_until(b'\n', &mut b).map_err(bad)?;
        Ok(text(&b).trim_end().to_string())
    };
    let status = line()?.split_whitespace().nth(1).and_then(|c| c.parse().ok()).ok_or(t!("réponse incompréhensible du serveur"))?;
    let mut headers = vec![];
    for _ in 0..100 {
        let l = line()?;
        if l.is_empty() {
            break;
        }
        if let Some((k, v)) = l.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    Ok(Reply { status, headers, read: Box::new(r) })
}

/// Vrai si le titre contient l'un des textes qui mettent fin au flux.
pub fn cuts(stop_on: &[String], title: &str) -> bool {
    let t = title.to_lowercase();
    stop_on.iter().map(|s| s.trim().to_lowercase()).any(|s| !s.is_empty() && t.contains(&s))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    #[test]
    fn adresses_de_flux() {
        assert_eq!(join("https://a.be/x/y.m3u", "//cdn.be/z"), "https://cdn.be/z");
        assert_eq!(join("http://a.be/x/y.m3u", "z"), "http://a.be/x/z");
        assert!(find_body("http://a.be/x\r\nHost: b").is_err());
    }

    /// Une émission à la demande a une fin ; un direct, non.
    #[test]
    fn hls_avec_ou_sans_fin() {
        let u = "http://a.be/x.m3u8";
        assert!(ends(u, "#EXTM3U\n#EXTINF:6,\na.ts\n#EXT-X-ENDLIST\n"));
        assert!(!ends(u, "#EXTM3U\n#EXTINF:6,\na.ts\n"));
    }

    /// Serveur de flux local. `/direct` : un son continu dont le titre change après `secs` secondes de
    /// son. `/muet` accepte la connexion et n'envoie rien.
    pub fn serveur(secs: f64) -> String {
        let srv = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", srv.local_addr().unwrap());
        std::thread::spawn(move || {
            for s in srv.incoming() {
                let mut s = s.unwrap();
                std::thread::spawn(move || {
                    let mut b = [0u8; 2048];
                    let n = s.read(&mut b).unwrap_or(0);
                    let req = String::from_utf8_lossy(&b[..n]).to_string();
                    match req.split(' ').nth(1).unwrap_or("") {
                        "/liste.pls" => drop(write!(s, "HTTP/1.0 200 OK\r\nContent-Type: audio/x-scpls\r\n\r\n[playlist]\r\nFile1=http://{}/go\r\n", s.local_addr().unwrap())),
                        "/liste.m3u" => drop(write!(s, "HTTP/1.0 200 OK\r\nContent-Type: audio/x-mpegurl\r\n\r\n#EXTM3U\r\nhttp://{}/go\r\n", s.local_addr().unwrap())),
                        "/go" => drop(s.write_all(b"HTTP/1.0 302 Found\r\nLocation: /direct\r\n\r\n")),
                        "/muet" => std::thread::sleep(Duration::from_secs(20)),
                        "/direct" => direct(s, secs, false),
                        "/dtmf" => direct(s, secs, true),
                        _ => drop(s.write_all(b"HTTP/1.0 404 Not Found\r\n\r\n")),
                    }
                });
            }
        });
        base
    }

    /// `signal` : la séquence A9# après `secs`, au lieu du titre.
    fn direct(mut s: TcpStream, secs: f64, signal: bool) {
        const BLOC: usize = 1600;
        let _ = write!(s, "ICY 200 OK\r\nicy-metaint:{BLOC}\r\nContent-Type: audio/x-wav\r\n\r\n");
        // WAV mono 8 kHz sans fin annoncée : 16 000 octets par seconde.
        let mut son = b"RIFF\xff\xff\xff\xffWAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\xff\xff\xff\xff".to_vec();
        let (t0, mut sent) = (Instant::now(), 0usize);
        let mut bips = signal.then(|| dtmf::signal("A9#", 8000));
        loop {
            if sent as f64 / 16_000.0 >= secs {
                son.extend(bips.take().unwrap_or_default().into_iter().flat_map(i16::to_le_bytes));
            }
            while son.len() < BLOC {
                son.extend(8000i16.to_le_bytes());
            }
            let bloc: Vec<u8> = son.drain(..BLOC).collect();
            sent += BLOC;
            let titre: &[u8] = if signal || (sent as f64) / 16_000.0 < secs { b"StreamTitle='L\xe9a - Direct';StreamUrl='';" } else { b"StreamTitle='*** FIN Direct ***';" };
            let mut meta = titre.to_vec();
            meta.resize(meta.len().div_ceil(16) * 16, 0);
            if s.write_all(&bloc).and_then(|_| s.write_all(&[(meta.len() / 16) as u8])).and_then(|_| s.write_all(&meta)).is_err() {
                return;
            }
            // Une avance de 2 s, comme un vrai serveur, puis le temps réel.
            while sent as f64 / 16_000.0 > t0.elapsed().as_secs_f64() + 2.0 {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    fn ouvert(seq: &str, on_air: bool) -> LiveStream {
        let l = LiveStream { url: String::new(), st: Arc::new(Mutex::new(State::new())) };
        l.stop_signal(seq);
        let mut s = lock(&l.st);
        s.status = Status::Live;
        s.on_air = on_air;
        drop(s);
        l
    }

    /// Donne `mono` au flux par petits morceaux, et lit tout ce qu'il veut bien rendre à mesure :
    /// le pire cas, où la réserve est toujours au plus bas. Rend le son lu, et s'il s'est terminé.
    fn passe(l: &LiveStream, mono: &[i16]) -> (Vec<i16>, bool) {
        let (mut src, mut out) = (l.source(), vec![]);
        for c in mono.chunks(1024) {
            lock(&l.st).push(&dtmf::tests::stereo(c));
            loop {
                let Some(v) = src.next() else { return (out.iter().step_by(2).copied().collect(), true) };
                if lock(&l.st).primed {
                    out.push(v);
                } else {
                    // Silence d'attente : rien à lire pour l'instant.
                    src.at = src.block.len();
                    break;
                }
            }
        }
        (out.iter().step_by(2).copied().collect(), false)
    }

    #[test]
    fn signal_dtmf_jamais_a_l_antenne() {
        use dtmf::tests::{sine, touches};
        let musique = sine(440.0, 6.0, 0.5);
        for seq in ["A9#", "*12#", "3456780B"] {
            let son = [&musique[..], &dtmf::signal(seq, RATE), &musique].concat();
            assert!(!touches(RATE, &son).is_empty());
            let l = ouvert(seq, true);
            let (out, fini) = passe(&l, &son);
            assert!(fini && l.cut(), "{seq} : le flux doit finir");
            assert!(touches(RATE, &out).is_empty(), "{seq} s'entend");
            // Coupé juste avant le signal, au plus 60 ms trop tôt, et rien de changé avant le fondu.
            let manque = (musique.len() - out.len()) as f64 / RATE as f64;
            assert!((0.0..0.06).contains(&manque), "{seq} : {manque} s");
            let fondu = out.len() - 960;
            assert!(out[..fondu] == musique[..fondu]);
            assert!(out[out.len() - 20..].iter().all(|s| s.abs() < 500), "fondu de sortie");
        }
        // Séquence incomplète, autre séquence, ou coupure désactivée : tout passe, sans retouche.
        for (seq, recu, retenu) in [("A9#", "A9", AHEAD), ("A9#", "*12#", AHEAD), ("", "A9#", 0), ("A", "A", 0)] {
            let son = [&musique[..], &dtmf::signal(recu, RATE), &musique].concat();
            let l = ouvert(seq, true);
            let (out, fini) = passe(&l, &son);
            assert!(!fini && !l.cut(), "« {recu} » a coupé");
            assert!(out[..] == son[..out.len()] && son.len() - out.len() <= (PRIME + retenu) / 2, "« {recu} » pour « {seq} »");
            assert_eq!(lock(&l.st).ear.is_some(), retenu > 0);
        }
        // Connexion perdue pendant l'écoute : le son retenu sort aussi.
        let l = ouvert("A9#", true);
        let mut s = lock(&l.st);
        s.push(&dtmf::tests::stereo(&musique));
        s.status = Status::Lost(String::new());
        let (mut b, mut n) = (vec![], 0);
        while s.pull(&mut b, 960) && s.primed {
            n += b.len();
        }
        assert_eq!(n, musique.len() * 2);
    }

    /// Un signal reçu avant l'antenne finissait autre chose : il ne coupe pas, et ne s'entend pas.
    #[test]
    fn signal_dtmf_avant_l_antenne() {
        use dtmf::tests::{sine, touches};
        let musique = sine(440.0, 6.0, 0.5);
        let son = [&musique[..], &dtmf::signal("A9#", RATE), &musique[..RATE as usize]].concat();
        // La séquence est connue dès l'ouverture, ou donnée une fois le son déjà en réserve.
        for avant in [true, false] {
            let l = ouvert(if avant { "A9#" } else { "" }, false);
            for c in son.chunks(1024) {
                lock(&l.st).push(&dtmf::tests::stereo(c));
            }
            l.stop_signal("A9#");
            let (out, fini) = passe(&l, &musique);
            assert!(!fini && !l.cut());
            assert!(out.len() > RATE as usize * 3 && touches(RATE, &out).is_empty());
            // Le même signal, une fois à l'antenne, coupe.
            let (out, fini) = passe(&l, &son);
            assert!(fini && touches(RATE, &out).is_empty());
        }
    }

    #[test]
    fn titres_du_flux() {
        assert_eq!(stream_title(b"StreamTitle='L'\xe9t\xe9 - D'ici';StreamUrl='x';\0\0").unwrap(), "L'été - D'ici");
        assert_eq!(stream_title("StreamTitle='Été';\0".as_bytes()).unwrap(), "Été");
        assert_eq!(stream_title(b"StreamTitle='';").unwrap(), "");
        assert_eq!(stream_title(b"StreamUrl='x';"), None);
        let on = [" fin direct ".to_string(), String::new()];
        assert!(cuts(&on, "*** FIN DIRECT ***") && !cuts(&on, "Léa - Direct") && !cuts(&[" ".into()], "x"));
        // Le titre déjà là au départ ne compte pas ; les suivants, une fois arrivés à l'oreille.
        let mut s = State::new();
        s.titles.extend([(0, "Fin".to_string()), (4, "A".into()), (6, "A".into()), (8, "Fin".into())]);
        s.on_air = true;
        s.follow_titles();
        assert!(s.fresh.is_empty() && s.title == "Fin");
        s.played = 7;
        s.follow_titles();
        assert_eq!(s.fresh, ["A"]);
        s.played = 8;
        s.follow_titles();
        assert_eq!(s.fresh, ["A", "Fin"]);
    }

    #[test]
    fn adresses_et_listes() {
        assert_eq!(join("http://a:80/x/y.m3u", "z.mp3"), "http://a:80/x/z.mp3");
        assert_eq!(join("http://a", "/z"), "http://a/z");
        let base = serveur(9.0);
        for p in ["/direct", "/go", "/liste.pls", "/liste.m3u"] {
            // La réponse « ICY 200 OK » est comprise et l'intervalle des titres est lu.
            let b = find_body(&format!("{base}{p}"));
            assert!(matches!(b, Ok(Body::Raw { metaint: 1600, finite: false, .. })), "{p} : {:?}", b.err());
        }
        assert!(find_body(&format!("{base}/rien")).err().unwrap().contains("404"));
        assert!(find_body("ftp://x").is_err());
    }

    /// RTONE_STREAM=http://... : écoute un vrai flux pendant 12 s.
    #[test]
    #[ignore]
    fn flux_reel() {
        let url = std::env::var("RTONE_STREAM").unwrap();
        let l = LiveStream::open(&url, &crate::streaming::find_ffmpeg().unwrap());
        std::thread::sleep(Duration::from_secs(5));
        let stock = || lock(&l.st).buf.len() as f64 / SEC as f64;
        println!("{:?} · réserve {:.1} s · « {} »", l.status(), stock(), l.title());
        let mut src = l.source();
        let (t0, mut n, mut top) = (Instant::now(), 0usize, 0i16);
        while t0.elapsed().as_secs() < 7 {
            while n < (t0.elapsed().as_secs_f64() * SEC as f64) as usize {
                top = top.max(src.next().unwrap());
                n += 1;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        println!("crête {top} · réserve {:.1} s · sans son {:.1} s · « {} »", stock(), l.silent(), l.title());
        assert!(top > 500 && l.silent() == 0.0);
    }
}
