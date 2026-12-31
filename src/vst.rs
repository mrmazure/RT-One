//! Hôte VST3, sous Windows et macOS, réservé à deux plugins : master_me et Stereo Tool.
//!
//! Un plugin n'est chargé qu'après `authorize` : le charger exécute déjà son code. L'identité est
//! lue dans le fichier, sans le lancer (voir `is_master_me` et `sys::is_stereo_tool`).
//!
//! Tous les plugins vivent dans une seule tâche : création, réglages, fenêtres et destruction, comme
//! ils l'exigent. Sous Windows c'est « vst-host » ; macOS impose la tâche principale, celle de
//! l'interface. Seul le calcul du son se fait dans la tâche audio de chaque sortie.
//!
//! Une seule instance traite le son du bus webcast, et la fenêtre de configuration est la sienne.
//! La fenêtre d'un plugin non actif ouvre une instance à part, nourrie par le même son sans être
//! diffusée. Les réglages sont enregistrés par plugin.

use std::sync::{Arc, Mutex};

/// Message (réussite, texte) affiché sous un plugin ; `None` tant que l'hôte travaille.
pub type VstMsg = Arc<Mutex<Option<(bool, String)>>>;

/// Les seuls plugins acceptés.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plugin {
    MasterMe,
    StereoTool,
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
#[path = "vst_host.rs"]
mod imp;

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
mod imp {
    use super::*;
    use std::sync::mpsc::{channel, Receiver};

    const NO: &str = k!("Les plugins VST sont pris en charge sous Windows et macOS seulement.");

    pub struct Processor {
        pub name: String,
    }
    impl Processor {
        pub fn process_i16(&self, _samples: &mut [i16], _channels: u16) {}
        pub fn watched(&self) -> bool {
            false
        }
    }
    pub fn load(_plugin: Plugin, _path: &str, _rate: u32) -> Receiver<Result<Processor, String>> {
        let (tx, rx) = channel();
        let _ = tx.send(Err(crate::i18n::tr(NO).into()));
        rx
    }
    pub fn open_editor(_plugin: Plugin, _path: &str, _feed: Option<crate::bus::Feed>) -> VstMsg {
        Arc::new(Mutex::new(Some((false, crate::i18n::tr(NO).into()))))
    }
    pub fn check(plugin: Plugin, path: &str) -> VstMsg {
        open_editor(plugin, path, None)
    }
    pub fn pick(_key: &str, _go: bool) -> Option<std::path::PathBuf> {
        None
    }
    pub fn shutdown() {}
}

pub use imp::{check, load, open_editor, pick, shutdown, Processor};
