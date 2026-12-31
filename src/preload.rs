//! Préparation des prochains objets de la playlist : fichier retrouvé, lu en mémoire et décodeur prêt,
//! hors de la boucle de diffusion, pour que l'enchaînement n'attende jamais un disque.

use crate::guard::Whole;
use crate::audio::{self, Samples};
use crate::model::find_file_recursive;
use std::path::Path;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

/// Où le son d'un fichier s'arrête vraiment, en secondes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sound {
    /// Dernier son audible : ensuite, le silence.
    pub end: f64,
    /// Dernier passage encore fort. Proche de `end`, le titre finit net ; loin, il s'éteint de lui-même.
    pub loud: f64,
}

/// Mesure faite en arrière-plan, absente tant qu'elle n'est pas terminée.
pub type Scan = Arc<OnceLock<Sound>>;

/// Fichier prêt à jouer.
pub struct Media {
    /// Chemin réel du fichier.
    pub path: String,
    pub src: Option<Samples>,
    pub scan: Scan,
}

/// Ce qu'il faut préparer : fichier, position de départ, en boucle ou non.
#[derive(Clone, PartialEq)]
pub struct Want {
    pub path: String,
    pub start: f64,
    /// En boucle : position où il reprend une fois au bout.
    pub back: Option<f64>,
}

enum State {
    Pending,
    Missing,
    Ready(Media),
}

struct Slot {
    want: Want,
    since: Instant,
    state: Arc<Mutex<State>>,
}

pub enum Taken {
    /// Pas préparé, ou pas encore prêt.
    No,
    Missing,
    Ready(Media),
}

struct Job {
    want: Want,
    dirs: Vec<String>,
    state: Weak<Mutex<State>>,
}

type ScanJob = (String, Option<Arc<[u8]>>, Weak<OnceLock<Sound>>);

/// Un fichier introuvable est cherché de nouveau après ce délai (disque rebranché, dossier copié…).
const RETRY: Duration = Duration::from_secs(60);
/// Au-delà, le fichier est lu sur le disque pendant sa diffusion.
const MEMORY_MAX: u64 = 200 << 20;

pub struct Preloader {
    slots: Vec<Slot>,
    jobs: Sender<Job>,
    scans: Sender<ScanJob>,
}

impl Preloader {
    pub fn new() -> Self {
        let (jobs, rx) = channel::<Job>();
        let (scans, scan_rx) = channel::<ScanJob>();
        let to_scan = scans.clone();
        std::thread::spawn(move || {
            for j in rx {
                // Objet retiré de la playlist entre-temps.
                if j.state.strong_count() == 0 {
                    continue;
                }
                // Un fichier qui fait échouer son décodeur ne prive pas les suivants de préparation.
                let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| load(&j, &to_scan))).unwrap_or(State::Missing);
                if let Some(s) = j.state.upgrade() {
                    *s.whole() = done;
                }
            }
        });
        std::thread::spawn(move || {
            crate::priority::low();
            for (path, bytes, out) in scan_rx {
                if out.strong_count() == 0 {
                    continue;
                }
                let found = std::panic::catch_unwind(|| {
                    let a = audio::analyze(open(&path, bytes)?);
                    sound(&a.peaks, a.duration)
                });
                if let (Ok(Some(s)), Some(o)) = (found, out.upgrade()) {
                    let _ = o.set(s);
                }
            }
        });
        Preloader { slots: vec![], jobs, scans }
    }

    /// Garde prêts les fichiers demandés, et oublie les autres. `dirs` : où chercher un fichier déplacé.
    /// `next` donne les objets dans l'ordre ; on s'arrête dès que `count` d'entre eux sont jouables.
    pub fn plan(&mut self, next: impl Iterator<Item = Want>, count: usize, dirs: impl Fn() -> Vec<String>) {
        self.slots.retain(|s| s.since.elapsed() < RETRY || !matches!(*s.state.whole(), State::Missing));
        let mut old = std::mem::take(&mut self.slots);
        let mut good = 0;
        for want in next {
            if good >= count {
                break;
            }
            if self.slots.iter().any(|s| s.want == want) {
                continue;
            }
            let slot = match old.iter().position(|s| s.want == want) {
                Some(i) => old.swap_remove(i),
                None => {
                    let state = Arc::new(Mutex::new(State::Pending));
                    let _ = self.jobs.send(Job { want: want.clone(), dirs: dirs(), state: Arc::downgrade(&state) });
                    Slot { want, since: Instant::now(), state }
                }
            };
            if !matches!(*slot.state.whole(), State::Missing) {
                good += 1;
            }
            self.slots.push(slot);
        }
    }

    pub fn take(&mut self, want: &Want) -> Taken {
        let Some(i) = self.slots.iter().position(|s| s.want == *want) else { return Taken::No };
        let slot = self.slots.swap_remove(i);
        let state = std::mem::replace(&mut *slot.state.whole(), State::Pending);
        match state {
            State::Pending => Taken::No,
            State::Missing => Taken::Missing,
            State::Ready(m) => Taken::Ready(m),
        }
    }

    /// Mesure un fichier lancé sans préparation.
    pub fn scan(&self, path: &str) -> Scan {
        let scan = Scan::default();
        let _ = self.scans.send((path.to_string(), None, Arc::downgrade(&scan)));
        scan
    }

    #[cfg(test)]
    pub fn settled(&self) -> bool {
        self.slots.iter().all(|s| match &*s.state.whole() {
            State::Pending => false,
            State::Missing => true,
            State::Ready(m) => m.scan.get().is_some(),
        })
    }
}

fn open(path: &str, bytes: Option<Arc<[u8]>>) -> Option<Samples> {
    match bytes {
        Some(b) => audio::decoder_in_memory(b, false),
        None => audio::decoder(path, false),
    }
}

/// Cherche un fichier : à son emplacement, sinon par son nom dans les dossiers musicaux.
fn locate(path: &str, dirs: &[String]) -> Option<String> {
    let p = Path::new(path);
    if p.is_file() {
        return Some(path.to_string());
    }
    if let crate::files::Lookup::Found(f) = crate::files::lookup(path) {
        if Path::new(&f).is_file() {
            return Some(f);
        }
    }
    if crate::files::name(path).is_empty() {
        return None;
    }
    dirs.iter().find_map(|d| find_file_recursive(Path::new(d), path, 6)).map(|f| f.to_string_lossy().into_owned())
}

fn load(j: &Job, scans: &Sender<ScanJob>) -> State {
    let Some(path) = locate(&j.want.path, &j.dirs) else { return State::Missing };
    let small = std::fs::metadata(&path).is_ok_and(|m| m.len() <= MEMORY_MAX);
    let bytes: Option<Arc<[u8]>> = if small && !crate::mp4::is_mp4(Path::new(&path)) { std::fs::read(&path).ok().map(Into::into) } else { None };
    let first = match j.want.back {
        Some(back) => {
            let (path, bytes) = (path.clone(), bytes.clone());
            audio::rounds(back, j.want.start, move || open(&path, bytes.clone()))
        }
        None => open(&path, bytes.clone()).map(|mut s| {
            audio::skip(&mut s, j.want.start);
            s
        }),
    };
    let src = first;
    let scan = Scan::default();
    let _ = scans.send((path.clone(), bytes, Arc::downgrade(&scan)));
    State::Ready(Media { path, src, scan })
}

/// Fin réelle du son, d'après les crêtes du fichier.
pub fn sound(peaks: &[f32], duration: f64) -> Option<Sound> {
    let mut lv: Vec<f32> = peaks.iter().copied().filter(|v| *v > 0.002).collect();
    lv.sort_by(f32::total_cmp);
    let level = *lv.get(lv.len() * 9 / 10)?;
    let last = |min: f32| peaks.iter().rposition(|v| *v >= min).map_or(duration, |i| ((i + 1) as f64 / audio::PEAKS_PER_SEC).min(duration));
    Some(Sound { end: last((level * 0.03).clamp(0.004, 0.03)), loud: last(level * 0.25) })
}
