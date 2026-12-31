//! Index des dossiers musicaux : nom de fichier vers chemin complet, construit en tâche de fond.
//!
//! Une base importée de MB Studio ne contient que des noms de fichiers, sans dossier. Sans index,
//! savoir si une chanson existe demande de parcourir le disque, ce qui figeait l'interface.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

/// Un nom absent fait relire les dossiers, mais pas plus souvent que cela.
const STALE: Duration = Duration::from_secs(120);
const DEPTH: usize = 6;

/// Fichiers par leur nom, avec leur taille : deux dossiers peuvent contenir un « 01.mp3 ».
#[derive(Default, Clone)]
pub struct Names(HashMap<String, Vec<(String, u64)>>);

/// Ce qu'on a trouvé pour un fichier absent de sa place.
#[derive(Debug, PartialEq)]
pub enum Match {
    One(String),
    /// Plusieurs sons différents portent ce nom, et rien ne dit lequel est le bon.
    Several,
    None,
}

impl Names {
    pub fn add(&mut self, full: String, size: u64) {
        self.0.entry(key(&full)).or_default().push((full, size));
    }

    fn len(&self) -> usize {
        self.0.values().map(Vec::len).sum()
    }

    /// Parmi `all`, ceux dont les dossiers ressemblent le plus à ceux de `path` : par la fin du chemin d'abord
    /// (autre disque, autre ordinateur), puis par le début (dossier renommé).
    fn closest<'a>(path: &str, all: Vec<&'a (String, u64)>) -> Vec<&'a (String, u64)> {
        let dirs = |p: &str| parts(p.trim_end_matches(name(p)));
        let want = dirs(path);
        let same = |a: &mut dyn Iterator<Item = (&String, &String)>| a.take_while(|(x, y)| x == y).count();
        let score = |p: &str| {
            let d = dirs(p);
            (same(&mut d.iter().rev().zip(want.iter().rev())), same(&mut d.iter().zip(&want)))
        };
        let marks: Vec<_> = all.iter().map(|a| score(&a.0)).collect();
        let Some(best) = marks.iter().max().copied() else { return vec![] };
        all.into_iter().zip(marks).filter(|(_, m)| *m == best).map(|(a, _)| a).collect()
    }

    fn decide(left: Vec<&(String, u64)>, size: impl Fn(&(String, u64)) -> u64) -> Match {
        match left[..] {
            [] => Match::None,
            [one] => Match::One(one.0.clone()),
            // Copies du même son : l'une vaut l'autre.
            [first, ..] if size(first) > 0 && left.iter().all(|l| size(l) == size(first)) => Match::One(first.0.clone()),
            _ => Match::Several,
        }
    }

    /// Sans toucher au disque.
    fn look(&self, path: &str) -> Match {
        let Some(all) = self.0.get(&key(path)) else { return Match::None };
        // Un nom seul (base venue de MB Studio) ne dit rien du dossier : toujours le premier.
        if !has_dir(path) {
            return Match::One(all[0].0.clone());
        }
        Self::decide(Self::closest(path, all.iter().collect()), |f| f.1)
    }

    /// Pour enregistrer le nouvel emplacement : la durée doit être celle de la fiche, quand elle est connue
    /// (0 sinon). Lit les fichiers, donc jamais dans le fil de l'antenne.
    pub fn find(&self, path: &str, secs: f64) -> Match {
        let Some(all) = self.0.get(&key(path)) else { return Match::None };
        let fits = |f: &&(String, u64)| secs <= 0.0 || crate::audio::quick_duration(&f.0).is_none_or(|d| (d - secs).abs() < 2.0);
        Self::decide(Self::closest(path, all.iter().filter(fits).collect()), |f| if f.1 > 0 { f.1 } else { std::fs::metadata(&f.0).map_or(0, |m| m.len()) })
    }
}

/// Racine d'un chemin qui peut ne plus répondre (réseau, clé, disque externe) ; rien pour un disque interne.
fn far(path: &str) -> Option<String> {
    #[cfg(windows)]
    {
        let p = path.trim().replace('/', "\\");
        if let Some(net) = p.strip_prefix("\\\\") {
            return Some(net.split('\\').take(2).collect::<Vec<_>>().join("\\").to_lowercase());
        }
        let b = p.as_bytes();
        if b.len() < 2 || b[1] != b':' || !b[0].is_ascii_alphabetic() {
            return None;
        }
        const FIXED: u32 = 3;
        let root = [b[0] as u16, b':' as u16, b'\\' as u16, 0];
        let kind = unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(root.as_ptr()) };
        (kind != FIXED).then(|| p[..2].to_lowercase())
    }
    #[cfg(not(windows))]
    {
        let mut it = path.trim().split('/').filter(|p| !p.is_empty());
        let top = it.next()?;
        matches!(top, "Volumes" | "mnt" | "media" | "net" | "run").then(|| format!("/{top}/{}", it.take(if top == "run" { 3 } else { 1 }).collect::<Vec<_>>().join("/")))
    }
}

/// Serveurs qui ne répondent pas.
static DEAD: Mutex<Vec<String>> = Mutex::new(vec![]);

/// Attente au plus d'un dossier réseau, puis temps entre deux questions à celui qui ne répond pas.
const PATIENCE: Duration = Duration::from_millis(1500);
const SILENT: Duration = Duration::from_secs(10);

/// Demande au disque dans un fil à part ; `None` s'il ne répond pas à temps. Le même fil sert pour les demandes
/// suivantes : une base de 20 000 chansons sur un serveur en créait autant. Celui qui attend encore est laissé de côté.
fn ask(path: &str) -> Option<bool> {
    use std::sync::mpsc::{channel, Receiver, Sender};
    type Line = (Sender<String>, Receiver<bool>);
    static FREE: Mutex<Vec<Line>> = Mutex::new(vec![]);
    let free = || FREE.lock().unwrap_or_else(|e| e.into_inner());
    let line = free().pop().unwrap_or_else(|| {
        let ((tx, asks), (answer, rx)) = (channel::<String>(), channel());
        std::thread::spawn(move || {
            for p in asks {
                if answer.send(Path::new(&p).exists()).is_err() {
                    return;
                }
            }
        });
        (tx, rx)
    });
    line.0.send(path.into()).ok()?;
    let here = line.1.recv_timeout(PATIENCE).ok()?;
    let mut f = free();
    if f.len() < 4 {
        f.push(line);
    }
    Some(here)
}

/// Le fichier est-il là ? Quand un serveur ne répond plus, Windows peut attendre des dizaines de secondes : ici,
/// jamais plus d'une seconde et demie, et une seule fois pour tous les fichiers de ce serveur.
pub fn exists(path: &str) -> bool {
    if path.trim().is_empty() {
        return false;
    }
    let Some(root) = far(path) else { return Path::new(path).exists() };
    if silent(&root) {
        return false;
    }
    ask(path).unwrap_or_else(|| {
        crate::logger::log("WARN", &format!("« {root} » ne répond pas : ses fichiers sont tenus pour absents jusqu'à ce qu'il réponde"));
        watch(root, path.to_string());
        false
    })
}

fn silent(root: &str) -> bool {
    DEAD.lock().is_ok_and(|d| d.iter().any(|r| r == root))
}

/// Interroge un serveur muet à côté, toutes les dix secondes, jusqu'à ce qu'il réponde : l'antenne ne l'attend pas une
/// seconde fois.
fn watch(root: String, path: String) {
    if let Ok(mut d) = DEAD.lock() {
        if d.contains(&root) {
            return;
        }
        d.push(root.clone());
    }
    std::thread::spawn(move || loop {
        std::thread::sleep(SILENT);
        let t = Instant::now();
        let _ = Path::new(&path).exists();
        if t.elapsed() < PATIENCE {
            crate::logger::log("INFO", &format!("« {root} » répond de nouveau"));
            if let Ok(mut d) = DEAD.lock() {
                d.retain(|r| *r != root);
            }
            return;
        }
    });
}

/// Crée le dossier, sans rester bloqué sur un serveur qui ne répond pas.
pub fn make_dir(path: &str) -> std::io::Result<()> {
    if exists(path) {
        return Ok(());
    }
    if let Some(root) = far(path) {
        if silent(&root) {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
    }
    std::fs::create_dir_all(path)
}

/// Le fichier est-il là, d'après la dernière vérification faite en arrière-plan ? `None` : pas encore vérifié. Pour
/// l'écran : ne touche jamais au disque, et fait refaire la vérification toutes les deux secondes.
pub fn seen(path: &str) -> Option<bool> {
    const AGE: Duration = Duration::from_secs(2);
    #[derive(Default)]
    struct Seen {
        known: HashMap<String, (bool, Instant)>,
        ask: Vec<String>,
        busy: bool,
    }
    static SEEN: Mutex<Option<Seen>> = Mutex::new(None);
    let mut g = SEEN.lock().ok()?;
    let s = g.get_or_insert_with(Default::default);
    let hit = s.known.get(path).copied();
    if hit.is_none_or(|(_, t)| t.elapsed() > AGE) && !s.ask.iter().any(|p| p == path) {
        s.ask.push(path.into());
        if !std::mem::replace(&mut s.busy, true) {
            std::thread::spawn(|| loop {
                let next = {
                    let Ok(mut g) = SEEN.lock() else { return };
                    let Some(s) = g.as_mut() else { return };
                    let next = s.ask.pop();
                    if next.is_none() {
                        s.busy = false;
                        // Plus regardés depuis longtemps.
                        s.known.retain(|_, (_, t)| t.elapsed() < Duration::from_secs(300));
                        return;
                    }
                    next.unwrap()
                };
                let here = exists(&next);
                if let Some(s) = SEEN.lock().ok().as_mut().and_then(|g| g.as_mut()) {
                    s.known.insert(next, (here, Instant::now()));
                }
            });
        }
    }
    hit.map(|h| h.0)
}

/// Durée d'un fichier, lue en arrière-plan. `None` : pas encore connue. `Some(0.0)` : illisible.
pub fn length(path: &str) -> Option<f64> {
    static KNOWN: Mutex<Option<HashMap<String, Option<f64>>>> = Mutex::new(None);
    let lock = || KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    let mut g = lock();
    let all = g.get_or_insert_with(Default::default);
    if let Some(d) = all.get(path) {
        return *d;
    }
    if all.len() > 2000 {
        all.retain(|_, d| d.is_none());
    }
    all.insert(path.into(), None);
    let p = path.to_string();
    std::thread::spawn(move || {
        let d = std::panic::catch_unwind(|| crate::audio::quick_duration(&p)).ok().flatten().unwrap_or(0.0);
        lock().get_or_insert_with(Default::default).insert(p, Some(d));
    });
    None
}

#[derive(Default)]
struct Index {
    roots: Vec<String>,
    names: Names,
    /// Dossiers, par leur nom.
    dirs: HashMap<String, Vec<String>>,
    built: Option<Instant>,
}

#[derive(Default)]
struct Work {
    roots: Vec<String>,
    again: bool,
    busy: bool,
}

static INDEX: RwLock<Option<Index>> = RwLock::new(None);
/// Nombre d'index construits depuis le lancement.
static BUILT: AtomicU64 = AtomicU64::new(0);
static WORK: Mutex<Work> = Mutex::new(Work { roots: vec![], again: false, busy: false });

#[derive(Debug, PartialEq)]
pub enum Lookup {
    Found(String),
    /// Aucun fichier de ce nom, ou plusieurs différents sans savoir lequel.
    Absent,
    /// Index pas encore prêt.
    Unknown,
}

/// Nom du fichier au bout d'un chemin, même écrit sur un autre système : un Mac ne coupe pas
/// « E:\Radio\titre.mp3 » aux « \ », et cherchait un fichier portant tout ce chemin comme nom.
pub fn name(path: &str) -> &str {
    let own = !cfg!(windows) && path.starts_with('/');
    let cut = |c: char| c == '/' || (c == '\\' && !own);
    path.trim_end_matches(cut).rsplit(cut).next().unwrap_or("")
}

/// Le nom sans son extension.
pub fn stem(path: &str) -> String {
    Path::new(name(path)).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Nom à comparer : sans la casse, et les accents écrits d'une seule façon (« é » ou « e » + accent, selon le disque).
pub fn key(path: &str) -> String {
    icu_normalizer::ComposingNormalizerBorrowed::new_nfc().normalize(name(path)).to_lowercase()
}

/// Noms des dossiers d'un chemin, à comparer d'un système à l'autre ; ni lettre de lecteur, ni « / » du début.
fn parts(dir: &str) -> Vec<String> {
    let own = !cfg!(windows) && dir.starts_with('/');
    dir.trim().split(|c: char| c == '/' || (c == '\\' && !own)).filter(|p| !p.is_empty() && !p.ends_with(':')).map(key).collect()
}

fn place(i: &Index, dir: &str) -> Option<String> {
    let want = parts(dir);
    let all = i.dirs.get(want.last()?)?;
    let score = |d: &String| parts(d).iter().rev().zip(want.iter().rev()).take_while(|(a, b)| a == b).count();
    let best = all.iter().map(score).max()?;
    let mut top = all.iter().filter(|d| score(d) == best);
    let hit = top.next()?;
    // Deux dossiers aussi ressemblants : aucun n'est sûr.
    (top.next().is_none() && (best >= 2 || all.len() == 1)).then(|| hit.clone())
}

/// Un dossier absent d'ici (base venue d'un autre ordinateur), retrouvé dans les dossiers musicaux par la fin
/// de son chemin : « E:\Radio\Jingles\Top H » et « /Volumes/Disque/Jingles/Top H ». Ne touche pas au disque.
pub fn folder_here(dir: &str) -> Option<String> {
    place(INDEX.read().ok()?.as_ref()?, dir)
}

/// Dossiers de sons propres à RT One, cherchés même s'ils ne sont pas dans la liste.
pub fn own_dirs() -> impl Iterator<Item = String> {
    ["VoiceTracks", "Téléchargements"].into_iter().map(|d| crate::model::data_dir().join(d)).filter(|d| d.is_dir()).map(|d| d.to_string_lossy().into_owned())
}

fn norm(d: &str) -> String {
    d.trim_end_matches(['\\', '/']).replace('/', "\\").to_lowercase()
}

fn inside(dir: &str, root: &str) -> bool {
    let (d, r) = (norm(dir), norm(root));
    d == r || d.strip_prefix(&r).is_some_and(|rest| rest.starts_with('\\'))
}

/// Vrai si la recherche dans `root` passe aussi par `dir` : elle s'arrête à `DEPTH` niveaux.
pub fn covers(root: &str, dir: &str) -> bool {
    !root.trim().is_empty() && inside(dir, root) && norm(dir)[norm(root).len()..].matches('\\').count() < DEPTH
}

/// Retire les dossiers contenus dans un autre de la liste. L'ordre des autres est gardé.
pub fn top_roots(dirs: &[String]) -> Vec<String> {
    let mut order: Vec<usize> = (0..dirs.len()).filter(|i| !dirs[*i].trim().is_empty()).collect();
    // Les plus hauts d'abord : un dossier n'est retiré que pour un autre qui reste.
    order.sort_by_key(|i| norm(&dirs[*i]).matches('\\').count());
    let mut keep: Vec<usize> = vec![];
    for i in order {
        if !keep.iter().any(|k| covers(&dirs[*k], &dirs[i])) {
            keep.push(i);
        }
    }
    keep.sort();
    keep.into_iter().map(|i| dirs[i].clone()).collect()
}

fn build(roots: Vec<String>) -> Index {
    fn walk(dir: &Path, depth: usize, names: &mut Names, dirs: &mut HashMap<String, Vec<String>>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let full = dir.to_string_lossy();
        dirs.entry(key(&full)).or_default().push(full.trim_end_matches(['/', '\\']).into());
        let mut subs = vec![];
        // Dans l'ordre des noms : deux fichiers du même nom donnent toujours le même résultat, sur tous les disques.
        let mut list: Vec<_> = rd.flatten().collect();
        list.sort_by_cached_key(|e| e.file_name());
        for e in list {
            let Ok(mut kind) = e.file_type() else { continue };
            if kind.is_symlink() {
                let Ok(m) = std::fs::metadata(e.path()) else { continue };
                kind = m.file_type();
            }
            if kind.is_dir() {
                subs.push(e.path());
            } else {
                names.add(e.path().to_string_lossy().into_owned(), e.metadata().map_or(0, |m| m.len()));
            }
        }
        if depth > 1 {
            subs.iter().for_each(|d| walk(d, depth - 1, names, dirs));
        }
    }
    let (mut names, mut dirs) = (Names::default(), HashMap::new());
    for r in &roots {
        walk(Path::new(r), DEPTH, &mut names, &mut dirs);
    }
    Index { roots, names, dirs, built: Some(Instant::now()) }
}

fn start(roots: Vec<String>) {
    let Ok(mut w) = WORK.lock() else { return };
    w.roots = roots;
    w.again = true;
    if std::mem::replace(&mut w.busy, true) {
        return;
    }
    drop(w);
    std::thread::spawn(|| loop {
        let roots = {
            let Ok(mut w) = WORK.lock() else { return };
            if !std::mem::take(&mut w.again) {
                w.busy = false;
                return;
            }
            w.roots.clone()
        };
        crate::priority::low();
        let made = build(roots);
        crate::logger::log("INFO", &format!("Dossiers musicaux indexés : {} fichiers", made.names.len()));
        if let Ok(mut i) = INDEX.write() {
            *i = Some(made);
        }
        BUILT.fetch_add(1, Ordering::Release);
    });
}

/// Change à chaque nouvel index ; 0 tant qu'aucun n'est prêt.
pub fn generation() -> u64 {
    BUILT.load(Ordering::Acquire)
}

/// Attend le premier index, sans dépasser `max` : tirer des chansons avant laisserait passer des
/// fichiers introuvables.
pub fn wait_ready(max: Duration) {
    let t = Instant::now();
    while generation() == 0 && t.elapsed() < max {
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// L'index construit sur `list` vaut-il pour `roots` ? Un dossier en moins compte aussi : ses fichiers ne doivent plus être trouvés.
fn same_roots(roots: &[String], list: &[String]) -> bool {
    let within = |a: &[String], b: &[String]| a.iter().all(|r| b.iter().any(|k| covers(k, r)));
    within(roots, list) && within(list, roots)
}

/// Dossiers à indexer. Sans effet si l'index est déjà celui de ces dossiers.
pub fn set_roots(dirs: &[String]) {
    // Les tests n'indexent pas les vrais dossiers.
    if cfg!(test) {
        return;
    }
    let roots = top_roots(&dirs.iter().cloned().chain(own_dirs()).collect::<Vec<_>>());
    let known = |list: &[String]| same_roots(&roots, list);
    if WORK.lock().is_ok_and(|w| w.busy && known(&w.roots)) || INDEX.read().is_ok_and(|i| i.as_ref().is_some_and(|i| known(&i.roots))) {
        return;
    }
    start(roots);
}

fn look(i: &Index, path: &str) -> Lookup {
    match i.names.look(path) {
        Match::One(p) => Lookup::Found(p),
        Match::Several | Match::None => Lookup::Absent,
    }
}

/// Cherche un fichier par son nom, sans toucher au disque.
pub fn lookup(path: &str) -> Lookup {
    let Ok(guard) = INDEX.read() else { return Lookup::Unknown };
    let Some(i) = guard.as_ref() else { return Lookup::Unknown };
    let hit = look(i, path);
    let old = hit == Lookup::Absent && i.built.is_some_and(|t| t.elapsed() > STALE);
    let roots = if old { i.roots.clone() } else { vec![] };
    drop(guard);
    if !roots.is_empty() && WORK.lock().is_ok_and(|w| !w.busy) {
        start(roots);
    }
    hit
}

fn has_dir(path: &str) -> bool {
    path.contains(['\\', '/'])
}

/// Le fichier existe-t-il, à sa place ou ailleurs dans les dossiers musicaux ? `disk` limite les accès
/// disque : un lecteur débranché ne doit pas être interrogé pour chaque chanson de la base.
pub fn present(path: &str, disk: &mut u32) -> bool {
    if path.is_empty() {
        return false;
    }
    if has_dir(path) && *disk > 0 {
        *disk -= 1;
        if exists(path) {
            return true;
        }
    }
    match lookup(path) {
        // L'index peut dater : le fichier retenu est vérifié sur le disque.
        Lookup::Found(p) if *disk > 0 => {
            *disk -= 1;
            exists(&p)
        }
        Lookup::Found(_) => true,
        Lookup::Absent => false,
        // Pas encore d'index : un nom seul est accepté, le moteur passera au suivant s'il manque.
        Lookup::Unknown => !has_dir(path),
    }
}

/// Chemin complet d'un nom sans dossier, s'il est connu.
pub fn full_path(path: String) -> String {
    match lookup(&path) {
        Lookup::Found(p) if !path.is_empty() && !has_dir(&path) => p,
        _ => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chemin_d_un_autre_systeme() {
        assert_eq!(name(r"E:\Radio\Max FM\Musiques\2000's\01 - Price Tag.mp3"), "01 - Price Tag.mp3");
        assert_eq!(name("/Volumes/Disque/Max FM/a.mp3"), "a.mp3");
        assert_eq!((name("seul.mp3"), name(""), name(r"\\serveur\sons\b.wav")), ("seul.mp3", "", "b.wav"));
        assert_eq!(stem(r"E:\Sons\Top H.16h.wav"), "Top H.16h");
        // Accents séparés de leur lettre, comme sur certains disques lus par un Mac.
        assert_eq!(key("E\u{301}tienne Daho.mp3"), key(r"E:\Musique\Étienne Daho.MP3"));
    }

    /// Deux « 01.mp3 » : le bon est celui du dossier qui ressemble, sinon celui de la bonne durée, sinon aucun.
    #[test]
    fn deux_fichiers_du_meme_nom() {
        let d = std::env::temp_dir().join(format!("rtone-noms-{}", std::process::id()));
        let wav = |dir: &str, secs: u32| {
            std::fs::create_dir_all(d.join(dir)).unwrap();
            let p = d.join(dir).join("01.wav");
            let spec = hound::WavSpec { channels: 1, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
            let mut w = hound::WavWriter::create(&p, spec).unwrap();
            (0..secs * 8000).for_each(|i| w.write_sample((i % 99) as i16).unwrap());
            w.finalize().unwrap();
            p.to_string_lossy().into_owned()
        };
        let (rock, pop) = (wav("Rock 80", 3), wav("Pop", 9));
        let n = build(vec![d.to_string_lossy().into_owned()]).names;
        let gone = d.join("Rock").join("01.wav").to_string_lossy().into_owned();
        assert_eq!(n.look(&gone), Match::Several, "dossier renommé : rien ne dit lequel");
        assert_eq!((n.find(&gone, 3.0), n.find(&gone, 9.0)), (Match::One(rock.clone()), Match::One(pop.clone())), "la durée décide");
        assert_eq!((n.find(&gone, 0.0), n.find(&gone, 200.0)), (Match::Several, Match::None));
        assert_eq!(n.look(r"X:\Autre\Pop\01.wav"), Match::One(pop), "le dossier décide");
        assert_eq!(n.look("01.wav"), Match::One(n.0["01.wav"][0].0.clone()), "un nom seul prend le premier");
        let _ = std::fs::remove_dir_all(&d);
        assert!(!exists(&rock) && exists(&std::env::temp_dir().to_string_lossy()));
    }

    #[test]
    fn retrouve_les_chemins_de_windows() {
        let d = std::env::temp_dir().join(format!("rtone-mac-{}", std::process::id()));
        std::fs::create_dir_all(d.join("2000's")).unwrap();
        std::fs::write(d.join("2000's").join("E\u{301}tienne - Été.mp3"), "").unwrap();
        let i = build(vec![d.to_string_lossy().into()]);
        assert!(matches!(look(&i, r"E:\Radio\Max FM\Musiques\Étienne - Été.mp3"), Lookup::Found(p) if Path::new(&p).is_file()));
        assert!(crate::model::find_file_recursive(&d, r"E:\Musique\Étienne - Été.mp3", 6).is_some());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn retrouve_un_dossier_d_un_autre_ordinateur() {
        let d = std::env::temp_dir().join(format!("rtone-place-{}", std::process::id()));
        for s in ["Max FM/Jingles/Top H", "Max FM/Jingles/Divers", "Max FM/Pubs/Divers"] {
            std::fs::create_dir_all(d.join(s)).unwrap();
        }
        let i = build(vec![d.join("Max FM").to_string_lossy().into()]);
        let ends = |p: &str, e: &str| place(&i, p).is_some_and(|f| Path::new(&f) == d.join(e));
        // Venu de Windows, d'un Mac, de Linux.
        for p in [r"E:\Radio\Max FM\Jingles\Top H", "/Volumes/DD/Max FM/Jingles/Top H/", "/media/studio/DD/max fm/jingles/top h"] {
            assert!(ends(p, "Max FM/Jingles/Top H"), "{p}");
        }
        assert!(ends(r"E:\Autre\Top H", "Max FM/Jingles/Top H"), "seul de ce nom");
        assert!(ends("/Volumes/X/Pubs/Divers", "Max FM/Pubs/Divers"));
        assert_eq!((place(&i, r"E:\Divers"), place(&i, r"E:\"), place(&i, "/Volumes/X/Absent")), (None, None, None), "deux possibles, ou aucun");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn index_par_nom_et_dossiers_imbriques() {
        let d = std::env::temp_dir().join(format!("rtone-files-{}", std::process::id()));
        std::fs::create_dir_all(d.join("a").join("b")).unwrap();
        std::fs::write(d.join("a").join("b").join("Été.MP3"), "").unwrap();
        let root = d.to_string_lossy().to_string();
        let sub = d.join("a").to_string_lossy().to_string();
        assert_eq!(top_roots(&[sub.clone(), root.clone(), sub.to_uppercase()]), [root.clone()]);
        assert!(!inside("C:\\Musiques2", "C:\\Musiques"));
        assert!(same_roots(&[root.clone()], &[root.to_uppercase()]));
        assert!(!same_roots(&[sub.clone()], &[root.clone()]), "un dossier retiré fait refaire l'index");
        let i = build(vec![root]);
        assert!(matches!(look(&i, "été.mp3"), Lookup::Found(p) if p.ends_with("Été.MP3")));
        assert_eq!(look(&i, "absent.mp3"), Lookup::Absent);
        let _ = std::fs::remove_dir_all(d);
    }
}
