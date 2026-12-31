//! Un seul RT One à la fois, et relance après un plantage.
//!
//! Le programme lancé par l'utilisateur ne fait que surveiller : il démarre le vrai RT One, attend sa fin, et le relance
//! s'il s'est arrêté sur une erreur. Une fermeture normale, ou un arrêt depuis le gestionnaire des tâches, reste un arrêt.
//! Sur Mac, c'est l'inverse : le programme lancé est RT One, et il lance son veilleur (`mac`).

use std::fs::File;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Posée sur le RT One surveillé.
const WATCHED: &str = "RTONE_GARDE";
/// Posée quand un RT One finit de se fermer : on l'attend.
pub const AFTER: &str = "RTONE_APRES";
/// Posée après un plantage : l'automatique reprend s'il tournait.
const RESUME: &str = "RTONE_REPRISE";
/// Au-delà de ce nombre de plantages en dix minutes, relancer ne sert plus à rien.
const TRIES: usize = 3;

fn file(name: &str) -> PathBuf {
    crate::model::data_dir().join(name)
}

/// Verrou tenu tant que ce RT One tourne. `None` : un autre l'a déjà.
fn take(wait: Duration) -> Option<File> {
    let end = Instant::now() + wait;
    // Dossier en lecture seule : mieux vaut démarrer que refuser.
    let f = File::options().create(true).truncate(false).write(true).open(file("ouvert.lock")).ok();
    let Some(f) = f else { return File::open(std::env::current_exe().ok()?).ok() };
    loop {
        match f.try_lock() {
            Ok(()) => return Some(f),
            Err(std::fs::TryLockError::Error(_)) => return Some(f),
            Err(std::fs::TryLockError::WouldBlock) if Instant::now() >= end => return None,
            Err(std::fs::TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

fn patience() -> Duration {
    Duration::from_secs(if std::env::var_os(AFTER).is_some() || resumed() { 20 } else { 1 })
}

/// Demande au RT One déjà ouvert de passer devant.
fn call() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};
        AllowSetForegroundWindow(ASFW_ANY);
    }
    let _ = std::fs::write(file("montrer"), "");
}

/// Quelqu'un vient-il de relancer RT One ? À demander une fois par seconde environ.
pub fn called() -> bool {
    std::fs::remove_file(file("montrer")).is_ok()
}

/// Le verrou à garder jusqu'à la fin, ou `None` s'il faut s'arrêter là : un RT One est déjà ouvert.
pub fn enter() -> Option<File> {
    let lock = take(patience());
    if lock.is_none() {
        call();
    } else {
        let _ = std::fs::remove_file(file("montrer"));
    }
    lock
}

/// Relancé après un plantage.
pub fn resumed() -> bool {
    #[cfg(target_os = "macos")]
    if mac::falls().is_some() {
        return true;
    }
    std::env::var_os(RESUME).is_some()
}

/// Dernière minute où RT One tournait, et s'il était en automatique.
pub fn last_seen() -> Option<(i64, bool)> {
    let t = std::fs::read_to_string(file("vu.txt")).ok()?;
    let (at, auto) = t.trim().split_once(' ')?;
    Some((at.parse().ok()?, auto == "auto"))
}

pub fn note_seen(at: i64, auto: bool) {
    let _ = std::fs::write(file("vu.txt"), format!("{at} {}", if auto { "auto" } else { "manuel" }));
}

/// Arrêt sur une erreur du programme, et non voulu par quelqu'un.
fn crashed(s: &std::process::ExitStatus) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        // Instruction interdite, abandon, bus, calcul, mémoire.
        #[cfg(not(target_os = "macos"))]
        let bad = |n| matches!(n, 4 | 6 | 7 | 8 | 11);
        // Le Mac a d'autres numéros, et arrête souvent un programme fautif par un « trap » (5).
        #[cfg(target_os = "macos")]
        let bad = |n| matches!(n, 4 | 5 | 6 | 8 | 10 | 11);
        if s.signal().is_some_and(bad) {
            return true;
        }
    }
    crash_code(s.code())
}

/// 101 : erreur interne de RT One. Les autres viennent de Windows (0xC0000005 : mémoire…), sauf Ctrl+C et la fin de session.
fn crash_code(code: Option<i32>) -> bool {
    code.is_some_and(|c| c == 101 || ((c as u32) >= 0xC000_0000 && !matches!(c as u32, 0xC000_013A | 0xC000_0142)))
}

fn note(status: &str, again: bool) {
    crate::logger::log("ERROR", &format!("RT One s'est arrêté sur une erreur ({status}). {}", if again { "Il est relancé" } else { "Trop de fois de suite : il n'est plus relancé" }));
}

/// Surveille le vrai RT One. Rend faux si c'est à ce programme-ci de faire le travail.
pub fn watch() -> bool {
    #[cfg(target_os = "macos")]
    if mac::stand() {
        return true;
    }
    if !cfg!(any(windows, target_os = "linux")) || cfg!(debug_assertions) || std::env::var_os(WATCHED).is_some() {
        return false;
    }
    let Ok(exe) = std::env::current_exe() else { return false };
    let mut falls: Vec<Instant> = vec![];
    loop {
        let mut c = std::process::Command::new(&exe);
        c.args(std::env::args_os().skip(1)).env(WATCHED, "1");
        if !falls.is_empty() {
            c.env(RESUME, "1").env(AFTER, "1");
        }
        let status = match c.spawn().and_then(|mut p| p.wait()) {
            Ok(s) => s,
            Err(e) => {
                crate::logger::log("ERROR", &format!("Surveillance impossible : {e}"));
                return false;
            }
        };
        if !crashed(&status) {
            return true;
        }
        falls.retain(|t| t.elapsed() < Duration::from_secs(600));
        falls.push(Instant::now());
        let again = falls.len() <= TRIES;
        note(&status.to_string(), again);
        if !again {
            return true;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// Une application Mac doit être elle-même le programme lancé : sinon le Dock la croit bloquée, et « Quitter » ne lui
/// parvient pas. C'est donc RT One qui lance son veilleur : le même programme, sans fenêtre, qui attend sa fin et le rouvre.
#[cfg(target_os = "macos")]
pub mod mac {
    use super::TRIES;
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::path::Path;
    use std::process::{Command, ExitStatus, Stdio};
    use std::time::Duration;

    /// Posée sur le veilleur : le numéro du RT One à surveiller.
    const WATCHER: &str = "RTONE_VEILLEUR";
    /// Donné au RT One rouvert, avec l'heure des derniers plantages. Un argument : « open » ne transmet pas les variables.
    const AGAIN: &str = "--reprise";

    /// Plantages récents (secondes), si RT One vient d'être rouvert après l'un d'eux.
    pub(super) fn falls() -> Option<Vec<i64>> {
        let mut args = std::env::args();
        args.find(|a| a == AGAIN)?;
        Some(args.next().unwrap_or_default().split(',').filter_map(|t| t.parse().ok()).collect())
    }

    /// À appeler par le vrai RT One, une fois son verrou pris.
    pub fn guard() {
        if cfg!(debug_assertions) {
            return;
        }
        let run = || {
            let mut c = Command::new(std::env::current_exe()?);
            c.args(std::env::args_os().skip(1)).env(WATCHER, std::process::id().to_string());
            c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            // À part : lancé avec la session, RT One entraînerait son veilleur dans sa chute. Et aucun disque n'est retenu.
            c.process_group(0).current_dir("/").spawn()
        };
        if let Err(e) = run() {
            crate::logger::log("ERROR", &format!("Surveillance impossible : {e}"));
        }
    }

    /// Le travail du veilleur. Faux si ce programme est RT One lui-même.
    pub(super) fn stand() -> bool {
        let Some(pid) = std::env::var(WATCHER).ok().and_then(|p| p.parse::<i32>().ok()) else { return false };
        let Some(status) = end_of(pid).filter(super::crashed) else { return true };
        let now = chrono::Utc::now().timestamp();
        let mut falls = falls().unwrap_or_default();
        falls.retain(|t| now - t < 600);
        falls.push(now);
        let again = falls.len() <= TRIES;
        super::note(&status.to_string(), again);
        if again {
            std::thread::sleep(Duration::from_secs(1));
            reopen(&falls);
        }
        true
    }

    /// Attend la fin de ce programme. `None` : déjà parti, ou sa fin ne peut pas être connue.
    fn end_of(pid: i32) -> Option<ExitStatus> {
        // SAFETY: appels système simples ; les structures vivent le temps de l'appel.
        unsafe {
            let q = libc::kqueue();
            let mut ev: libc::kevent = std::mem::zeroed();
            (ev.ident, ev.filter, ev.flags) = (pid as usize, libc::EVFILT_PROC, libc::EV_ADD | libc::EV_ONESHOT);
            ev.fflags = libc::NOTE_EXIT | libc::NOTE_EXITSTATUS;
            if q < 0 || libc::kevent(q, &ev, 1, std::ptr::null_mut(), 0, std::ptr::null()) != 0 {
                return None;
            }
            // Fini avant d'être surveillé : ce numéro peut déjà être celui d'un autre programme.
            if libc::getppid() != pid {
                return None;
            }
            loop {
                match libc::kevent(q, std::ptr::null(), 0, &mut ev, 1, std::ptr::null()) {
                    1 => return Some(ExitStatus::from_raw(ev.data as i32)),
                    _ if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted => {}
                    _ => return None,
                }
            }
        }
    }

    fn reopen(falls: &[i64]) {
        let list = falls.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
        let Ok(exe) = std::env::current_exe() else { return };
        // Par « open », le Dock et les autorisations (micro) le reconnaissent comme d'habitude.
        let app = exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app"));
        let mut c = match app {
            Some(app) => open(app),
            None => Command::new(&exe),
        };
        let done = c.args([AGAIN, &list]).env_remove(WATCHER).process_group(0).spawn().and_then(|mut p| match app {
            Some(_) => p.wait().map(|s| s.success()),
            None => Ok(true),
        });
        if !matches!(done, Ok(true)) {
            crate::logger::log("ERROR", &format!("RT One n'a pas pu être relancé : {done:?}"));
        }
    }

    fn open(app: &Path) -> Command {
        let mut c = Command::new("/usr/bin/open");
        c.arg("-n").arg(app).arg("--args");
        c
    }
}

/// Toute erreur interne, même dans une tâche de fond, laisse une trace dans le journal.
pub fn trace_panics() {
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        let trace = std::backtrace::Backtrace::force_capture().to_string();
        let trace: String = trace.lines().take(60).collect::<Vec<_>>().join(" | ");
        let who = std::thread::current().name().unwrap_or("tâche de fond").to_string();
        crate::logger::log("ERROR", &format!("PLANTAGE ({who}) : {p} — {trace}").replace('\n', " "));
        before(p);
    }));
}

#[cfg(test)]
mod tests {
    use super::crash_code;

    /// Forcer à quitter (9), Ctrl+C (2) et la fin de session (15) ne sont pas des plantages.
    #[cfg(target_os = "macos")]
    #[test]
    fn signaux_du_mac() {
        use std::os::unix::process::ExitStatusExt;
        let crashed = |n| super::crashed(&std::process::ExitStatus::from_raw(n));
        assert!([4, 5, 6, 8, 10, 11].into_iter().all(crashed));
        assert!(![0, 2, 9, 15].into_iter().any(crashed));
    }

    #[test]
    fn seuls_les_plantages_relancent() {
        assert!(crash_code(Some(101)));
        assert!(crash_code(Some(0xC000_0005u32 as i32)) && crash_code(Some(0xC000_0409u32 as i32)));
        // Fermeture normale, gestionnaire des tâches, Ctrl+C, fin de session.
        for c in [0, 1, 0xC000_013Au32 as i32, 0x4001_0004] {
            assert!(!crash_code(Some(c)), "{c:x}");
        }
        assert!(!crash_code(None));
    }
}
