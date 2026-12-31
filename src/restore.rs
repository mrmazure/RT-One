//! Sauvegarde vers un autre PC, et import complet d'une sauvegarde : tout est remplacé, sauf les dossiers et les cartes
//! son de ce PC. RT One se ferme puis se rouvre avec les nouvelles données.

use crate::app::App;
use crate::model::*;
use crate::theme::*;
use crate::windows::right;
use egui::{vec2, RichText, Ui};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};

/// Dans l'archive : les mots de passe, protégés par celui que l'utilisateur a choisi.
pub const SECRETS: &str = "mots-de-passe.json";
/// Au-delà, tous fichiers ensemble, ce n'est pas une sauvegarde de RT One : quelques Ko peuvent en contenir des
/// milliers de fois plus une fois ouverts.
const MAX: u64 = 2 << 30;
/// La base elle-même, qui se lit en mémoire.
const MAX_BASE: u64 = 512 << 20;

static REOPEN: AtomicBool = AtomicBool::new(false);

/// Une fois la fenêtre fermée : rouvre RT One après un import.
pub fn reopen() {
    if REOPEN.load(Ordering::Relaxed) {
        let again = |p| {
            let mut c = std::process::Command::new(p);
            // Lancé avec la session, macOS arrête en même temps que RT One tout ce qui est de son groupe.
            #[cfg(target_os = "macos")]
            std::os::unix::process::CommandExt::process_group(&mut c, 0);
            c.env(crate::alone::AFTER, "1").env_remove("RTONE_GARDE").spawn()
        };
        if let Err(e) = std::env::current_exe().and_then(again) {
            crate::logger::log("ERROR", &format!("Réouverture après l'import : {e}"));
        }
    }
}

/// Contenu d'une archive, vérifié avant de demander quoi que ce soit.
struct Found {
    path: PathBuf,
    db: Database,
    secrets: Option<Vec<u8>>,
    /// Mots de passe que ce PC ne sait pas lire.
    locked: usize,
}

#[derive(Default)]
enum Step {
    #[default]
    Idle,
    /// Mot de passe facultatif de la sauvegarde à faire, écrit deux fois.
    Export(String, String),
    Reading(Receiver<Result<Box<Found>, String>>),
    /// Résumé : mot de passe, et message s'il est faux.
    Ask(Box<Found>, String, bool),
    /// Dernier avertissement.
    Sure(Box<Database>, HashMap<String, String>, PathBuf),
    Writing(Receiver<Result<(), String>>),
    Closing,
    Failed(String),
}

#[derive(Default)]
pub struct Restore(Step);

impl Restore {
    /// Les données importées s'écrivent, ou sont écrites : les anciennes ne doivent plus l'être.
    pub fn writing(&self) -> bool {
        matches!(self.0, Step::Writing(_) | Step::Closing)
    }

    pub fn ask_export(&mut self) {
        self.0 = Step::Export(String::new(), String::new());
    }
}

/// Bas de la page Sauvegarde. `Some(true)` : sauvegarder ailleurs, `Some(false)` : importer.
pub fn buttons(ui: &mut Ui, busy: bool) -> Option<bool> {
    let mut act = None;
    heading(ui, t!("Passer d'un PC à un autre"));
    hint(ui, t!("Sauvegardez dans un fichier zip (clé USB, réseau...), puis importez-le dans RT One sur l'autre PC."));
    ui.horizontal(|ui| {
        if btn(ui, Look::Neutral, &tf!("{G_SAVE}  Sauvegarder dans un fichier..."), vec2(0.0, 34.0), !busy).clicked() {
            act = Some(true);
        }
        if btn(ui, Look::Neutral, &tf!("{G_IMPORT}  Importer une sauvegarde..."), vec2(0.0, 34.0), !busy).clicked() {
            act = Some(false);
        }
    });
    hint(ui, t!("L'import remplace toute la configuration de ce PC. Il garde ses propres dossiers de sauvegarde et d'enregistrement, et ses cartes son. L'ancienne configuration est d'abord archivée dans le dossier ci-dessus."));
    act
}

fn entry(z: &mut zip::ZipArchive<std::fs::File>, name: &str) -> Option<Vec<u8>> {
    let mut b = vec![];
    z.by_name(name).ok()?.take(MAX_BASE + 1).read_to_end(&mut b).ok()?;
    (b.len() as u64 <= MAX_BASE).then_some(b)
}

/// Fichiers de l'archive écrits à côté de leur place. Ils n'y vont que tous ensemble, une fois tous lus : une
/// archive abîmée ou un disque plein ne laissent pas un mélange des deux configurations.
#[derive(Default)]
struct Staged(Vec<(PathBuf, PathBuf)>, u64);

impl Staged {
    fn add(&mut self, z: &mut zip::ZipArchive<std::fs::File>, name: &str, to: PathBuf) -> Result<(), String> {
        let bad = |e: &dyn std::fmt::Display| format!("{name} : {e}");
        if let Some(d) = to.parent() {
            std::fs::create_dir_all(d).map_err(|e| bad(&e))?;
        }
        let new = to.with_file_name(format!("{}.import", to.file_name().unwrap_or_default().to_string_lossy()));
        self.0.push((new.clone(), to));
        let from = z.by_name(name).map_err(|e| bad(&e))?;
        let mut f = std::fs::File::create(&new).map_err(|e| bad(&e))?;
        self.1 += std::io::copy(&mut from.take(MAX.saturating_sub(self.1) + 1), &mut f).map_err(|e| bad(&e))?;
        if self.1 > MAX {
            return Err(t!("Ce fichier n'est pas une sauvegarde de RT One.").into());
        }
        f.sync_all().map_err(|e| bad(&e))
    }

    fn place(mut self) -> Result<(), String> {
        for (new, to) in std::mem::take(&mut self.0) {
            std::fs::rename(&new, &to).map_err(|e| format!("{} : {e}", to.display()))?;
        }
        Ok(())
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        for (new, _) in &self.0 {
            let _ = std::fs::remove_file(new);
        }
    }
}

fn read(path: &Path) -> Result<Found, String> {
    let bad = || t!("Ce fichier n'est pas une sauvegarde de RT One.").to_string();
    let f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut z = zip::ZipArchive::new(f).map_err(|_| bad())?;
    let main = entry(&mut z, "station.json").ok_or_else(bad)?;
    let text = std::str::from_utf8(&main).map_err(|_| bad())?.trim_start_matches('\u{feff}');
    // Chaque champ a une valeur par défaut : n'importe quel JSON donnerait une base vide.
    let v: serde_json::Value = serde_json::from_str(text).map_err(|e| tf!("Sauvegarde abîmée : {e}"))?;
    if !v["settings"].is_object() || !v["songs"].is_array() {
        return Err(bad());
    }
    let db: Database = serde_json::from_value(v).map_err(|e| tf!("Sauvegarde abîmée : {e}"))?;
    let locked = crate::secret::adopt(&mut db.clone(), &HashMap::new()).len();
    Ok(Found { path: path.into(), db, secrets: entry(&mut z, SECRETS), locked })
}

/// Ce que ce PC garde de `now` : ses dossiers, ses cartes son, et ce qui dépend de Windows.
fn keep_local(new: &mut Database, now: &Database, outs: &[String], ins: &[String]) {
    let here = |p: &str| !p.trim().is_empty() && Path::new(p).is_dir();
    // Dossier défini ici, sinon celui de la sauvegarde s'il existe aussi sur ce PC, sinon le dossier par défaut.
    let folder = |new: &mut String, now: &str| {
        if !now.trim().is_empty() || !here(new) {
            *new = now.into();
        }
    };
    folder(&mut new.webcast.logger.folder, &now.webcast.logger.folder);
    let (a, b) = (&mut new.settings, &now.settings);
    folder(&mut a.voice_folder, &b.voice_folder);
    folder(&mut a.remote.voice_upload_dir, &b.remote.voice_upload_dir);
    folder(&mut a.remote.music_upload_dir, &b.remote.music_upload_dir);
    folder(&mut a.remote.ads_upload_dir, &b.remote.ads_upload_dir);
    folder(&mut a.remote.other_upload_dir, &b.remote.other_upload_dir);
    // Un dossier d'enregistrement absent d'ici : celui de la pige.
    for r in new.scheduled_recordings.iter_mut().filter(|r| !here(&r.folder)) {
        r.folder.clear();
    }
    // Un dossier de téléchargement absent d'ici : celui de RT One. Sinon « E:\... » en créerait un faux sur un Mac.
    for d in new.scheduled_downloads.iter_mut().filter(|d| !here(&d.folder)) {
        d.folder.clear();
    }
    // Les dossiers de musique d'ici s'ajoutent : les fichiers rangés ailleurs y sont retrouvés par leur nom.
    for f in b.music_folders.iter().filter(|f| here(f)) {
        if !a.music_folders.iter().any(|x| x.eq_ignore_ascii_case(f)) {
            a.music_folders.push(f.clone());
        }
    }
    let card = |new: &mut String, now: &str, all: &[String]| {
        if !all.iter().any(|d| d == new) {
            *new = now.into();
        }
    };
    card(&mut a.output_device, &b.output_device, outs);
    card(&mut a.preview_device, &b.preview_device, outs);
    card(&mut a.cart_device, &b.cart_device, outs);
    card(&mut a.input_device, &b.input_device, ins);
    card(&mut a.aux_input_device, &b.aux_input_device, ins);
    let w = &mut new.webcast;
    if w.capture_device != crate::bus::INTERNAL && w.capture_device != crate::audio::NONE_DEVICE && !ins.contains(&w.capture_device) {
        w.capture_device.clone_from(&now.webcast.capture_device);
    }
    if !w.monitor_output_device.is_empty() {
        card(&mut w.monitor_output_device, &now.webcast.monitor_output_device, outs);
    }
    if !Path::new(&w.ffmpeg).is_file() {
        w.ffmpeg.clone_from(&now.webcast.ffmpeg);
    }
    a.start_with_os = b.start_with_os;
}

/// Écrit tout. L'ancienne configuration est archivée d'abord : sans elle, rien n'est touché.
fn write(mut db: Database, lost: HashMap<String, String>, zip: &Path, root: &Path, ready: impl FnOnce()) -> Result<(), String> {
    ready();
    let old = crate::backup::run(root, crate::ntp::now().naive_local(), 36_500).map_err(|e| tf!("L'ancienne configuration n'a pas pu être archivée, rien n'a été changé : {e}"))?;
    crate::logger::log("INFO", &format!("Import de {} : ancienne configuration gardée dans {}", zip.display(), old.display()));
    let mut z = std::fs::File::open(zip).map_err(|e| e.to_string()).and_then(|f| zip::ZipArchive::new(f).map_err(|e| e.to_string()))?;
    let named = |z: &zip::ZipArchive<std::fs::File>, dir: &str, ext: &str| -> Vec<String> { z.file_names().filter(|n| n.starts_with(dir) && n.ends_with(ext)).map(String::from).collect() };
    let audience = named(&z, "audience/", ".txt");
    // Une sauvegarde d'avant n'a ni plugins ni anciens passages : ce PC garde alors les siens.
    let plugins = named(&z, "VST/", ".vststate");
    let single: Vec<String> = [crate::backup::AI, crate::backup::OLD_ADS].into_iter().filter(|n| z.file_names().any(|x| x == *n)).map(String::from).collect();
    let mut staged = Staged::default();
    for (dir, names) in [("audience", &audience), ("VST", &plugins), ("", &single)] {
        for n in names {
            // Le nom seul : jamais un chemin qui sortirait du dossier.
            if let Some(file) = Path::new(n).file_name() {
                staged.add(&mut z, n, root.join(dir).join(file))?;
            }
        }
    }
    crate::secret::keep_unread(lost);
    save_on_air(None, &db.queue, ("", None, &[]))?;
    save_db(&mut db)?;
    if !audience.is_empty() {
        // Les relevés d'ici sont dans l'archive : ceux de la sauvegarde prennent leur place.
        for p in std::fs::read_dir(root.join("audience")).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "txt")) {
            let _ = std::fs::remove_file(p);
        }
    }
    staged.place()
}

impl App {
    pub fn pick_restore(&mut self) {
        let ask = crate::pick::new(crate::follow::PICK).add_filter("ZIP", &["zip"]).set_directory(crate::backup::dir());
        self.pick(ask, crate::pick::Kind::File, |app, mut v| {
            let Some(p) = v.pop() else { return };
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || drop(tx.send(read(&p).map(Box::new))));
            app.w.restore.0 = Step::Reading(rx);
        });
    }

    /// Fenêtres de la sauvegarde vers un fichier et de l'import.
    pub fn restore_windows(&mut self, ctx: &egui::Context) {
        let step = std::mem::take(&mut self.w.restore.0);
        self.w.restore.0 = match step {
            Step::Idle => Step::Idle,
            Step::Closing => Step::Closing,
            Step::Export(a, b) => self.export_window(ctx, a, b),
            Step::Reading(rx) => match rx.try_recv() {
                Ok(Ok(f)) => Step::Ask(f, String::new(), false),
                Ok(Err(e)) => Step::Failed(e),
                Err(TryRecvError::Empty) => Step::Reading(rx),
                Err(TryRecvError::Disconnected) => Step::Failed(t!("arrêt inattendu").into()),
            },
            Step::Ask(f, pass, wrong) => self.ask_window(ctx, f, pass, wrong),
            Step::Sure(db, lost, path) => self.sure_window(ctx, db, lost, path),
            Step::Writing(rx) => match rx.try_recv() {
                Ok(Ok(())) => {
                    REOPEN.store(true, Ordering::Relaxed);
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    Step::Closing
                }
                Err(TryRecvError::Empty) => {
                    crate::dialog::dialog(t!("Import en cours"), vec2(420.0, 110.0)).show(ctx, |ui| {
                        note(ui, t!("Les données sont remplacées. RT One va se fermer puis se rouvrir."));
                    });
                    Step::Writing(rx)
                }
                other => {
                    let e = match other {
                        Ok(Err(e)) => e,
                        _ => t!("arrêt inattendu").into(),
                    };
                    crate::logger::log("ERROR", &format!("Import : {e}"));
                    // Ce qui a pu être écrit est remplacé par la configuration encore en mémoire.
                    self.save();
                    Step::Failed(e)
                }
            },
            Step::Failed(e) => {
                let (mut open, mut ok) = (true, false);
                crate::dialog::dialog(t!("Import impossible"), vec2(460.0, 160.0)).open(&mut open).show(ctx, |ui| {
                    ui.colored_label(BAD(), &e);
                    note(ui, t!("Réglages, chansons, playlists et publicités de ce PC sont restés comme avant. Les relevés d'audience, les réglages des plugins VST et les données d'IA peuvent déjà avoir été remplacés."));
                    ui.add_space(12.0);
                    right(ui, |ui| ok = btn(ui, Look::Primary, t!("OK"), vec2(100.0, 34.0), true).clicked());
                });
                if open && !ok { Step::Failed(e) } else { Step::Idle }
            }
        };
    }

    fn export_window(&mut self, ctx: &egui::Context, mut a: String, mut b: String) -> Step {
        let (mut open, mut no, mut go) = (true, false, false);
        crate::dialog::dialog(t!("Sauvegarder dans un fichier"), vec2(480.0, 330.0)).open(&mut open).show(ctx, |ui| {
            ui.set_width(448.0);
            note(ui, t!("Les mots de passe (encodeurs, FTP, comptes RT Link) sont chiffrés et ne se lisent que sur ce PC. Pour les emporter, choisissez un mot de passe : il sera demandé à l'import."));
            ui.add_space(6.0);
            form(ui, t!("Mot de passe de la sauvegarde (facultatif)"), |ui| field(ui, &mut a, 300.0, "", true));
            form(ui, t!("Le même, une deuxième fois"), |ui| field(ui, &mut b, 300.0, "", true));
            if a != b {
                small_label(ui, t!("Les deux ne sont pas encore identiques."));
            } else if a.is_empty() {
                small_label(ui, t!("Sans mot de passe, ils seront à entrer de nouveau sur l'autre PC."));
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                no = btn(ui, Look::Neutral, t!("Annuler"), vec2(110.0, 34.0), true).clicked();
                right(ui, |ui| go = btn(ui, Look::Primary, t!("Choisir l'emplacement..."), vec2(200.0, 34.0), a == b).clicked());
            });
        });
        let name = format!("RT One {}.zip", crate::ntp::now().format("%Y-%m-%d %Hh%M"));
        if let Some(p) = crate::pick::new("export_zip").add_filter("ZIP", &["zip"]).set_file_name(name).save(go) {
            self.save();
            let (saver, db) = (self.saver.clone(), (!a.is_empty()).then(|| self.db.clone()));
            self.backup_manual = true;
            self.backup.export(p, move || db.and_then(|db| crate::secret::pack(&db, &a)), move || saver.wait());
            return Step::Idle;
        }
        if open && !no { Step::Export(a, b) } else { Step::Idle }
    }

    fn ask_window(&mut self, ctx: &egui::Context, f: Box<Found>, mut pass: String, mut wrong: bool) -> Step {
        let (mut open, mut no, mut go) = (true, false, false);
        crate::dialog::dialog(t!("Importer une sauvegarde"), vec2(520.0, 440.0)).open(&mut open).show(ctx, |ui| {
            ui.set_width(488.0);
            heading(ui, &f.path.file_name().unwrap_or_default().to_string_lossy());
            let d = &f.db;
            for (n, what) in [
                (d.songs.len(), t!("chansons")),
                (d.jingles.len(), t!("jingles")),
                (d.playlists.len(), t!("playlists et modèles")),
                (d.spots.len(), t!("publicités")),
                (d.events.len(), t!("événements")),
                (d.webcast.encoders.len(), t!("encodeurs")),
            ] {
                ui.label(RichText::new(format!("{n}  {what}")).font(reg(12.5)).color(SOFT()));
            }
            small_label(ui, &tf!("Station : {}", d.settings.station));
            ui.add_space(6.0);
            note(ui, t!("Ce PC garde ses dossiers (sauvegardes, pige, voix, réception de RT Link) et ses cartes son. Les fichiers audio ne sont pas dans la sauvegarde : ils doivent être copiés à part. S'ils sont rangés ailleurs, ajoutez leur dossier dans les dossiers musicaux : RT One les retrouve par leur nom."));
            if f.secrets.is_some() {
                form(ui, t!("Mot de passe de la sauvegarde"), |ui| {
                    wrong &= !field(ui, &mut pass, 300.0, "", true).changed();
                });
                if wrong {
                    ui.colored_label(BAD(), t!("Ce n'est pas le bon mot de passe."));
                } else {
                    small_label(ui, t!("Vide : les mots de passe seront à entrer de nouveau."));
                }
            } else if f.locked > 0 {
                ui.colored_label(CAUTION(), tf!("{} mot(s) de passe à entrer de nouveau après l'import.", f.locked));
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                no = btn(ui, Look::Neutral, t!("Annuler"), vec2(110.0, 34.0), true).clicked();
                right(ui, |ui| go = btn(ui, Look::Primary, t!("Continuer"), vec2(140.0, 34.0), true).clicked());
            });
        });
        if go {
            let sent = match &f.secrets {
                Some(b) if !pass.is_empty() => crate::secret::unpack(b, &pass),
                _ => Some(HashMap::new()),
            };
            let Some(sent) = sent else { return Step::Ask(f, pass, true) };
            let Found { path, mut db, .. } = *f;
            let lost = crate::secret::adopt(&mut db, &sent);
            return Step::Sure(Box::new(db), lost, path);
        }
        if open && !no { Step::Ask(f, pass, wrong) } else { Step::Idle }
    }

    fn sure_window(&mut self, ctx: &egui::Context, mut db: Box<Database>, lost: HashMap<String, String>, path: PathBuf) -> Step {
        let (mut open, mut no, mut go) = (true, false, false);
        let live = db.webcast.encoders.iter().filter(|e| e.enabled).count();
        crate::dialog::dialog(t!("Écraser toute la configuration ?"), vec2(500.0, 320.0)).open(&mut open).show(ctx, |ui| {
            ui.set_width(468.0);
            ui.label(RichText::new(tf!("{G_WARNING}  Toute l'ancienne configuration de ce PC va être écrasée par la nouvelle.")).font(bold(13.5)).color(BAD()));
            ui.add_space(4.0);
            note(ui, t!("Chansons, jingles, playlists, publicités, événements, agendas, réglages, plugins VST, réponses de l'IA, comptes RT Link et playlist à l'antenne sont remplacés."));
            ui.label(RichText::new(t!("La diffusion s'arrête, puis RT One se ferme et se rouvre.")).font(bold(12.5)).color(TEXT()));
            if live > 0 {
                ui.colored_label(CAUTION(), tf!("{live} encodeur(s) de cette sauvegarde démarrent tout seuls : arrêtez-les d'abord sur l'autre PC, sinon les deux diffuseront en même temps."));
            }
            note(ui, t!("L'ancienne configuration est archivée d'abord : pour y revenir, importez cette archive."));
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                no = btn(ui, Look::Neutral, t!("Annuler"), vec2(110.0, 34.0), true).clicked();
                right(ui, |ui| go = btn(ui, Look::Danger, t!("Tout écraser et importer"), vec2(200.0, 34.0), self.screenshot.is_none() && !self.backup.running()).clicked());
            });
        });
        if go {
            keep_local(&mut db, &self.db, &crate::audio::output_devices(), &[crate::audio::input_devices(), crate::streaming::capture_devices()].concat());
            let saver = self.saver.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || drop(tx.send(write(*db, lost, &path, &data_dir(), move || saver.wait()))));
            return Step::Writing(rx);
        }
        if open && !no { Step::Sure(db, lost, path) } else { Step::Idle }
    }

    /// Exemples pour les captures d'écran.
    pub fn sample_restore(&mut self, name: &str) {
        self.open_config(crate::windows::CfgPage::Sauvegarde);
        let mut db = self.db.clone();
        db.webcast.encoders = vec![crate::streaming::EncoderCfg { enabled: true, ..Default::default() }];
        let path = PathBuf::from("RT One 2026-12-27 18h30.zip");
        self.w.restore.0 = match name {
            "export" => Step::Export(String::new(), String::new()),
            "import1" => Step::Ask(Box::new(Found { path, db, secrets: Some(vec![]), locked: 2 }), String::new(), false),
            _ => Step::Sure(Box::new(db), HashMap::new(), path),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn dossiers_et_cartes_de_ce_pc_gardes() {
        let tmp = std::env::temp_dir().to_string_lossy().to_string();
        let far = "Z:/autre pc/dossier";
        let (mut a, mut b) = (Database::default(), Database::default());
        a.settings.station = "Station A".into();
        (a.webcast.logger.folder, b.webcast.logger.folder) = (far.into(), "D:/Pige B".into());
        (a.settings.voice_folder, b.settings.voice_folder) = (far.into(), String::new());
        a.settings.remote.music_upload_dir = tmp.clone();
        (a.settings.music_folders, b.settings.music_folders) = (vec![far.into()], vec![tmp.clone(), "Y:/absent".into()]);
        a.scheduled_downloads = [far, tmp.as_str()].map(|f| crate::download::ScheduledDownload { folder: f.into(), ..Default::default() }).into();
        a.scheduled_recordings = vec![ScheduledRecording { folder: far.into(), ..Default::default() }];
        (a.settings.output_device, b.settings.output_device) = ("Carte A".into(), "Carte B".into());
        (a.settings.preview_device, b.settings.preview_device) = ("Commune".into(), "Carte B".into());
        keep_local(&mut a, &b, &["Commune".into(), "Carte B".into()], &[]);
        assert_eq!(a.settings.station, "Station A");
        assert_eq!(a.webcast.logger.folder, "D:/Pige B");
        assert_eq!(a.settings.voice_folder, "", "le dossier par défaut d'ici");
        assert_eq!(a.settings.remote.music_upload_dir, tmp, "rien de défini ici, et il existe");
        assert_eq!(a.settings.music_folders, [far.to_string(), tmp.clone()]);
        assert_eq!(a.scheduled_recordings[0].folder, "");
        assert_eq!((a.scheduled_downloads[0].folder.as_str(), &a.scheduled_downloads[1].folder), ("", &tmp));
        assert_eq!((a.settings.output_device.as_str(), a.settings.preview_device.as_str()), ("Carte B", "Commune"));
    }

    #[test]
    fn seule_une_vraie_sauvegarde_est_lue() {
        let d = std::env::temp_dir().join(format!("rtone-import-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let make = |name: &str, files: &[(&str, &str)]| {
            let p = d.join(name);
            let mut z = zip::ZipWriter::new(std::fs::File::create(&p).unwrap());
            for (n, t) in files {
                z.start_file(*n, zip::write::SimpleFileOptions::default()).unwrap();
                z.write_all(t.as_bytes()).unwrap();
            }
            z.finish().unwrap();
            p
        };
        let mut db = Database::default();
        db.settings.station = "Été FM".into();
        let ok = make("ok.zip", &[("station.json", &serde_json::to_string(&db).unwrap()), (SECRETS, "{}")]);
        let f = read(&ok).unwrap();
        assert_eq!((f.db.settings.station.as_str(), f.secrets.is_some(), f.locked), ("Été FM", true, 0));
        for (n, t) in [("vide.zip", "{}"), ("casse.zip", "{\"settings\":"), ("liste.zip", "[]")] {
            assert!(read(&make(n, &[("station.json", t)])).is_err(), "{n}");
        }
        assert!(read(&make("photos.zip", &[("a.jpg", "x")])).is_err());
        std::fs::write(d.join("texte.zip"), "bonjour").unwrap();
        assert!(read(&d.join("texte.zip")).is_err() && read(&d.join("absent.zip")).is_err());
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Aller-retour complet dans un dossier de données d'essai :
    /// APPDATA=<dossier vide> cargo test import_complet -- --ignored
    #[test]
    #[ignore]
    fn import_complet() {
        let root = data_dir();
        assert!(!root.join("station.json").exists(), "à lancer sur un dossier vide");
        // PC A.
        let mut a = Database::default();
        a.settings.station = "PC A".into();
        a.songs = (1..=50).map(|id| Song { id, title: format!("Été {id}"), path: format!("{id}.mp3"), ..Default::default() }).collect();
        a.playlists = vec![SavedPlaylist { id: 7, title: "Matin".into(), ..Default::default() }];
        a.events = vec![Event { id: 9, ..Default::default() }];
        a.ftp.password = "secret-ftp".into();
        // Les dernières fonctions : forçage, publicités multiples, série d'actions, agenda, quotas, demandes à l'IA.
        (a.settings.ads_single, a.settings.force_events, a.settings.force_ads) = (false, false, false);
        a.events[0].action = EventAction::Run(vec![crate::command::Command::StopBed, crate::command::Command::DisableSequences]);
        a.settings.quotas = vec![Default::default()];
        a.settings.ai.prompts = vec![Default::default()];
        a.jingles = vec![Jingle { id: 80, ..Default::default() }];
        let news = a.add_bulletin("Agenda");
        a.bulletins[0].stories.push(crate::news::Story { id: 90, title: "Marché".into(), days: vec![true, false, true, false, true, false, true], shuffle: true, ..Default::default() });
        let whole = |d: &Database| serde_json::to_value((&d.songs, &d.jingles, &d.playlists, &d.events, &d.bulletins, &d.settings.quotas, &d.settings.ai.prompts, d.settings.ads_single, d.settings.force_events, d.settings.force_ads)).unwrap();
        std::fs::create_dir_all(root.join("VST")).unwrap();
        std::fs::write(root.join("VST/son_1.vststate"), "A").unwrap();
        std::fs::write(root.join(crate::backup::AI), "A").unwrap();
        std::fs::write(root.join(crate::backup::OLD_ADS), "A").unwrap();
        save_on_air(None, &[], ("", None, &[])).unwrap();
        save_db(&mut a.clone()).unwrap();
        std::fs::create_dir_all(root.join("audience")).unwrap();
        std::fs::write(root.join("audience/2026-01-01.txt"), "A").unwrap();
        let zip = root.join("a.zip");
        let mut b = crate::backup::Backup::new();
        let c = a.clone();
        b.export(zip.clone(), move || crate::secret::pack(&c, "mdp"), || {});
        while b.poll().is_none() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(b.error.is_empty(), "{}", b.error);
        // PC B, avec autre chose dedans.
        let mut b = Database::default();
        b.settings.station = "PC B".into();
        b.songs = vec![Song { id: 1, title: "B".into(), ..Default::default() }];
        b.playlists = vec![SavedPlaylist { id: 3, title: "Vieille".into(), ..Default::default() }];
        b.webcast.logger.folder = "D:/Pige B".into();
        save_db(&mut b.clone()).unwrap();
        std::fs::remove_file(root.join("audience/2026-01-01.txt")).unwrap();
        std::fs::write(root.join("audience/2026-02-02.txt"), "B").unwrap();
        std::fs::write(root.join("VST/son_1.vststate"), "B").unwrap();
        std::fs::write(root.join(crate::backup::AI), "B").unwrap();
        std::fs::write(root.join(crate::backup::OLD_ADS), "B").unwrap();
        let f = read(&zip).unwrap();
        let mut db = f.db;
        let lost = crate::secret::adopt(&mut db, &crate::secret::unpack(&f.secrets.unwrap(), "mdp").unwrap());
        assert!(lost.is_empty());
        keep_local(&mut db, &b, &[], &[]);
        write(db, lost, &zip, &root, || {}).unwrap();
        // Relu comme au prochain démarrage.
        let got = load_db();
        assert_eq!((got.settings.station.as_str(), got.songs.len(), got.events.len(), got.ftp.password.as_str()), ("PC A", 50, 1, "secret-ftp"));
        assert_eq!((got.playlists.len(), got.playlists[0].title.as_str(), got.webcast.logger.folder.as_str()), (1, "Matin", "D:/Pige B"));
        assert!(root.join("audience/2026-01-01.txt").exists() && !root.join("audience/2026-02-02.txt").exists());
        assert!(whole(&got) == whole(&a) && got.bulletins[0].id == news);
        for n in ["VST/son_1.vststate", crate::backup::AI, crate::backup::OLD_ADS] {
            assert_eq!(std::fs::read_to_string(root.join(n)).unwrap(), "A", "{n}");
        }
        assert!(!root.join("VST/son_1.vststate.import").exists());
        // L'ancienne configuration se réimporte.
        let old = std::fs::read_dir(root.join("data-backup")).unwrap().flatten().next().unwrap().path();
        assert_eq!(read(&old).unwrap().db.settings.station, "PC B");
    }
}
