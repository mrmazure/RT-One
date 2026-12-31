//! Où est ffmpeg, et marche-t-il ? Sur Mac, un programme lancé par le Finder ne reçoit pas le PATH du Terminal :
//! on regarde les dossiers habituels, puis on demande au Terminal lui-même.

use crate::guard::Whole;
use crate::streaming::Codec;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const EXE: &str = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };

pub fn ffmpeg_cmd(path: &str) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(path);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Pour le son en direct (encodeurs, pige, enregistrements, relais) : il passe avant les autres logiciels. Une fois
/// lancé, le signaler à `priority::encoder`.
pub fn encoder_cmd(path: &str) -> Command {
    #[allow(unused_mut)]
    let mut cmd = ffmpeg_cmd(path);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const HIGH_PRIORITY_CLASS: u32 = 0x80;
        cmd.creation_flags(CREATE_NO_WINDOW | HIGH_PRIORITY_CLASS);
    }
    cmd
}

/// Chemin écrit ou choisi à la main : guillemets, « ~/ » et dossier qui contient ffmpeg sont acceptés.
pub fn given_ffmpeg(text: &str) -> Option<String> {
    let t = text.trim().trim_matches(['"', '\'']);
    if t.is_empty() {
        return None;
    }
    let mut p = match (t.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => PathBuf::from(t),
    };
    if p.is_dir() {
        p = p.join(EXE);
    }
    // Il sera essayé : pas question de lancer un autre programme.
    let named = p.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase().starts_with("ffmpeg"));
    (named && p.is_file()).then(|| p.to_string_lossy().to_string())
}

fn places() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = vec![];
    if cfg!(target_os = "macos") {
        // Le ffmpeg ordinaire de Homebrew n'a pas le Vorbis. Le complet l'a, mais reste hors du PATH.
        dirs.extend(["/opt/homebrew/opt/ffmpeg-full/bin", "/usr/local/opt/ffmpeg-full/bin"].map(PathBuf::from));
    }
    dirs.extend(std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)));
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    if cfg!(target_os = "macos") {
        dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin", "/usr/bin", "/Applications"].map(PathBuf::from));
        // Homebrew ne met pas toutes ses versions dans son dossier commun : ffmpeg-full, ffmpeg@7...
        for opt in ["/opt/homebrew/opt", "/usr/local/opt"] {
            let mut kegs: Vec<PathBuf> = std::fs::read_dir(opt).into_iter().flatten().flatten().map(|e| e.path()).collect();
            kegs.retain(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("ffmpeg")));
            kegs.sort();
            dirs.extend(kegs.into_iter().map(|p| p.join("bin")));
        }
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            dirs.extend([".local/bin", "bin", "Applications", ".nix-profile/bin"].map(|d| home.join(d)));
        }
    }
    if cfg!(windows) {
        dirs.push("C:\\MBStudio".into());
    }
    dirs
}

pub fn find_ffmpeg() -> Option<String> {
    let found = places().into_iter().map(|d| d.join(EXE)).find(|p| p.is_file()).map(|p| p.to_string_lossy().to_string());
    if cfg!(target_os = "macos") && found.is_none() {
        return ask_terminal();
    }
    found
}

/// Le chemin configuré s'il existe, sinon la détection automatique.
pub fn resolve_ffmpeg(configured: &str) -> Option<String> {
    given_ffmpeg(configured).or_else(find_ffmpeg)
}

pub fn ffmpeg_ok(path: &str) -> bool {
    resolve_ffmpeg(path).is_some()
}

enum Ask {
    Never,
    Running,
    Done(Option<String>),
}

static TERMINAL: Mutex<Ask> = Mutex::new(Ask::Never);

/// Demande une seule fois au Terminal, en arrière-plan : la réponse sert aux appels suivants.
fn ask_terminal() -> Option<String> {
    let mut st = TERMINAL.whole();
    match &*st {
        Ask::Done(p) => return p.clone(),
        Ask::Running => return None,
        Ask::Never => *st = Ask::Running,
    }
    drop(st);
    std::thread::spawn(|| {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
        // Le réglage du PATH est tantôt lu à l'ouverture de session, tantôt seulement dans une fenêtre de Terminal.
        let found = ["-lc", "-lic"].iter().find_map(|opt| {
            let (_, out, _) = run(Command::new(&shell).args([opt, "command -v ffmpeg"]), Duration::from_secs(8)).ok()?;
            out.lines().rev().map(str::trim).find(|l| l.starts_with('/') && Path::new(l).is_file()).map(String::from)
        });
        crate::logger::log("INFO", &format!("ffmpeg demandé au Terminal : {}", found.as_deref().unwrap_or("introuvable")));
        *TERMINAL.whole() = Ask::Done(found);
    });
    None
}

/// Réussite, sortie et erreurs d'une commande, arrêtée si elle dépasse `max`.
fn run(cmd: &mut Command, max: Duration) -> std::io::Result<(bool, String, String)> {
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    fn reader(r: Option<impl Read + Send + 'static>) -> std::sync::mpsc::Receiver<String> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut v = vec![];
            if let Some(mut r) = r {
                let _ = r.read_to_end(&mut v);
            }
            let _ = tx.send(String::from_utf8_lossy(&v).to_string());
        });
        rx
    }
    let (out, err) = (reader(child.stdout.take()), reader(child.stderr.take()));
    let t0 = Instant::now();
    let ok = loop {
        if let Some(s) = child.try_wait()? {
            break s.success();
        }
        if t0.elapsed() > max {
            let _ = child.kill();
            let _ = child.wait();
            break false;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    // Un programme laissé derrière par le Terminal peut garder la sortie ouverte : on n'attend pas sa fin.
    let get = |r: std::sync::mpsc::Receiver<String>| r.recv_timeout(Duration::from_secs(1)).unwrap_or_default();
    Ok((ok, get(out), get(err)))
}

/// Résultat d'un essai de ffmpeg.
#[derive(Clone, Debug, PartialEq)]
pub enum Probe {
    Running,
    /// Sa version.
    Works(String),
    /// Présent, mais refuse de démarrer.
    Fails(String),
}

static PROBES: Mutex<Option<HashMap<String, Probe>>> = Mutex::new(None);
/// Encodeurs contenus dans chaque ffmpeg essayé : il en manque selon sa fabrication.
static ENCODERS: Mutex<Option<HashMap<String, Arc<HashSet<String>>>>> = Mutex::new(None);

/// Noms de la liste donnée par « ffmpeg -encoders », sous son trait.
fn encoder_names(list: &str) -> HashSet<String> {
    list.lines().skip_while(|l| !l.trim().starts_with("---")).skip(1).filter_map(|l| l.split_whitespace().nth(1)).map(String::from).collect()
}

/// Ce que le ffmpeg de cet ordinateur sait encoder.
pub enum Codecs {
    Searching,
    Absent,
    /// Présent, mais refuse de démarrer.
    Broken,
    /// Essai en cours, ou liste illisible : on n'interdit rien.
    Unknown,
    Has(Arc<HashSet<String>>),
}

#[cfg(not(test))]
const PATIENCE: Duration = Duration::from_millis(250);
#[cfg(test)]
const PATIENCE: Duration = Duration::from_secs(10);

impl Codecs {
    pub fn of(configured: &str) -> Codecs {
        let Some(path) = resolve_ffmpeg(configured) else {
            return if searching() { Codecs::Searching } else { Codecs::Absent };
        };
        match probe(&path) {
            Probe::Running => Codecs::Unknown,
            Probe::Fails(_) => Codecs::Broken,
            Probe::Works(_) => ENCODERS.whole().as_ref().and_then(|m| m.get(&path)).filter(|e| !e.is_empty()).cloned().map_or(Codecs::Unknown, Codecs::Has),
        }
    }

    /// Avant un départ : laisse à l'essai de ffmpeg le temps de finir, mais pas plus : l'antenne attend aussi. Essai
    /// pas fini : on part quand même, une erreur de ffmpeg se verra dans l'état.
    pub fn wait(configured: &str) -> Codecs {
        let t0 = Instant::now();
        while resolve_ffmpeg(configured).is_some_and(|p| probe(&p) == Probe::Running) && t0.elapsed() < PATIENCE {
            std::thread::sleep(Duration::from_millis(20));
        }
        Codecs::of(configured)
    }

    /// Pourquoi ce codec ne peut pas servir à un encodeur.
    pub fn error(&self, codec: Codec) -> Option<String> {
        let c = codec.label();
        match self {
            Codecs::Unknown => None,
            Codecs::Searching => Some(t!("Recherche de ffmpeg…").into()),
            Codecs::Absent => Some(tf!("{c} non disponible : ffmpeg n'est pas installé sur cet ordinateur.")),
            Codecs::Broken => Some(tf!("{c} non disponible : ffmpeg est installé mais ne démarre pas.")),
            Codecs::Has(e) if e.contains(&codec.encoder()) => None,
            Codecs::Has(_) if cfg!(target_os = "macos") => Some(tf!("{c} non disponible dans le ffmpeg de ce Mac. Choisissez un autre codec, ou tapez dans le Terminal : brew install ffmpeg-full")),
            Codecs::Has(_) => Some(tf!("{c} non disponible dans le ffmpeg de cet ordinateur. Choisissez un autre codec.")),
        }
    }

    /// Pareil pour un fichier : le WAV s'écrit sans ffmpeg.
    pub fn file_error(&self, codec: Codec) -> Option<String> {
        if codec == Codec::Wav { None } else { self.error(codec) }
    }
}

/// Essaie ce ffmpeg une fois, en arrière-plan.
pub fn probe(path: &str) -> Probe {
    let mut all = PROBES.whole();
    let all = all.get_or_insert_with(HashMap::new);
    if let Some(p) = all.get(path) {
        return p.clone();
    }
    all.insert(path.into(), Probe::Running);
    let path = path.to_string();
    std::thread::spawn(move || {
        let res = match run(ffmpeg_cmd(&path).arg("-version"), Duration::from_secs(20)) {
            Ok((true, out, _)) => Probe::Works(out.lines().next().and_then(|l| l.split_whitespace().nth(2)).unwrap_or("").to_string()),
            Ok((false, _, err)) => Probe::Fails(err.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").chars().take(200).collect()),
            Err(e) => Probe::Fails(e.to_string()),
        };
        if matches!(res, Probe::Works(_)) {
            let names = run(ffmpeg_cmd(&path).args(["-hide_banner", "-encoders"]), Duration::from_secs(20)).map(|(_, out, _)| encoder_names(&out)).unwrap_or_default();
            let lost: Vec<&str> = Codec::ALL.iter().filter(|c| !names.contains(&c.encoder())).map(|c| c.label()).collect();
            if !lost.is_empty() {
                crate::logger::log("INFO", &format!("Codecs absents de ce ffmpeg : {}", lost.join(", ")));
            }
            ENCODERS.whole().get_or_insert_with(HashMap::new).insert(path.clone(), Arc::new(names));
        }
        crate::logger::log(if matches!(res, Probe::Works(_)) { "INFO" } else { "ERROR" }, &format!("Essai de ffmpeg ({path}) : {res:?}"));
        PROBES.whole().get_or_insert_with(HashMap::new).insert(path, res);
    });
    Probe::Running
}

/// Oublie ce qui a été trouvé et essayé : ffmpeg vient peut-être d'être installé ou autorisé.
pub fn forget() {
    let mut st = TERMINAL.whole();
    if matches!(*st, Ask::Done(_)) {
        *st = Ask::Never;
    }
    *PROBES.whole() = None;
}

/// Laisse au Terminal le temps de répondre, si c'est lui qui cherche.
pub fn wait_search(max: Duration) {
    let t0 = Instant::now();
    while searching() && t0.elapsed() < max {
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Le Terminal est en train d'être interrogé.
pub fn searching() -> bool {
    matches!(*TERMINAL.whole(), Ask::Running)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codecs_disponibles() {
        let list = "Encoders:\n V..... = Video\n A....D = Audio\n ------\n A....D aac                  AAC\n A....D libmp3lame           MP3\n A..X.D vorbis               Vorbis\n A....D flac  FLAC\n";
        let c = Codecs::Has(Arc::new(encoder_names(list)));
        // Le « vorbis » expérimental de ffmpeg ne remplace pas libvorbis.
        assert!(c.file_error(Codec::OggVorbis).is_some_and(|e| e.starts_with("OGG Vorbis")));
        assert!(c.file_error(Codec::Mp3).is_none() && c.error(Codec::Aac).is_none() && c.error(Codec::Flac).is_none());
        // Sans ffmpeg, seul un fichier WAV reste possible.
        assert!(Codecs::Absent.file_error(Codec::Wav).is_none() && Codecs::Absent.error(Codec::Wav).is_some() && Codecs::Absent.file_error(Codec::Mp3).is_some());
        assert!(Codecs::Unknown.error(Codec::OggVorbis).is_none());
        // Le vrai ffmpeg de ce poste, s'il y en a un.
        if find_ffmpeg().is_some() {
            assert!(matches!(Codecs::wait(""), Codecs::Has(_)));
            assert!(Codecs::of("").error(Codec::Aac).is_none());
        }
    }

    #[test]
    fn chemin_donne_a_la_main() {
        let dir = std::env::temp_dir().join(format!("rtone ffmpeg {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join(EXE);
        assert_eq!(given_ffmpeg(dir.to_str().unwrap()), None, "dossier sans ffmpeg");
        std::fs::write(&exe, "pas un programme").unwrap();
        let want = Some(exe.to_string_lossy().to_string());
        for t in [format!(" {} ", exe.display()), format!("\"{}\"", exe.display()), dir.display().to_string()] {
            assert_eq!(given_ffmpeg(&t), want, "{t}");
            assert_eq!(resolve_ffmpeg(&t), want);
        }
        assert_eq!(given_ffmpeg(""), None);
        assert_eq!(given_ffmpeg(&std::env::current_exe().unwrap().to_string_lossy()), None, "autre programme");
        // Présent mais inutilisable : on le dit au lieu de promettre que tout va bien.
        let p = want.unwrap();
        for _ in 0..200 {
            if probe(&p) != Probe::Running {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(matches!(probe(&p), Probe::Fails(_)), "{:?}", probe(&p));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
