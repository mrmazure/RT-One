//! Choix d'un fichier ou d'un dossier dans l'explorateur, sans arrêter le programme.
//!
//! La fenêtre du système s'ouvre à côté : l'antenne, les fondus et STOP continuent pendant ce temps. La réponse arrive
//! quelques images plus tard, là où le bouton est dessiné. Une seule fenêtre à la fois : un second clic ramène la première.
//!
//! Ce fichier est le même dans RT One et dans RT Link.

use std::future::Future;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

pub const AUDIO: [&str; 6] = ["mp3", "wav", "flac", "ogg", "m4a", "aac"];
/// Une réponse que plus personne n'attend (sa fenêtre a été fermée) ne doit pas resservir plus tard.
const KEEP: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    File,
    Files,
    Folder,
    Save,
}

/// Fenêtre ouverte : à qui elle répond, et sa réponse. Vide : annulée.
struct Open {
    key: u64,
    done: Option<(Instant, Vec<PathBuf>)>,
}

static OPEN: Mutex<Option<Open>> = Mutex::new(None);
static SAID: Mutex<Vec<String>> = Mutex::new(vec![]);
static CTX: OnceLock<egui::Context> = OnceLock::new();

fn open() -> MutexGuard<'static, Option<Open>> {
    OPEN.lock().unwrap_or_else(|e| e.into_inner())
}

/// À appeler au démarrage : une réponse redessine l'écran tout de suite.
pub fn wake(ctx: &egui::Context) {
    let _ = CTX.set(ctx.clone());
}

fn redraw() {
    if let Some(c) = CTX.get() {
        c.request_repaint();
    }
}

/// Ce que la fenêtre doit proposer. `key` désigne le bouton et ce qu'il modifie : la réponse ne va qu'à lui.
pub struct Ask {
    key: u64,
    filters: Vec<(String, Vec<String>)>,
    name: String,
    dir: Option<PathBuf>,
}

pub fn new(key: impl Hash) -> Ask {
    let mut h = std::hash::DefaultHasher::new();
    key.hash(&mut h);
    Ask { key: h.finish(), filters: vec![], name: String::new(), dir: None }
}

/// Un ou plusieurs sons.
pub fn audio(key: impl Hash) -> Ask {
    new(key).add_filter(t!("Audio"), &AUDIO)
}

impl Ask {
    pub fn add_filter(mut self, name: &str, ext: &[&str]) -> Self {
        self.filters.push((name.into(), ext.iter().map(|e| e.to_string()).collect()));
        self
    }

    pub fn set_file_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    pub fn set_directory(mut self, dir: impl AsRef<Path>) -> Self {
        self.dir = Some(dir.as_ref().to_path_buf());
        self
    }

    /// `go` : le bouton vient d'être cliqué. Rend la réponse quand elle arrive.
    pub fn file(self, go: bool) -> Option<PathBuf> {
        self.run(Kind::File, go)?.pop()
    }

    pub fn files(self, go: bool) -> Option<Vec<PathBuf>> {
        self.run(Kind::Files, go).filter(|v| !v.is_empty())
    }

    pub fn folder(self, go: bool) -> Option<PathBuf> {
        self.run(Kind::Folder, go)?.pop()
    }

    pub fn save(self, go: bool) -> Option<PathBuf> {
        self.run(Kind::Save, go)?.pop()
    }

    fn run(self, kind: Kind, go: bool) -> Option<Vec<PathBuf>> {
        let key = self.key;
        if go {
            self.start(kind);
        }
        taken(key)
    }

    /// Enregistre un fichier déjà prêt : `write` reçoit l'emplacement choisi et rend ce qu'il faut dire (voir `said`).
    pub fn write(self, write: impl FnOnce(&Path) -> String + Send + 'static) {
        self.begin(Kind::Save, move |v| {
            if let Some(p) = v.first() {
                let t = write(p);
                SAID.lock().unwrap_or_else(|e| e.into_inner()).push(t);
            }
        });
    }

    /// Ouvre la fenêtre. Faux si une autre est déjà ouverte : elle repasse devant.
    pub fn start(self, kind: Kind) -> bool {
        self.begin(kind, |_| ())
    }

    fn begin(self, kind: Kind, then: impl FnOnce(&[PathBuf]) + Send + 'static) -> bool {
        let mut o = open();
        if o.as_ref().is_some_and(|x| x.done.is_none()) {
            drop(o);
            raise();
            SAID.lock().unwrap_or_else(|e| e.into_inner()).push(t!("Une fenêtre de choix de fichier est déjà ouverte : terminez ou annulez d'abord celle-ci").into());
            return false;
        }
        *o = Some(Open { key: self.key, done: None });
        drop(o);
        let mut d = rfd::AsyncFileDialog::new();
        for (name, ext) in &self.filters {
            d = d.add_filter(name, ext);
        }
        if !self.name.is_empty() {
            d = d.set_file_name(&self.name);
        }
        if let Some(dir) = &self.dir {
            d = d.set_directory(dir);
        }
        let path = |h: rfd::FileHandle| h.path().to_path_buf();
        // La demande part d'ici : macOS n'ouvre une fenêtre que depuis le fil de l'écran.
        let wait: Box<dyn FnOnce() -> Vec<PathBuf> + Send> = match kind {
            Kind::File => {
                let f = d.pick_file();
                Box::new(move || block_on(f).map(path).into_iter().collect())
            }
            Kind::Files => {
                let f = d.pick_files();
                Box::new(move || block_on(f).unwrap_or_default().into_iter().map(path).collect())
            }
            Kind::Folder => {
                let f = d.pick_folder();
                Box::new(move || block_on(f).map(path).into_iter().collect())
            }
            Kind::Save => {
                let f = d.save_file();
                Box::new(move || block_on(f).map(path).into_iter().collect())
            }
        };
        std::thread::spawn(move || {
            // Même si la fenêtre échoue, la place est rendue.
            let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(wait)).unwrap_or_default();
            then(&got);
            if let Some(o) = open().as_mut() {
                o.done = Some((Instant::now(), got));
            }
            redraw();
        });
        true
    }
}

/// La réponse pour cette clé, une seule fois.
fn taken(key: u64) -> Option<Vec<PathBuf>> {
    let mut o = open();
    let mine = o.as_ref().is_some_and(|x| x.key == key && x.done.is_some());
    let (at, v) = o.take_if(|_| mine)?.done?;
    (at.elapsed() < KEEP).then_some(v)
}

/// Pour une suite qui ne se dessine pas : la réponse à `new(key)`, vide si la fenêtre a été annulée.
pub fn answer(key: impl Hash) -> Option<Vec<PathBuf>> {
    taken(new(key).key)
}

/// Ce que les enregistrements viennent de donner, à montrer dans la barre d'état.
pub fn said() -> Option<String> {
    SAID.lock().unwrap_or_else(|e| e.into_inner()).pop()
}

struct Unpark(std::thread::Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

fn block_on<F: Future + Unpin>(mut f: F) -> F::Output {
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    loop {
        match std::pin::Pin::new(&mut f).poll(&mut cx) {
            Poll::Ready(v) => return v,
            Poll::Pending => std::thread::park_timeout(Duration::from_millis(500)),
        }
    }
}

/// Ramène devant la fenêtre déjà ouverte.
#[cfg(windows)]
fn raise() {
    use windows_sys::Win32::Foundation::BOOL;
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, GetClassNameW, GetWindowThreadProcessId, IsWindowVisible, SetForegroundWindow};
    unsafe extern "system" fn look(w: HWND, _: LPARAM) -> BOOL {
        let (mut pid, mut name) = (0u32, [0u16; 16]);
        unsafe {
            GetWindowThreadProcessId(w, &mut pid);
            let n = GetClassNameW(w, name.as_mut_ptr(), name.len() as i32).max(0) as usize;
            // Classe des fenêtres « Ouvrir » et « Enregistrer sous ».
            if pid == std::process::id() && IsWindowVisible(w) != 0 && String::from_utf16_lossy(&name[..n]) == "#32770" {
                SetForegroundWindow(w);
                return 0;
            }
        }
        1
    }
    unsafe { EnumWindows(Some(look), 0) };
}

#[cfg(not(windows))]
fn raise() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn une_reponse_ne_va_qu_a_son_bouton() {
        let put = |key: &str, age: Duration, v: Vec<PathBuf>| *open() = Some(Open { key: new(key).key, done: Some((Instant::now() - age, v)) });
        put("a", Duration::ZERO, vec!["x.mp3".into()]);
        assert_eq!(new("b").file(false), None);
        assert_eq!(new("a").file(false), Some("x.mp3".into()));
        assert_eq!(new("a").file(false), None);
        // Annulée : rien, et la place est libre.
        put("a", Duration::ZERO, vec![]);
        assert_eq!(new("a").files(false), None);
        assert!(open().is_none());
        // La fenêtre du bouton a été fermée puis rouverte bien plus tard.
        put("a", Duration::from_secs(5), vec!["x.mp3".into()]);
        assert_eq!(new("a").file(false), None);
    }

    #[test]
    fn attend_une_reponse_d_un_autre_fil() {
        struct Later(Instant);
        impl Future for Later {
            type Output = u8;
            fn poll(self: std::pin::Pin<&mut Self>, cx: &mut Context) -> Poll<u8> {
                if self.0.elapsed().as_millis() > 30 {
                    return Poll::Ready(7);
                }
                let w = cx.waker().clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(40));
                    w.wake();
                });
                Poll::Pending
            }
        }
        assert_eq!(block_on(Later(Instant::now())), 7);
    }
}
