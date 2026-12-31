//! Partie de l'hôte VST3 commune à Windows et macOS (voir `vst.rs`).

use super::{Plugin, VstMsg};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::ffi::{c_char, c_void, CStr};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use sys::Window;
use v3::{V3View, V3};

#[cfg(target_os = "windows")]
#[path = "vst_win.rs"]
mod sys;
#[cfg(target_os = "macos")]
#[path = "vst_mac.rs"]
mod sys;
#[path = "vst3_host.rs"]
mod v3;

pub use sys::pick;

/// Taille maximale d'un bloc envoyé à un plugin.
const BLOCK: usize = 1024;

const NOT_STEREO: &str = k!("Ce plugin n'est pas un effet stéréo (2 entrées, 2 sorties)");

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn text(b: &[c_char]) -> String {
    let v: Vec<u8> = b.iter().take_while(|c| **c != 0).map(|c| *c as u8).collect();
    String::from_utf8_lossy(&v).trim().to_string()
}

// ---------------------------------------------------------------- Plugins autorisés

/// Un plugin dont l'identité a été vérifiée. Seul `authorize` en crée, et `create` n'accepte rien d'autre.
struct Allowed {
    path: String,
    /// Le `.vst3` : un fichier ou un dossier sous Windows, toujours un dossier sous macOS.
    #[cfg_attr(target_os = "windows", allow(dead_code))]
    bundle: PathBuf,
    /// Le programme qu'il contient.
    file: PathBuf,
}

fn authorize(plugin: Plugin, path: &str) -> Result<Allowed, String> {
    let bundle = PathBuf::from(path.trim());
    if !bundle.extension().is_some_and(|e| e.eq_ignore_ascii_case("vst3")) {
        return Err(t!("Format non reconnu : seuls les plugins VST3 (.vst3) sont acceptés").into());
    }
    let file = sys::module_file(&bundle).filter(|f| f.is_file()).ok_or_else(|| tf!("Fichier VST introuvable : {}", bundle.display()))?;
    let known = match plugin {
        Plugin::MasterMe => is_master_me(&bundle, &file),
        Plugin::StereoTool => sys::is_stereo_tool(&bundle, &file),
    };
    if !known {
        return Err(match plugin {
            Plugin::MasterMe => t!("Plugin refusé : seul master_me (fichier master_me.vst3) est accepté ici"),
            Plugin::StereoTool => t!("Plugin refusé : seul Stereo Tool, de Thimeo, est accepté ici"),
        }
        .into());
    }
    sys::check_module(&file)?;
    Ok(Allowed { path: path.to_string(), bundle, file })
}

/// master_me n'est signé sur aucun système : on vérifie le nom du fichier, et le nom que le plugin
/// porte dans son programme, pour qu'un autre plugin renommé soit refusé.
fn is_master_me(bundle: &Path, file: &Path) -> bool {
    const MARK: &[u8] = b"DISTRHO-master_me";
    let stem = bundle.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    if stem != "master_me" && stem != "masterme" {
        return false;
    }
    // 7 Mo en version 1.3.1 : inutile de lire en entier un fichier énorme.
    std::fs::metadata(file).is_ok_and(|m| m.len() < 100_000_000) && std::fs::read(file).is_ok_and(|b| b.windows(MARK.len()).any(|w| w == MARK))
}

// ---------------------------------------------------------------- Instances

/// Tampons stéréo (et canaux annexes, laissés muets) d'une instance.
struct Buffers {
    ins: Vec<Vec<f32>>,
    outs: Vec<Vec<f32>>,
}

impl Buffers {
    fn new(ins: usize, outs: usize) -> Self {
        Buffers { ins: vec![vec![0.0; BLOCK]; ins], outs: vec![vec![0.0; BLOCK]; outs] }
    }
}

/// Vide une fois le programme en cours de fermeture : le son passe alors sans traitement.
struct Inst(Option<V3>);
// L'instance n'est utilisée que sous son verrou ; elle est créée et détruite par la tâche de l'hôte.
unsafe impl Send for Inst {}

type Shared = Arc<Mutex<Inst>>;

/// Une instance prête à traiter du son.
pub struct Processor {
    pub name: String,
    /// Sa fenêtre est ouverte.
    watched: Arc<AtomicBool>,
    id: u64,
    inst: Option<Shared>,
}

impl Processor {
    pub fn watched(&self) -> bool {
        self.watched.load(Ordering::Relaxed)
    }

    /// Traite en place des échantillons entrelacés ; seuls les deux premiers canaux sont traités.
    pub fn process_i16(&self, samples: &mut [i16], channels: u16) {
        let Some(inst) = &self.inst else { return };
        let ch = channels.max(1) as usize;
        for part in samples.chunks_mut(BLOCK * ch) {
            let n = part.len() / ch;
            if n == 0 {
                continue;
            }
            let mut g = lock(inst);
            let Some(plug) = g.0.as_mut() else { return };
            let b = plug.buffers();
            for (i, f) in part.chunks_exact(ch).enumerate() {
                b.ins[0][i] = f[0] as f32 / 32768.0;
                b.ins[1][i] = f[if ch > 1 { 1 } else { 0 }] as f32 / 32768.0;
            }
            for o in b.outs.iter_mut() {
                o[..n].fill(0.0);
            }
            plug.process(n);
            let b = plug.buffers();
            let conv = |s: f32| (s.clamp(-1.0, 1.0) * 32767.0) as i16;
            for (i, f) in part.chunks_exact_mut(ch).enumerate() {
                if ch > 1 {
                    f[0] = conv(b.outs[0][i]);
                    f[1] = conv(b.outs[1][i]);
                } else {
                    f[0] = conv((b.outs[0][i] + b.outs[1][i]) * 0.5);
                }
            }
        }
    }
}

impl Drop for Processor {
    fn drop(&mut self) {
        // L'hôte garde sa propre référence : la destruction se fait toujours chez lui.
        self.inst = None;
        send(Cmd::Release(self.id));
    }
}

// ---------------------------------------------------------------- Commandes

enum Cmd {
    Load { plugin: Allowed, rate: u32, air: bool, editor: Option<VstMsg>, reply: Sender<Result<Processor, String>> },
    Release(u64),
    Quit(Sender<()>),
}

/// Le programme se ferme : plus aucun plugin n'est chargé.
static CLOSING: AtomicBool = AtomicBool::new(false);
static QUEUE: Mutex<VecDeque<Cmd>> = Mutex::new(VecDeque::new());

fn send(c: Cmd) {
    lock(&QUEUE).push_back(c);
    sys::wake();
}

/// Demande l'instance du bus webcast ; la réponse arrive quand le plugin est prêt.
pub fn load(plugin: Plugin, path: &str, rate: u32) -> Receiver<Result<Processor, String>> {
    request(plugin, path, rate, true, None)
}

/// La vérification du fichier prend du temps : elle ne se fait ni chez l'appelant ni chez l'hôte.
fn request(plugin: Plugin, path: &str, rate: u32, air: bool, editor: Option<VstMsg>) -> Receiver<Result<Processor, String>> {
    let (reply, rx) = channel();
    let path = path.to_string();
    std::thread::spawn(move || match authorize(plugin, &path) {
        Ok(plugin) => send(Cmd::Load { plugin, rate, air, editor, reply }),
        Err(e) => {
            crate::logger::log("VST", &format!("{e} ({path})"));
            let _ = reply.send(Err(e));
        }
    });
    rx
}

/// Vérifie qu'un fichier est bien ce plugin, et qu'il est utilisable.
pub fn check(plugin: Plugin, path: &str) -> VstMsg {
    let msg = VstMsg::default();
    let (rx, m) = (request(plugin, path, 48_000, false, None), msg.clone());
    std::thread::spawn(move || {
        *lock(&m) = Some(match rx.recv() {
            Ok(Ok(p)) => (true, tf!("{} est prêt", p.name)),
            Ok(Err(e)) => (false, e),
            Err(_) => (false, t!("Hôte VST indisponible").into()),
        });
    });
    msg
}

/// Ouvre la fenêtre du plugin (ou la ramène devant). S'il est actif, c'est l'instance diffusée qui
/// est réglée ; sinon une instance à part, à qui `feed` fait entendre le son du bus.
pub fn open_editor(plugin: Plugin, path: &str, feed: Option<crate::bus::Feed>) -> VstMsg {
    let msg = VstMsg::default();
    let (path, m) = (path.to_string(), msg.clone());
    std::thread::spawn(move || {
        let (rate, ch) = feed.as_ref().map_or((48_000, 2), |f| (f.rate, f.ch));
        let plug = match request(plugin, &path, rate, false, Some(m.clone())).recv() {
            Ok(Ok(p)) => p,
            Ok(Err(e)) => {
                *lock(&m) = Some((false, e));
                return;
            }
            // L'hôte a trouvé une fenêtre ou une instance existante.
            Err(_) => return,
        };
        // Le résultat n'est envoyé nulle part. Sans son, du silence garde le plugin en marche.
        let pause = Duration::from_millis(20);
        while plug.watched() {
            let mut v = feed.as_ref().and_then(|f| f.rx.recv_timeout(pause).ok()).unwrap_or_else(|| {
                if feed.is_none() {
                    std::thread::sleep(pause);
                }
                vec![0; rate as usize / 50 * ch as usize]
            });
            plug.process_i16(&mut v, ch);
        }
    });
    msg
}

/// Fin du programme, depuis la tâche principale : ferme les fenêtres, enregistre leurs derniers
/// réglages et termine tous les plugins. Stereo Tool, laissé en marche, bloque la fermeture du programme.
pub fn shutdown() {
    CLOSING.store(true, Ordering::Relaxed);
    if sys::started() {
        let (tx, rx) = channel();
        send(Cmd::Quit(tx));
        sys::finish(rx);
    }
}

// ---------------------------------------------------------------- Tâche de l'hôte

struct Entry {
    id: u64,
    path: String,
    name: String,
    inst: Shared,
    /// Instance du bus webcast, et non celle d'une vérification ou d'une fenêtre.
    air: bool,
    watched: Arc<AtomicBool>,
}

struct Editor {
    id: u64,
    path: String,
    window: Rc<Window>,
    view: V3View,
    inst: Shared,
    watched: Arc<AtomicBool>,
    close_asked: Cell<bool>,
    /// Derniers réglages enregistrés, et réglages lus au passage précédent.
    saved: RefCell<Vec<u8>>,
    seen: RefCell<Vec<u8>>,
    next_poll: Cell<Instant>,
}

#[derive(Default)]
struct Host {
    live: Vec<Entry>,
    last_id: u64,
}

thread_local! {
    /// Jamais détruit : à la fermeture du programme, les plugins ne sont plus en état d'être terminés.
    static HOST: std::mem::ManuallyDrop<RefCell<Host>> = std::mem::ManuallyDrop::default();
    static EDITORS: RefCell<Vec<Rc<Editor>>> = const { RefCell::new(vec![]) };
}

fn editors() -> Vec<Rc<Editor>> {
    EDITORS.with(|e| e.borrow().clone())
}

fn opened(name: &str) -> String {
    tf!("{name} : fenêtre ouverte, les réglages sont enregistrés automatiquement")
}

/// Fermeture demandée : elle est faite par `tick`, hors du traitement des messages du plugin.
fn on_close(window: usize) {
    if let Some(e) = editors().iter().find(|e| e.window.key() == window) {
        e.close_asked.set(true);
    }
}

fn on_size(window: usize, w: i32, h: i32) {
    if let Some(e) = editors().iter().find(|e| e.window.key() == window) {
        e.view.resized(w, h);
    }
}

/// Un passage de l'hôte, toujours dans sa tâche. Rend vrai si des fenêtres sont ouvertes : il faut
/// alors repasser toutes les 15 ms environ.
fn tick() -> bool {
    HOST.with(|h| {
        // Un plugin qui fait tourner sa propre boucle de messages ne doit pas nous rappeler ici.
        if let Ok(mut h) = h.try_borrow_mut() {
            h.run();
        }
    });
    EDITORS.with(|e| !e.borrow().is_empty())
}

impl Host {
    fn run(&mut self) {
        for e in editors() {
            if e.close_asked.get() {
                close_editor(&e, &self.live);
            } else {
                e.view.idle();
                #[cfg(test)]
                if tests::TEST_EDIT.swap(false, Ordering::Relaxed) {
                    e.view.test_edit();
                }
                sync_state(&e, &self.live, false);
            }
        }
        loop {
            // Le verrou n'est pas gardé pendant le travail : détruire une instance peut envoyer une commande.
            let Some(c) = lock(&QUEUE).pop_front() else { break };
            match c {
                Cmd::Load { .. } if CLOSING.load(Ordering::Relaxed) => {}
                Cmd::Load { plugin, rate, air, editor, reply } => {
                    if let Some(msg) = &editor {
                        if let Some(e) = editors().iter().find(|e| e.path == plugin.path && !e.close_asked.get()) {
                            e.window.front();
                            *lock(msg) = Some((true, t!("La fenêtre est déjà ouverte").into()));
                            continue;
                        }
                        if let Some(e) = self.live.iter().find(|e| e.air && e.path == plugin.path) {
                            *lock(msg) = Some(open_window(e).map_or_else(|e| (false, e), |_| (true, opened(&e.name))));
                            continue;
                        }
                    }
                    let _ = reply.send(self.start(&plugin, rate, air, editor));
                }
                Cmd::Release(id) => {
                    for e in editors().iter().filter(|e| e.id == id) {
                        close_editor(e, &self.live);
                    }
                    self.live.retain(|e| e.id != id);
                }
                Cmd::Quit(done) => {
                    for e in editors() {
                        close_editor(&e, &self.live);
                    }
                    for e in self.live.drain(..) {
                        // La tâche audio garde peut-être sa référence : c'est le plugin qu'on retire.
                        let plug = lock(&e.inst).0.take();
                        drop(plug);
                    }
                    let _ = done.send(());
                }
            }
        }
    }

    fn start(&mut self, plugin: &Allowed, rate: u32, air: bool, editor: Option<VstMsg>) -> Result<Processor, String> {
        let plug = V3::new(sys::factory(plugin)?, rate as f64)?;
        if let Some(s) = read_state(&plugin.path) {
            plug.set_state(&s);
        }
        self.last_id += 1;
        let e = Entry {
            id: self.last_id,
            path: plugin.path.clone(),
            name: format!("{} (VST3)", plug.name()),
            inst: Arc::new(Mutex::new(Inst(Some(plug)))),
            air,
            watched: Arc::default(),
        };
        if let Some(msg) = &editor {
            open_window(&e)?;
            *lock(msg) = Some((true, opened(&e.name)));
        }
        crate::logger::log("VST", &format!("Chargé : {} à {rate} Hz ({})", e.name, e.path));
        let p = Processor { name: e.name.clone(), watched: e.watched.clone(), id: e.id, inst: Some(e.inst.clone()) };
        self.live.push(e);
        Ok(p)
    }
}

/// Enregistre les réglages modifiés dans la fenêtre et les recopie dans l'instance diffusée,
/// si ce n'est pas elle qui est réglée.
/// On attend deux lectures identiques : pas de rechargement tant qu'un bouton est en mouvement.
fn sync_state(e: &Editor, live: &[Entry], now: bool) {
    let t = Instant::now();
    if !now && t < e.next_poll.get() {
        return;
    }
    let state = lock(&e.inst).0.as_ref().and_then(V3::state);
    // Un plugin lent à décrire ses réglages est interrogé moins souvent.
    e.next_poll.set(Instant::now() + Duration::from_millis(300).max(t.elapsed() * 20));
    let Some(state) = state else { return };
    let settled = now || *e.seen.borrow() == state;
    if settled && *e.saved.borrow() != state {
        if let Err(err) = write_state(&e.path, &state) {
            crate::logger::log("ERROR", &format!("Réglages VST non enregistrés : {err}"));
        }
        for o in live.iter().filter(|o| o.id != e.id && o.path == e.path) {
            if let Some(p) = &lock(&o.inst).0 {
                p.set_state(&state);
            }
        }
        *e.saved.borrow_mut() = state.clone();
    }
    *e.seen.borrow_mut() = state;
}

fn close_editor(e: &Rc<Editor>, live: &[Entry]) {
    sync_state(e, live, true);
    EDITORS.with(|l| l.borrow_mut().retain(|x| x.id != e.id));
    e.view.close();
    e.window.destroy();
    e.watched.store(false, Ordering::Relaxed);
}

// ---------------------------------------------------------------- Réglages enregistrés

fn state_file(path: &str) -> PathBuf {
    // FNV-1a : deux plugins de même nom dans deux dossiers gardent chacun leurs réglages.
    let h = path.to_lowercase().bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3));
    let stem = Path::new(path).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    crate::model::data_dir().join("VST").join(format!("{stem}_{h:016x}.vststate"))
}

/// Ses réglages. Un plugin rangé ailleurs, après un changement de PC par exemple, reprend ceux du même plugin.
fn read_state(path: &str) -> Option<Vec<u8>> {
    let f = state_file(path);
    std::fs::read(&f).ok().or_else(|| std::fs::read(moved(&f)?).ok())
}

/// Derniers réglages enregistrés pour un plugin du même nom, dans un autre dossier.
fn moved(f: &Path) -> Option<PathBuf> {
    let plugin = |p: &Path| Some(p.file_name()?.to_str()?.strip_suffix(".vststate")?.rsplit_once('_')?.0.to_lowercase());
    let name = plugin(f)?;
    let all = std::fs::read_dir(f.parent()?).ok()?.flatten().map(|e| e.path());
    all.filter(|p| plugin(p).as_ref() == Some(&name)).max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())
}

fn write_state(path: &str, s: &[u8]) -> std::io::Result<()> {
    let f = state_file(path);
    if let Some(d) = f.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = f.with_extension("tmp");
    std::fs::write(&tmp, s)?;
    std::fs::rename(tmp, f)
}

// ---------------------------------------------------------------- Fenêtre

fn open_window(entry: &Entry) -> Result<(), String> {
    let Entry { id, path, name, inst, watched, .. } = entry;
    let (view, state) = {
        let g = lock(inst);
        let plug = g.0.as_ref().ok_or(t!("Hôte VST indisponible"))?;
        (plug.view().ok_or(t!("Ce plugin n'a pas de fenêtre de réglage"))?, plug.state().unwrap_or_default())
    };
    let window = Rc::new(Window::new(&tf!("{name} — RT One"), view.resizable()).ok_or(t!("Impossible de créer la fenêtre du plugin"))?);
    let Some((w, h)) = view.open(&window) else {
        window.destroy();
        return Err(t!("Le plugin n'a pas pu afficher sa fenêtre").into());
    };
    window.set_size(w, h);
    let e = Editor {
        id: *id,
        path: path.clone(),
        window: window.clone(),
        view,
        inst: inst.clone(),
        watched: watched.clone(),
        close_asked: Cell::new(false),
        saved: RefCell::new(state.clone()),
        seen: RefCell::new(state),
        next_poll: Cell::new(Instant::now()),
    };
    EDITORS.with(|l| l.borrow_mut().push(Rc::new(e)));
    watched.store(true, Ordering::Relaxed);
    window.show();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Demande à l'hôte de modifier un paramètre, comme le ferait l'utilisateur dans la fenêtre.
    pub static TEST_EDIT: AtomicBool = AtomicBool::new(false);

    fn refus(p: Plugin, path: &str) -> String {
        authorize(p, path).err().expect("plugin accepté à tort")
    }

    #[test]
    fn plugin_range_ailleurs() {
        let d = std::env::temp_dir().join(format!("rtone-vst-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        for n in ["Stereo_Tool_1111.vststate", "stereo_tool_beta_2222.vststate", "master_me_3333.vststate"] {
            std::fs::write(d.join(n), "x").unwrap();
        }
        assert_eq!(moved(&d.join("stereo_tool_4444.vststate")), Some(d.join("Stereo_Tool_1111.vststate")));
        assert_eq!(moved(&d.join("autre_4444.vststate")), None);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn refuse_ce_qui_n_est_pas_un_des_deux_plugins() {
        for p in [Plugin::MasterMe, Plugin::StereoTool] {
            assert!(refus(p, "/absent/master_me.vst3").contains("introuvable"));
            assert!(refus(p, "/absent/master_me.dll").contains("VST3"));
        }
        let dir = std::env::temp_dir().join(format!("rtone_vst_{}", std::process::id()));
        // Le programme est au même endroit que dans un vrai plugin.
        let make = |name: &str, content: &[u8]| {
            let b = dir.join(name);
            let f = if cfg!(target_os = "macos") { b.join("Contents/MacOS/x") } else { b.join("Contents/x86_64-win").join(name) };
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(&f, content).unwrap();
            if cfg!(target_os = "macos") {
                std::fs::write(b.join("Contents/Info.plist"), "<plist version=\"1.0\"><dict><key>CFBundleExecutable</key><string>x</string></dict></plist>").unwrap();
            }
            b.to_string_lossy().to_string()
        };
        // Un autre plugin renommé, puis le bon contenu sous un autre nom.
        assert!(refus(Plugin::MasterMe, &make("master_me.vst3", b"autre plugin")).contains("master_me"));
        assert!(refus(Plugin::MasterMe, &make("autre.vst3", b"..DISTRHO-master_me..")).contains("master_me"));
        assert!(refus(Plugin::StereoTool, &make("vst_stereo_tool_64.vst3", b"Thimeo Stereo Tool")).contains("Thimeo"));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Essai avec les vrais plugins : `RTONE_VST="master_me.vst3;vst_stereo_tool_64.vst3" cargo test vrais_plugins -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn vrais_plugins() {
        for path in std::env::var("RTONE_VST").unwrap_or_default().split(';').filter(|p| !p.is_empty()) {
            let (plugin, other) = match authorize(Plugin::MasterMe, path) {
                Ok(_) => (Plugin::MasterMe, Plugin::StereoTool),
                Err(_) => (Plugin::StereoTool, Plugin::MasterMe),
            };
            println!("{path} : {plugin:?}, refusé ailleurs : {}", authorize(other, path).is_err());
            let t = Instant::now();
            let p = match load(plugin, path, 48_000).recv_timeout(Duration::from_secs(30)) {
                Ok(Ok(p)) => p,
                e => {
                    println!("{path} : REFUS {:?}", e.map(|r| r.err()));
                    continue;
                }
            };
            let mut peak = 0;
            let mut total = 0f64;
            for k in 0..200 {
                let mut v: Vec<i16> = (0..480).flat_map(|i| {
                    let s = (((k * 480 + i) as f64 * 440.0 * std::f64::consts::TAU / 48_000.0).sin() * 8000.0) as i16;
                    [s, s]
                }).collect();
                p.process_i16(&mut v, 2);
                if k > 100 {
                    peak = peak.max(v.iter().map(|s| s.unsigned_abs()).max().unwrap());
                    total += v.iter().map(|s| (*s as f64).powi(2)).sum::<f64>();
                }
            }
            println!("{path} : {} en {:?}, crête {peak}, rms {:.0}", p.name, t.elapsed(), (total / 99.0 / 960.0).sqrt());
            assert!(peak > 0 || std::env::var("RTONE_MUET").is_ok(), "aucun son en sortie");
            let state = |p: &Processor| lock(p.inst.as_ref().unwrap()).0.as_ref().unwrap().state();
            let params = |p: &Processor| lock(p.inst.as_ref().unwrap()).0.as_ref().unwrap().params();
            let (a, b) = (state(&p), state(&p));
            println!("  réglages : {:?} octets, stables : {}", a.as_ref().map(|s| s.len()), a == b);
            if let Some(a) = &a {
                lock(p.inst.as_ref().unwrap()).0.as_ref().unwrap().set_state(a);
                println!("  relus à l'identique : {}", state(&p).as_ref() == Some(a));
            }
            let msg = open_editor(plugin, path, None);
            std::thread::sleep(Duration::from_secs(4));
            println!("  fenêtre : {:?}", lock(&msg));
            // Un réglage changé dans la fenêtre doit être enregistré et gagner l'instance en service.
            let before = state(&p);
            TEST_EDIT.store(true, Ordering::Relaxed);
            // Comme une sortie en marche : bien des plugins n'appliquent leurs réglages qu'en traitant du son.
            for _ in 0..200 {
                p.process_i16(&mut [0; 960], 2);
                std::thread::sleep(Duration::from_millis(10));
            }
            println!("  réglage modifié : fichier {}, instance en service {}", state_file(path).exists(), state(&p) != before);
            let edited = params(&p);
            let t = Instant::now();
            shutdown();
            println!("  fermeture en {:?}", t.elapsed());
            assert!(lock(p.inst.as_ref().unwrap()).0.is_none(), "plugin encore en marche");
            p.process_i16(&mut [0; 960], 2);
            drop(p);
            CLOSING.store(false, Ordering::Relaxed);
            // Rechargé, le plugin retrouve les réglages faits dans la fenêtre.
            let p = load(plugin, path, 48_000).recv_timeout(Duration::from_secs(30)).unwrap().unwrap();
            for _ in 0..20 {
                p.process_i16(&mut [0; 960], 2);
            }
            // Stereo Tool remet de lui-même quelques options internes à leur valeur moderne en relisant ses réglages.
            let lost = params(&p).iter().zip(&edited).filter(|(a, b)| (a.1 - b.1).abs() > 1e-6).count();
            println!("  paramètres différents après rechargement : {lost} sur {}", edited.len());
            // Comme à la vraie fermeture : une tâche audio se sert encore du plugin, et ne le rend jamais.
            std::thread::spawn(move || loop {
                p.process_i16(&mut [0; 960], 2);
                std::thread::sleep(Duration::from_millis(5));
            });
            shutdown();
            CLOSING.store(false, Ordering::Relaxed);
        }
    }
}
