//! Compte des utilisateurs : une fois par jour, dit à radiotools.be que le programme est utilisé.
//!
//! Tout ce qui part est dans `send` : le nom du programme, sa version, le système, et si c'est la première fois du
//! mois. Pas d'identifiant : c'est ce fichier-ci, sur ce PC, qui retient la date du dernier envoi, pour ne compter
//! qu'une fois par jour. Se coupe dans Configuration > Général ; rien ne part alors, pas même ce choix.
//! Le même fichier sert dans RT One, RT Link et RT Voip.

use chrono::{DateTime, Datelike, Utc};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const URL: &str = "https://www.radiotools.be/rtone/ping.php";
const DAY: i64 = 86_400;
/// Sans internet : attente avant chaque nouvel essai, la dernière valant pour les suivants.
const RETRY: [u64; 3] = [60, 600, 3600];

static ON: AtomicBool = AtomicBool::new(false);

pub fn set_enabled(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

/// Un envoi au lancement, puis toutes les 24 heures.
pub fn start(app: &'static str, dir: PathBuf, on: bool) {
    if cfg!(test) {
        return;
    }
    set_enabled(on);
    let file = dir.join("dernier-comptage.txt");
    let mut last = std::fs::read_to_string(&file).ok().and_then(|s| s.trim().parse::<i64>().ok());
    let _ = std::thread::Builder::new().name("comptage".into()).spawn(move || {
        let (mut launch, mut fails) = (true, 0);
        let mut next = Instant::now();
        loop {
            if ON.load(Ordering::Relaxed) && Instant::now() >= next {
                let now = Utc::now().timestamp();
                if !due(last, now, launch) {
                    launch = false;
                } else if send(URL, app, new_month(last, now)) {
                    (last, launch, fails) = (Some(now), false, 0);
                    let _ = std::fs::write(&file, now.to_string());
                } else {
                    next = Instant::now() + Duration::from_secs(RETRY[fails]);
                    fails = (fails + 1).min(RETRY.len() - 1);
                }
            }
            std::thread::sleep(Duration::from_secs(30));
        }
    });
}

/// Jamais deux fois le même jour, en heure universelle comme sur le site. Deux minutes de marge sur les 24 heures :
/// un programme toujours ouvert ne glisse pas peu à peu jusqu'à sauter un jour.
fn due(last: Option<i64>, now: i64, launch: bool) -> bool {
    last.is_none_or(|l| l.div_euclid(DAY) != now.div_euclid(DAY) && (launch || now < l || now - l >= DAY - 120))
}

fn new_month(last: Option<i64>, now: i64) -> bool {
    let month = |t| DateTime::from_timestamp(t, 0).map(|d: DateTime<Utc>| (d.year(), d.month()));
    last.is_none_or(|l| month(l) != month(now))
}

/// Vrai si le site a compté.
fn send(url: &str, app: &str, new_month: bool) -> bool {
    let os = if cfg!(target_os = "windows") {
        "win"
    } else if cfg!(target_os = "macos") {
        "mac"
    } else {
        "linux"
    };
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(15)).redirects(0).build();
    let form = [("app", app), ("v", env!("CARGO_PKG_VERSION")), ("os", os), ("mois", if new_month { "1" } else { "0" })];
    agent.post(url).send_form(&form).is_ok_and(|r| r.status() == 204)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn une_fois_par_jour() {
        let t = |s: &str| DateTime::parse_from_rfc3339(s).unwrap().timestamp();
        let monday = Some(t("2026-06-29T10:00:00Z"));
        assert!(due(None, t("2026-06-29T10:00:00Z"), true));
        assert!(!due(monday, t("2026-06-29T23:59:00Z"), true), "relancé le même jour");
        assert!(due(monday, t("2026-06-30T08:00:00Z"), true), "relancé le lendemain");
        assert!(!due(monday, t("2026-06-30T08:00:00Z"), false), "resté ouvert : pas encore 24 heures");
        assert!(due(monday, t("2026-06-30T10:00:00Z"), false));
        assert!(due(monday, t("2026-06-20T10:00:00Z"), false), "horloge remise à l'heure");
        assert!(!new_month(monday, t("2026-06-30T10:00:00Z")));
        assert!(new_month(monday, t("2026-07-01T10:00:00Z")) && new_month(monday, t("2027-06-30T10:00:00Z")) && new_month(None, 0));
    }

    /// Ouvert mille jours sans arrêt : un envoi chaque jour, ni plus ni moins.
    #[test]
    fn toujours_ouvert() {
        let (start, mut last, mut n) = (1_800_000_000, None, 0);
        for now in (start..start + 1000 * DAY).step_by(31) {
            if due(last, now, last.is_none()) {
                assert!(last.is_none_or(|l: i64| l.div_euclid(DAY) + 1 == now.div_euclid(DAY)));
                (last, n) = (Some(now), n + 1);
            }
        }
        assert!((1000..=1001).contains(&n), "{n}");
    }

    /// Exactement ce qui est annoncé dans la configuration, et rien d'autre.
    #[test]
    fn ce_qui_part() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/ping.php", l.local_addr().unwrap());
        let site = std::thread::spawn(move || {
            ["204 No Content", "200 OK", "503 Service Unavailable"].map(|code| {
                let (mut c, _) = l.accept().unwrap();
                let (mut got, mut b) = (String::new(), [0; 2048]);
                while !got.contains("mois=") {
                    let n = c.read(&mut b).unwrap();
                    got.push_str(std::str::from_utf8(&b[..n]).unwrap());
                }
                write!(c, "HTTP/1.1 {code}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                got
            })
        });
        assert!(send(&url, "essai", true));
        assert!(!send(&url, "essai", false), "une autre page a répondu");
        assert!(!send(&url, "essai", false));
        let got = site.join().unwrap();
        let (head, body) = got[0].split_once("\r\n\r\n").unwrap();
        let mut names: Vec<String> = head.lines().skip(1).map(|h| h.split(':').next().unwrap().to_lowercase()).collect();
        // Selon les réglages de ureq dans chaque programme.
        names.retain(|n| n != "accept-encoding");
        names.sort();
        assert_eq!(names, ["accept", "content-length", "content-type", "host", "user-agent"], "{head}");
        let os = if cfg!(windows) { "win" } else if cfg!(target_os = "macos") { "mac" } else { "linux" };
        assert_eq!(body, format!("app=essai&v={}&os={os}&mois=1", env!("CARGO_PKG_VERSION")));
        assert!(got[1].ends_with("mois=0"));
        assert!(!send("http://127.0.0.1:1/", "essai", true));
    }

    /// Le vrai fichier PHP, servi sur ce PC : `RTONE_PING=http://127.0.0.1:8000/ping.php`.
    #[test]
    #[ignore]
    fn vraie_page() {
        let url = std::env::var("RTONE_PING").unwrap();
        assert!(["rtone", "rtlink", "rtvoip"].iter().all(|a| send(&url, a, true)));
        assert!(!send(&url, "autre", true));
    }
}
