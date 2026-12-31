//! Synchronisation automatique SNTP (RFC 4330, UDP port 123) avec l'horloge atomique universelle.
//! Calcule le décalage horaire en compensant la latence réseau aller-retour :
//!   delay  = (t4 - t1) - (t3 - t2)
//!   offset = ((t2 - t1) + (t3 - t4)) / 2
//! Aucune dépendance externe.

use chrono::{DateTime, Duration, Local};
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration as StdDuration, SystemTime, UNIX_EPOCH};

/// Écart entre l'époque NTP (1900-01-01) et l'époque Unix (1970-01-01), en secondes.
const NTP_UNIX_OFFSET: f64 = 2_208_988_800.0;

const SERVERS: &[&str] = &[
    "time.cloudflare.com:123",
    "pool.ntp.org:123",
    "europe.pool.ntp.org:123",
    "time.google.com:123",
];

static STARTED: AtomicBool = AtomicBool::new(false);
static ENABLED: AtomicBool = AtomicBool::new(true);
static SYNCED: AtomicBool = AtomicBool::new(false);
static FORCE_SYNC: AtomicBool = AtomicBool::new(false);
static OFFSET_MS: AtomicI64 = AtomicI64::new(0);
/// Horloge du PC et chronomètre au dernier passage, pour voir l'horloge sauter.
static MARK: Mutex<Option<(SystemTime, std::time::Instant)>> = Mutex::new(None);
static RTT_MS: AtomicI64 = AtomicI64::new(0);
static SERVER: OnceLock<Mutex<String>> = OnceLock::new();

fn server_slot() -> &'static Mutex<String> {
    SERVER.get_or_init(|| Mutex::new(String::new()))
}

pub fn set_enabled(on: bool) {
    let was = ENABLED.swap(on, Ordering::Relaxed);
    if on && !was {
        FORCE_SYNC.store(true, Ordering::Relaxed);
    }
}

/// Démarre le fil de synchronisation automatique (au lancement, puis une fois par jour).
pub fn start() {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::Builder::new()
        .name("rtone-ntp".into())
        .spawn(|| {
            let mut next_sync = StdDuration::ZERO;
            // Pas encore d'Internet au démarrage : nouvel essai après une minute, puis de moins en moins souvent.
            let mut fails = 0u32;
            let mut waited = StdDuration::ZERO;
            loop {
                follow_clock();
                if !ENABLED.load(Ordering::Relaxed) {
                    std::thread::sleep(StdDuration::from_secs(2));
                    continue;
                }
                if waited < next_sync && !FORCE_SYNC.swap(false, Ordering::Relaxed) {
                    std::thread::sleep(StdDuration::from_secs(2));
                    waited += StdDuration::from_secs(2);
                    continue;
                }
                waited = StdDuration::ZERO;
                match sync_once() {
                    Ok((offset_ms, rtt_ms, srv)) => {
                        let first = !SYNCED.swap(true, Ordering::Relaxed);
                        let prev = OFFSET_MS.swap(offset_ms, Ordering::Relaxed);
                        RTT_MS.store(rtt_ms, Ordering::Relaxed);
                        if let Ok(mut g) = server_slot().lock() {
                            *g = srv.clone();
                        }
                        if first || (offset_ms - prev).abs() >= 100 {
                            crate::logger::log(
                                "NTP",
                                &format!("Horloge atomique synchronisée ({srv}) : décalage {offset_ms:+} ms, latence {rtt_ms} ms"),
                            );
                        }
                        fails = 0;
                        next_sync = StdDuration::from_secs(24 * 60 * 60);
                    }
                    Err(()) => {
                        if fails == 0 {
                            crate::logger::log(
                                "ERROR",
                                "Impossible de synchroniser l'horloge avec l'horloge atomique (NTP) — nouvel essai dans une minute",
                            );
                        }
                        next_sync = retry_in(fails);
                        fails += 1;
                    }
                }
            }
        })
        .ok();
}

/// Windows vient de corriger l'horloge du PC (ou quelqu'un l'a changée) : l'ancien décalage ferait sauter l'heure d'autant.
/// Il est ajusté tout de suite, puis mesuré de nouveau.
fn follow_clock() {
    let (sys, mono) = (SystemTime::now(), std::time::Instant::now());
    let Ok(mut mark) = MARK.lock() else { return };
    let Some((s0, m0)) = mark.replace((sys, mono)) else { return };
    if !SYNCED.load(Ordering::Relaxed) {
        return;
    }
    let went = sys.duration_since(s0).map_or_else(|e| -(e.duration().as_millis() as i64), |d| d.as_millis() as i64);
    let jump = went - (mono - m0).as_millis() as i64;
    if jump.abs() >= 400 {
        OFFSET_MS.fetch_sub(jump, Ordering::Relaxed);
        FORCE_SYNC.store(true, Ordering::Relaxed);
        crate::logger::log("NTP", &format!("L'horloge du PC a changé de {jump:+} ms : nouvelle mesure"));
    }
}

/// Attente après `fails` échecs déjà connus : une minute, doublée à chaque fois, une heure au plus.
fn retry_in(fails: u32) -> StdDuration {
    StdDuration::from_secs(60 << fails.min(6)).min(StdDuration::from_secs(3600))
}

/// L'heure de tout RT One, affichage comme programmation : heure locale corrigée par le décalage NTP mesuré
/// (ou heure système si désactivé).
pub fn now() -> DateTime<Local> {
    if !ENABLED.load(Ordering::Relaxed) {
        return Local::now();
    }
    let offset = OFFSET_MS.load(Ordering::Relaxed);
    Local::now() + Duration::milliseconds(offset)
}

/// Indique l'état de la synchronisation (pour l'info-bulle de l'horloge).
pub fn status_text() -> String {
    if !ENABLED.load(Ordering::Relaxed) {
        return "Heure du système (synchro atomique NTP désactivée)".into();
    }
    if !SYNCED.load(Ordering::Relaxed) {
        return "Heure du système (synchro atomique NTP en attente)".into();
    }
    let off = OFFSET_MS.load(Ordering::Relaxed);
    let rtt = RTT_MS.load(Ordering::Relaxed);
    let srv = server_slot().lock().map(|g| g.clone()).unwrap_or_default();
    format!("Horloge atomique synchronisée ({srv})\nDécalage : {off:+} ms · Latence : {rtt} ms")
}

fn unix_secs_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn read_ntp_ts(buf: &[u8], off: usize) -> f64 {
    let secs = u32::from_be_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]) as f64;
    let frac = u32::from_be_bytes([buf[off + 4], buf[off + 5], buf[off + 6], buf[off + 7]]) as f64;
    secs + frac / 4_294_967_296.0 - NTP_UNIX_OFFSET
}

fn stamp(t: f64) -> [u8; 8] {
    let t = t + NTP_UNIX_OFFSET;
    let mut b = [0u8; 8];
    b[..4].copy_from_slice(&(t.floor() as u64 as u32).to_be_bytes());
    b[4..].copy_from_slice(&((t.fract() * 4_294_967_296.0) as u32).to_be_bytes());
    b
}

/// Réponse d'un serveur à l'heure, à cette demande précise.
fn answers(resp: &[u8; 48], ask: &[u8; 48]) -> bool {
    let (leap, mode) = (resp[0] >> 6, resp[0] & 7);
    leap != 3 && mode == 4 && resp[24..32] == ask[40..48]
}

fn sync_once() -> Result<(i64, i64, String), ()> {
    let sock = UdpSocket::bind("0.0.0.0:0").map_err(|_| ())?;
    sock.set_read_timeout(Some(StdDuration::from_secs(2))).map_err(|_| ())?;
    sock.set_write_timeout(Some(StdDuration::from_secs(2))).map_err(|_| ())?;

    // Paquet client SNTP v4 (LI=0, VN=4, Mode=3 -> 0x23).
    let mut pkt = [0u8; 48];
    pkt[0] = 0x23;

    let mut resp = [0u8; 48];
    for &srv in SERVERS {
        // Relié à ce serveur : le système jette ce qui vient d'ailleurs, et une réponse en retard d'un autre.
        if sock.connect(srv).is_err() {
            continue;
        }
        let t1 = unix_secs_now();
        // L'heure d'envoi, que le serveur doit renvoyer telle quelle.
        pkt[40..48].copy_from_slice(&stamp(t1));
        if sock.send(&pkt).is_err() {
            continue;
        }
        let Ok(n) = sock.recv(&mut resp) else {
            continue;
        };
        let t4 = unix_secs_now();
        if n < 48 || !answers(&resp, &pkt) {
            continue;
        }
        // Rejette un paquet "Kiss-o'-Death" (stratum == 0) ou non synchronisé (stratum > 15).
        let stratum = resp[1];
        if stratum == 0 || stratum > 15 {
            continue;
        }
        let t2 = read_ntp_ts(&resp, 32);
        let t3 = read_ntp_ts(&resp, 40);
        if t2 <= 0.0 || t3 <= 0.0 {
            continue;
        }
        let rtt = ((t4 - t1) - (t3 - t2)).max(0.0);
        let offset = ((t2 - t1) + (t3 - t4)) * 0.5;
        // Garde-fou : ignore une réponse aberrante (> 24 h).
        if offset.abs() > 86_400.0 || rtt > 5.0 {
            continue;
        }
        return Ok(((offset * 1000.0).round() as i64, (rtt * 1000.0).round() as i64, srv.to_string()));
    }
    Err(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nouvel_essai_de_plus_en_plus_tard() {
        assert_eq!([0, 1, 2, 5, 6, 40].map(|n| retry_in(n).as_secs() / 60), [1, 2, 4, 32, 60, 60]);
    }

    #[test]
    fn reponse_a_cette_demande_seulement() {
        let t = 1_800_000_000.25;
        let (mut ask, mut resp) = ([0u8; 48], [0u8; 48]);
        ask[40..48].copy_from_slice(&stamp(t));
        assert!((read_ntp_ts(&ask, 40) - t).abs() < 0.001);
        resp[0] = 0x24;
        assert!(!answers(&resp, &ask), "réponse à une autre demande");
        resp[24..32].copy_from_slice(&ask[40..48]);
        assert!(answers(&resp, &ask));
        resp[0] = 0xe4;
        assert!(!answers(&resp, &ask), "serveur pas à l'heure");
    }

    /// Vrais serveurs, par Internet.
    #[test]
    #[ignore]
    fn vraie_heure() {
        println!("{:?}", sync_once().unwrap());
    }
}
