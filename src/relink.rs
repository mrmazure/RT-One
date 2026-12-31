//! Fichiers déplacés : retrouvés en arrière-plan, puis reliés à leur fiche ou à leur ligne de la file.

use crate::app::App;
use crate::files::{Match, Names};
use crate::model::{ItemKind, Song};
use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver};

struct Ask {
    id: u64,
    path: String,
    /// Durée connue du son, 0 sinon.
    secs: f64,
}

/// Fichier qui n'est pas à sa place.
pub struct Answer {
    pub id: u64,
    pub path: String,
    pub found: Option<String>,
    /// Plusieurs sons différents portent ce nom.
    pub several: bool,
}

#[derive(Default)]
pub struct Relink {
    songs: Option<Receiver<Vec<Answer>>>,
    queue: Option<Receiver<Vec<Answer>>>,
}

fn search(asks: Vec<Ask>, index: &[(String, String)]) -> Receiver<Vec<Answer>> {
    let (tx, rx) = channel();
    let files: Vec<String> = index.iter().map(|f| f.1.clone()).collect();
    std::thread::spawn(move || {
        let mut names = Names::default();
        files.into_iter().for_each(|f| names.add(f, 0));
        drop(tx.send(answers(asks, &names)));
    });
    rx
}

fn answers(asks: Vec<Ask>, names: &Names) -> Vec<Answer> {
    asks.into_iter()
        .filter(|a| !crate::files::exists(&a.path))
        .map(|a| {
            let hit = if a.path.trim().is_empty() { Match::None } else { names.find(&a.path, a.secs) };
            let several = hit == Match::Several;
            Answer { id: a.id, path: a.path, found: if let Match::One(p) = hit { Some(p) } else { None }, several }
        })
        .collect()
}

impl Relink {
    /// Vérifie toutes les chansons. Faux si une vérification est déjà en cours.
    pub fn check(&mut self, songs: &[Song], index: &[(String, String)]) -> bool {
        if self.songs.is_some() {
            return false;
        }
        self.songs = Some(search(songs.iter().map(|s| Ask { id: s.id, path: s.path.clone(), secs: s.duration }).collect(), index));
        true
    }
}

impl App {
    /// Nouvel index des dossiers : les lignes de la file dont le fichier a bougé.
    pub fn relink_queue(&mut self, index: &[(String, String)]) {
        let long: HashMap<u64, f64> = self.db.songs.iter().map(|s| (s.id, s.duration)).collect();
        let asks = self.db.queue.iter().filter(|it| it.kind != ItemKind::Stream && !it.path.trim().is_empty());
        let asks: Vec<Ask> = asks.map(|it| Ask { id: it.uid, path: it.path.clone(), secs: it.song_id.and_then(|id| long.get(&id).copied()).unwrap_or(0.0) }).collect();
        if !asks.is_empty() {
            self.relink.queue = Some(search(asks, index));
        }
    }

    pub fn poll_relink(&mut self) {
        if let Some(v) = crate::reply::take(&mut self.relink.queue) {
            for a in v {
                let Some(p) = a.found else { continue };
                for it in self.db.queue.iter_mut().filter(|it| it.uid == a.id && it.path == a.path) {
                    it.path.clone_from(&p);
                }
            }
        }
        if let Some(v) = crate::reply::take(&mut self.relink.songs) {
            self.integrity_done(v);
        }
    }
}
