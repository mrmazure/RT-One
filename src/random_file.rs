//! Actions « Fichier aléatoire d'un dossier » et « Fichier selon la date et l'heure » : le fichier est choisi dès
//! que l'action attend à l'antenne, pour que la playlist l'affiche, le prépare et compte sa durée avant son passage.

use crate::command::{auto_title, Command};
use crate::model::{Database, EventAction, PlaylistItem, Rng};
use crate::tags::Dated;
use chrono::NaiveDateTime;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// Un partage réseau éteint peut bloquer longtemps : au-delà, on passe à la suite.
const PATIENCE: Duration = Duration::from_secs(20);
/// Au moment de jouer, l'antenne n'attend pas plus.
const AT_ONCE: Duration = Duration::from_secs(2);
/// Un dossier vide ou absent est regardé de nouveau après ce délai.
const RETRY: Duration = Duration::from_secs(30);
/// Un fichier daté peut arriver ou être remplacé pendant que l'action attend.
const AGAIN: Duration = Duration::from_secs(20);
/// Le fichier d'un événement est préparé ce temps avant lui.
const AHEAD: i64 = 900;
const MAX_FILES: usize = 200_000;
/// Comme `files::covers`.
const DEPTH: usize = 5;

#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub file: String,
    pub secs: u32,
}

/// Ce qui est cherché. Pour un fichier daté, `want` est le chemin sans ses balises : s'il change, on cherche encore.
#[derive(Clone, Debug, PartialEq)]
enum Ask {
    Random { folder: String, sub: bool },
    Dated { what: Dated, at: NaiveDateTime, want: String },
}

impl Ask {
    fn same(&self, o: &Ask) -> bool {
        match (self, o) {
            (Ask::Dated { what: a, want: x, .. }, Ask::Dated { what: b, want: y, .. }) => a == b && x == y,
            (a, b) => a == b,
        }
    }
    fn dated(what: &Dated, at: NaiveDateTime) -> Option<Ask> {
        Some(Ask::Dated { what: what.clone(), at, want: what.wanted(at).ok()? })
    }
}

/// Une action de la playlist (sa ligne, son rang dans la ligne), ou un événement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Who {
    Line(u64, usize),
    Event(u64),
}

struct Job {
    who: Who,
    ask: Ask,
    since: Instant,
    rx: Receiver<Option<Found>>,
}

#[derive(Default)]
pub struct Picker {
    job: Option<Job>,
    /// Dernière recherche faite pour chacun, et si elle a trouvé.
    done: HashMap<Who, (Ask, Instant, bool)>,
    /// Derniers choix au hasard, du plus ancien au plus récent.
    recent: Vec<String>,
    /// Départ et fin prévus des lignes, donnés par la fenêtre principale.
    pub times: HashMap<u64, (NaiveDateTime, NaiveDateTime)>,
    /// Fichiers des prochains événements.
    ahead: HashMap<u64, String>,
}

fn list(dir: &Path, sub: bool, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(all) = std::fs::read_dir(dir) else { return };
    for e in all.flatten() {
        if out.len() >= MAX_FILES {
            return;
        }
        // Fichiers cachés, et doublures « ._titre.mp3 » laissées par les Mac.
        if e.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let p = e.path();
        match e.file_type() {
            Ok(t) if t.is_dir() => {
                if sub && depth < DEPTH {
                    list(&p, sub, depth + 1, out);
                }
            }
            Ok(_) if crate::app::is_audio(&p) => out.push(p),
            _ => {}
        }
    }
}

/// Choisit un fichier lisible. Ceux de `recent` (du plus ancien au plus récent) sont évités tant que la moitié
/// du dossier au moins reste possible ; dans un petit dossier, le dernier passé ne revient pas aussitôt.
fn draw(folder: &str, sub: bool, recent: &[String], rng: &mut Rng) -> Option<Found> {
    // Dossier d'un autre ordinateur : celui d'ici qui lui correspond.
    let here = if Path::new(folder.trim()).is_dir() { None } else { crate::files::folder_here(folder) };
    let dir = Path::new(here.as_deref().unwrap_or(folder.trim()));
    if !dir.is_absolute() {
        return None;
    }
    let mut all = vec![];
    list(dir, sub, 0, &mut all);
    let low = |p: &Path| p.to_string_lossy().to_lowercase();
    let mine: std::collections::HashSet<String> = all.iter().map(|p| low(p)).collect();
    let mut late: Vec<String> = vec![];
    for r in recent.iter().rev().map(|r| r.trim().to_lowercase()) {
        if late.len() >= all.len() / 2 {
            break;
        }
        if mine.contains(&r) && !late.contains(&r) {
            late.push(r);
        }
    }
    let (mut old, mut fresh): (Vec<PathBuf>, Vec<PathBuf>) = all.into_iter().partition(|p| late.contains(&low(p)));
    // Un fichier abîmé est remplacé par un autre.
    for _ in 0..12 {
        let from = if fresh.is_empty() { &mut old } else { &mut fresh };
        if from.is_empty() {
            return None;
        }
        let p = from.swap_remove(rng.range(from.len()));
        let file = p.to_string_lossy().to_string();
        if let Some(d) = crate::audio::quick_duration(&file).filter(|d| *d > 0.1) {
            return Some(Found { file, secs: d.round().max(1.0) as u32 });
        }
    }
    None
}

/// Le choix tient-il encore ? Une ligne copiée en refait un ; un fichier hors du dossier est refusé.
fn settled(c: &Command, uid: u64) -> bool {
    match c {
        Command::RandomFile { folder, file, by, .. } => {
            let inside = || Path::new(file).parent().is_some_and(|d| {
                let d = d.to_string_lossy();
                crate::files::covers(folder.trim(), &d) || crate::files::folder_here(folder).is_some_and(|f| crate::files::covers(&f, &d))
            });
            *by == uid && !file.is_empty() && !file.split(['\\', '/']).any(|x| x == "..") && inside()
        }
        Command::DatedFile { what, file, by, .. } => *by == uid && !file.is_empty() && what.allows(file),
        _ => true,
    }
}

fn slots(it: &PlaylistItem) -> impl Iterator<Item = &Command> {
    it.command.iter().chain(&it.on_start).chain(&it.on_end).map(Command::inner)
}

/// Fichiers déjà choisis par les actions de cette ligne.
pub fn picks(it: &PlaylistItem) -> impl Iterator<Item = &str> {
    // Un choix reçu avec la ligne mais pas encore vérifié n'est jamais ouvert.
    slots(it).filter(|c| settled(c, it.uid)).filter_map(|c| match c {
        Command::RandomFile { file, .. } | Command::DatedFile { file, .. } => Some(file.as_str()),
        _ => None,
    })
}

/// Écrit le choix dans l'action, et dans le titre de la ligne si personne ne l'a changé.
fn put(it: &mut PlaylistItem, at: usize, got: Option<Found>, ask: &Ask) {
    let auto = it.kind == crate::model::ItemKind::Command && it.title == auto_title(&it.commands());
    let uid = it.uid;
    if let Some(c) = it.command.iter_mut().chain(&mut it.on_start).chain(&mut it.on_end).nth(at) {
        let g = got.unwrap_or(Found { file: String::new(), secs: 0 });
        match c.inner_mut() {
            Command::RandomFile { file, secs, by, .. } => (*file, *secs, *by) = (g.file, g.secs, uid),
            Command::DatedFile { file, secs, by, want, .. } => {
                let name = if let Ask::Dated { want, .. } = ask { want.clone() } else { String::new() };
                (*file, *secs, *by, *want) = (g.file, g.secs, uid, name);
            }
            _ => {}
        }
    }
    if auto {
        it.title = auto_title(&it.commands());
    }
}

impl Picker {
    fn start(&self, db: &Database, ask: &Ask) -> Receiver<Option<Found>> {
        let mut recent: Vec<String> = vec![];
        if let Ask::Random { .. } = ask {
            recent = db.history.iter().rev().take(500).map(|h| h.path.clone()).filter(|p| !p.is_empty()).collect();
            recent.reverse();
            // Choisis mais pas encore passés : les plus récents de tous.
            recent.extend(self.recent.iter().cloned());
        }
        let ask = ask.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            tx.send(match ask {
                Ask::Random { folder, sub } => draw(&folder, sub, &recent, &mut Rng::seeded()),
                Ask::Dated { what, at, .. } => what.find(at).map(|file| Found { secs: crate::audio::quick_duration(&file).map_or(0, |d| d.round() as u32), file }),
            })
        });
        rx
    }

    fn remember(&mut self, ask: &Ask, f: &Found) {
        if !matches!(ask, Ask::Random { .. }) {
            return;
        }
        self.recent.retain(|r| *r != f.file);
        self.recent.push(f.file.clone());
        if self.recent.len() > 500 {
            self.recent.remove(0);
        }
    }

    /// Ce que cherche une action, pour un passage à `when`.
    fn ask_of(c: &Command, when: NaiveDateTime) -> Option<Ask> {
        match c {
            _ if c.lack().is_some() => None,
            Command::RandomFile { folder, sub, .. } => Some(Ask::Random { folder: folder.clone(), sub: *sub }),
            Command::DatedFile { what, .. } => Ask::dated(what, when),
            _ => None,
        }
    }

    /// Heure de passage prévue de l'action `at` de cette ligne : celles de la fin attendent la fin de l'objet.
    fn passage(&self, it: &PlaylistItem, at: usize) -> NaiveDateTime {
        let now = crate::ntp::now().naive_local();
        let first = it.command.iter().len() + it.on_start.len();
        self.times.get(&it.uid).map_or(now, |t| if at < first { t.0 } else { t.1 }).max(now)
    }

    /// Une recherche est-elle à faire ?
    fn due(&self, who: Who, ask: &Ask, have: bool) -> bool {
        match (self.done.get(&who).filter(|d| d.0.same(ask)), ask) {
            (None, Ask::Random { .. }) => !have,
            (None, _) => true,
            (Some((_, t, ok)), Ask::Random { .. }) => !have && (*ok || t.elapsed() > RETRY),
            (Some((_, t, _)), _) => t.elapsed() > AGAIN,
        }
    }

    fn next(&self, db: &Database) -> Option<(Who, Ask)> {
        let line = db.queue.iter().find_map(|it| {
            slots(it).enumerate().find_map(|(at, c)| {
                let ask = Self::ask_of(c, self.passage(it, at))?;
                let who = Who::Line(it.uid, at);
                self.due(who, &ask, settled(c, it.uid)).then_some((who, ask))
            })
        });
        line.or_else(|| {
            let now = crate::ntp::now().naive_local();
            let sod = chrono::Timelike::num_seconds_from_midnight(&now) as i64;
            db.events.iter().filter(|e| e.enabled && db.settings.events_enabled).find_map(|e| {
                let EventAction::DatedFile(what) = &e.action else { return None };
                let left = e.wait(sod);
                if left > AHEAD || what.lack().is_some() {
                    return None;
                }
                let ask = Ask::dated(what, now + chrono::Duration::seconds(left + 1))?;
                self.due(Who::Event(e.id), &ask, true).then_some((Who::Event(e.id), ask))
            })
        })
    }

    /// Fichiers des prochains événements : leurs points de mix se calculent avant leur heure.
    pub fn ahead(&self) -> impl Iterator<Item = &str> {
        self.ahead.values().map(String::as_str)
    }

    /// Choisit d'avance, l'un après l'autre et sans bloquer, pour toutes les actions en attente à l'antenne.
    pub fn tick(&mut self, db: &mut Database) {
        if let Some(job) = self.job.take() {
            let got = match job.rx.try_recv() {
                Ok(g) => g,
                Err(mpsc::TryRecvError::Empty) if job.since.elapsed() < PATIENCE => {
                    self.job = Some(job);
                    return;
                }
                Err(_) => None,
            };
            self.finish(db, job.who, job.ask, got);
        }
        if let Some((who, ask)) = self.next(db) {
            let rx = self.start(db, &ask);
            self.job = Some(Job { who, ask, since: Instant::now(), rx });
        }
        if self.done.len() > 200 {
            self.done.retain(|w, _| match w {
                Who::Line(uid, _) => db.queue.iter().any(|i| i.uid == *uid),
                Who::Event(id) => db.events.iter().any(|e| e.id == *id),
            });
        }
    }

    fn finish(&mut self, db: &mut Database, who: Who, ask: Ask, got: Option<Found>) {
        let before = self.done.get(&who).filter(|d| d.0.same(&ask)).map(|d| d.2);
        // Une seule fois au journal, pas à chaque nouvel essai.
        if got.is_none() && before != Some(false) {
            crate::logger::log("ERROR", &match &ask {
                Ask::Random { folder, .. } => format!("Fichier aléatoire : aucun fichier audio lisible dans « {folder} »"),
                Ask::Dated { want, .. } => format!("Fichier du moment introuvable : « {want} »"),
            });
        }
        self.done.insert(who, (ask.clone(), Instant::now(), got.is_some()));
        match who {
            Who::Event(id) => drop(match got {
                Some(f) => self.ahead.insert(id, f.file),
                None => self.ahead.remove(&id),
            }),
            Who::Line(uid, at) => {
                // L'action a pu être modifiée ou retirée entre-temps.
                let Some(it) = db.queue.iter_mut().find(|i| i.uid == uid) else { return };
                let wanted = slots(it).nth(at).is_some_and(|c| match (c, &ask) {
                    (Command::RandomFile { folder: f, sub: s, .. }, Ask::Random { folder, sub }) => f == folder && s == sub && !settled(c, uid),
                    (Command::DatedFile { what: w, .. }, Ask::Dated { what, .. }) => w == what,
                    _ => false,
                });
                if wanted {
                    if let Some(f) = &got {
                        self.remember(&ask, f);
                    }
                    put(it, at, got, &ask);
                }
            }
        }
    }

    /// Choix immédiat, quand l'antenne arrive sur l'action.
    fn now(&mut self, db: &Database, ask: &Ask) -> Option<Found> {
        self.within(db, ask, AT_ONCE)
    }

    fn within(&mut self, db: &Database, ask: &Ask, wait: Duration) -> Option<Found> {
        let got = match self.start(db, ask).recv_timeout(wait) {
            Ok(g) => g,
            Err(RecvTimeoutError::Timeout) => {
                crate::logger::log("ERROR", "Choix d'un fichier : le dossier ne répond pas");
                None
            }
            Err(_) => None,
        };
        got.inspect(|f| self.remember(ask, f))
    }

    pub fn random_now(&mut self, db: &Database, folder: &str, sub: bool) -> Option<String> {
        self.now(db, &Ask::Random { folder: folder.into(), sub }).map(|f| f.file)
    }

    /// Fichier daté de cet instant. `Err` : le nom cherché.
    pub fn dated_now(&mut self, db: &Database, what: &Dated) -> Result<String, String> {
        let Some(ask) = Ask::dated(what, crate::ntp::now().naive_local()) else { return Err(what.path.clone()) };
        let Ask::Dated { want, .. } = &ask else { unreachable!() };
        self.now(db, &ask).map(|f| f.file).ok_or_else(|| want.clone())
    }

    /// Juste avant le passage : complète ce qui n'est pas choisi, remplace un fichier disparu, et cherche le
    /// fichier daté de l'heure vraie. Les actions de la fin cherchent le leur à la fin.
    pub fn settle(&mut self, db: &Database, it: &mut PlaylistItem) {
        let now = crate::ntp::now().naive_local();
        let first = it.command.iter().len() + it.on_start.len();
        let todo: Vec<(usize, Ask)> = slots(it)
            .enumerate()
            .filter(|(at, c)| match c {
                Command::RandomFile { file, .. } => !settled(c, it.uid) || !crate::files::exists(file),
                Command::DatedFile { .. } => *at < first,
                _ => false,
            })
            .filter_map(|(at, c)| Some((at, Self::ask_of(c, now)?)))
            .collect();
        // L'antenne attend ici : le délai vaut pour toutes les lignes ensemble, pas pour chacune.
        let end = Instant::now() + AT_ONCE;
        for (at, ask) in todo {
            let got = self.within(db, &ask, end.saturating_duration_since(Instant::now()));
            put(it, at, got, &ask);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ItemKind;

    fn wav(p: &Path) {
        let spec = hound::WavSpec { channels: 1, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(p, spec).unwrap();
        (0..16000).for_each(|_| w.write_sample(0i16).unwrap());
        w.finalize().unwrap();
    }

    /// Trois sons à la racine, un dans un sous-dossier, et des fichiers à ne jamais choisir.
    fn dossier(nom: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rtone-hasard-{nom}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("sous")).unwrap();
        ["a.wav", "b.wav", "c.wav", "sous/d.wav"].iter().for_each(|f| wav(&d.join(f)));
        std::fs::write(d.join("notes.txt"), "x").unwrap();
        std::fs::write(d.join("casse.mp3"), "pas du son").unwrap();
        std::fs::write(d.join("._a.wav"), "x").unwrap();
        d
    }

    fn action(uid: u64, d: &Path, sub: bool) -> PlaylistItem {
        let c = Command::RandomFile { folder: d.to_string_lossy().into(), sub, file: String::new(), secs: 0, by: 0 };
        PlaylistItem { uid, kind: ItemKind::Command, title: auto_title(&[c.clone()]), command: Some(c), ..Default::default() }
    }

    fn attendre(p: &mut Picker, db: &mut Database) {
        let t = Instant::now();
        loop {
            p.tick(db);
            if p.job.is_none() {
                return;
            }
            assert!(t.elapsed() < Duration::from_secs(20), "choix jamais rendu");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn tirage() {
        let d = dossier("tirage");
        let f = d.to_string_lossy().to_string();
        let mut rng = Rng(42);
        let mut noms = |sub: bool| -> std::collections::BTreeSet<String> {
            (0..80).map(|_| draw(&f, sub, &[], &mut rng).unwrap()).map(|g| { assert_eq!(g.secs, 2); crate::model::short_name(&g.file) }).collect()
        };
        assert_eq!(noms(false).len(), 3);
        assert_eq!(noms(true).len(), 4);
        // Le dernier passé ne revient pas aussitôt.
        let last = d.join("b.wav").to_string_lossy().to_string();
        assert!((0..60).all(|_| draw(&f, false, &[last.clone()], &mut rng).unwrap().file != last));
        assert!(draw("", true, &[], &mut rng).is_none() && draw("sous", true, &[], &mut rng).is_none());
        assert!(draw(&d.join("absent").to_string_lossy(), true, &[], &mut rng).is_none());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn choisi_et_affiche_d_avance() {
        let d = dossier("avance");
        let mut db = Database::default();
        let mut p = Picker::default();
        db.queue = vec![action(1, &d, false), PlaylistItem { title: "Mon titre".into(), ..action(2, &d, false) }];
        attendre(&mut p, &mut db);
        let choix = |i: &PlaylistItem| picks(i).next().unwrap().to_string();
        let (a, b) = (choix(&db.queue[0]), choix(&db.queue[1]));
        assert_ne!(a, b, "deux actions du même dossier ne prennent pas le même fichier");
        assert!(db.queue[0].title.contains(&crate::model::short_name(&a)) && db.queue[0].properties().contains(&crate::model::short_name(&a)));
        assert_eq!(db.queue[1].title, "Mon titre");
        assert_eq!(crate::app::waits_after(&db.queue[0], 0.0), 2.0, "sa durée compte dans les horaires");
        // Le choix ne bouge plus tant que l'action attend.
        attendre(&mut p, &mut db);
        assert_eq!(choix(&db.queue[0]), a);
        // Une copie refait le sien, et un fichier hors du dossier est refusé.
        let copie = PlaylistItem { uid: 3, ..db.queue[0].clone() };
        assert!(!settled(copie.command.as_ref().unwrap(), 3));
        let c = Command::RandomFile { folder: d.to_string_lossy().into(), sub: true, file: std::env::current_exe().unwrap().to_string_lossy().into(), secs: 1, by: 3 };
        assert!(!settled(&c, 3));
        // Supprimé du disque avant son passage : un autre le remplace.
        std::fs::remove_file(&a).unwrap();
        let mut it = db.queue[0].clone();
        p.settle(&db, &mut it);
        assert!(choix(&it) != a && Path::new(&choix(&it)).is_file());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn dossier_vide() {
        let mut db = Database::default();
        let mut p = Picker::default();
        db.queue = vec![action(1, &std::env::temp_dir().join("rtone-nulle-part"), true)];
        attendre(&mut p, &mut db);
        assert_eq!((picks(&db.queue[0]).count(), p.done.len()), (0, 1));
    }

    /// Le fichier suit l'heure de passage prévue, et ce qui manque se voit dans la playlist.
    #[test]
    fn fichier_date() {
        let d = dossier("date");
        let jour = |s: &str| NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap();
        ["top_14h.wav", "top_15h.wav"].iter().for_each(|f| wav(&d.join(f)));
        let what = Dated { path: d.join("top_{HH}h.wav").to_string_lossy().into(), ..Default::default() };
        let c = Command::DatedFile { what: what.clone(), file: String::new(), want: String::new(), secs: 0, by: 0 };
        let mut db = Database::default();
        db.queue = vec![PlaylistItem { uid: 1, kind: ItemKind::Command, title: auto_title(&[c.clone()]), command: Some(c.clone()), on_end: vec![c.clone()], ..Default::default() }];
        let mut p = Picker::default();
        p.times.insert(1, (jour("2099-05-01 14:20"), jour("2099-05-01 15:10")));
        attendre(&mut p, &mut db);
        let noms = |db: &Database| picks(&db.queue[0]).map(crate::model::short_name).collect::<Vec<_>>();
        assert_eq!(noms(&db), ["top_14h", "top_15h"].map(|n| crate::model::short_name(&format!("{n}.wav"))), "au départ, puis à la fin de l'objet");
        assert!(db.queue[0].title.contains("top_14h"));
        // L'horaire glisse : le fichier change, puis manque.
        p.times.insert(1, (jour("2099-05-01 16:00"), jour("2099-05-01 16:00")));
        attendre(&mut p, &mut db);
        assert!(noms(&db).is_empty() && db.queue[0].title.contains("introuvable") && db.queue[0].title.contains("top_16h"), "{}", db.queue[0].title);
        // Un événement proche est préparé d'avance.
        let sod = chrono::Timelike::num_seconds_from_midnight(&crate::ntp::now()) as i64;
        let what = Dated { time: Some(14 * 3600), ..what };
        db.events = vec![crate::model::Event { id: 9, enabled: true, time: ((sod + 60) % 86400) as u32, action: EventAction::DatedFile(what.clone()), ..Default::default() }];
        attendre(&mut p, &mut db);
        assert!(p.ahead().any(|f| f.ends_with("top_14h.wav")));
        assert!(p.dated_now(&db, &what).unwrap().ends_with("top_14h.wav"));
        assert!(p.dated_now(&db, &Dated { time: Some(3600), ..what }).unwrap_err().ends_with("top_01h.wav"));
        // Un fichier d'ailleurs, reçu avec la ligne, n'est jamais ouvert.
        let faux = Command::DatedFile { what: Dated::default(), file: std::env::current_exe().unwrap().to_string_lossy().into(), want: String::new(), secs: 1, by: 2 };
        assert_eq!(picks(&PlaylistItem { uid: 2, command: Some(faux), ..Default::default() }).count(), 0);
        std::fs::remove_dir_all(d).unwrap();
    }
}
