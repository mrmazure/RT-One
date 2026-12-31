//! Refrain d'une chanson, passé seul : un extrait à placer avant elle, ou la chanson elle-même découpée.
//!
//! C'est un simple fichier, sans lien avec la fiche : quelques secondes ne comptent pas comme une diffusion, ni pour la
//! rotation, ni pour les relevés, et ses points ne vont jamais dans la fiche.

use crate::app::App;
use crate::model::{same_path, Database, ItemKind, Marks, PlaylistItem};
use crate::theme::names;

/// Durée d'un refrain dont seul le début est placé.
const SHORT: f64 = 5.0;
/// Il s'éteint juste après sa fin : sans fondu, la chanson continuerait sous la suite.
pub(crate) const FADE: f64 = 1.0;

/// Début et fin du refrain dans un fichier de `len` secondes (zéro : longueur inconnue). `None` : pas de point de refrain.
fn span(m: &Marks, len: f64) -> Option<(f64, f64)> {
    let (a, b) = (m.refrain_in.max(0.0), m.refrain_out);
    let b = match b > a {
        true => b,
        false if a > 0.0 => a + SHORT,
        false => return None,
    };
    let b = if len > 0.0 { b.min(len) } else { b };
    (b - a >= 0.5).then_some((a, b))
}

/// Cette ligne peut-elle avoir un refrain ? Un extrait n'en a pas d'autre.
pub fn may_have(it: &PlaylistItem) -> bool {
    matches!(it.kind, ItemKind::Song | ItemKind::File) && !it.refrain && !it.undecided() && !it.path.trim().is_empty()
}

/// Refrain de la chanson de cette ligne, d'après sa fiche.
pub fn of(db: &Database, it: &PlaylistItem) -> Option<(f64, f64)> {
    if !may_have(it) {
        return None;
    }
    let sheet = match it.song_id {
        Some(id) => db.song(id),
        None => db.songs.iter().find(|s| same_path(&s.path, &it.path)),
    };
    sheet.map_or_else(|| span(&it.marks, 0.0), |s| span(&s.marks, s.duration))
}

/// Ligne à placer avant `it` pour en annoncer le refrain.
pub fn before(it: &PlaylistItem, at: (f64, f64)) -> PlaylistItem {
    let mut new = PlaylistItem { title: it.title.clone(), path: it.path.clone(), volume: it.volume, lufs: it.lufs, peak: it.peak, ..Default::default() };
    new.to_refrain(at);
    // Devant un objet verrouillé en tête, il y reste avec lui.
    new.lock_first = it.lock_first;
    new
}

impl PlaylistItem {
    /// La ligne ne passe plus que son refrain ; elle garde sa place et ses actions.
    pub fn to_refrain(&mut self, (start, end): (f64, f64)) {
        let (artist, title) = names(&self.title);
        let name = if artist.is_empty() { title } else { format!("{artist} - {title}") };
        self.title = tf!("REFRAIN : {name}");
        if self.rule.take().is_some() {
            self.note.clear();
        }
        self.kind = ItemKind::File;
        self.song_id = None;
        self.refrain = true;
        self.speed = 1.0;
        self.marks = Marks { start, end, ..Default::default() };
        self.fade_out = FADE;
        self.points = crate::automix::Points::Done;
    }
}

impl App {
    /// Place le refrain de la ligne `at` juste avant elle.
    pub(crate) fn add_refrain(&mut self, at: usize, to_editor: bool) {
        let list = if to_editor { &self.w.ple.edit.items } else { &self.db.queue };
        let Some(mut new) = list.get(at).and_then(|it| Some(before(it, of(&self.db, it)?))) else { return };
        if !self.lock_says(self.target_key(to_editor)) || (!to_editor && self.queue_locked()) {
            return;
        }
        new.uid = self.db.new_id();
        self.status = tf!("Ajouté avant la chanson : {}", new.title);
        if to_editor {
            let ple = &mut self.w.ple;
            ple.edit.items.insert(at, new);
            (ple.sel, ple.last_sel) = (Some(at), Some(at));
            ple.sel_set.clear();
            ple.sel_set.insert(at);
        } else {
            self.put_in_queue(at, new);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Song;

    fn base(refrain_in: f64, refrain_out: f64) -> (Database, PlaylistItem) {
        let marks = Marks { start: 1.0, intro: 9.0, refrain_in, refrain_out, outro: 80.0, end: 100.0, fade_in: 0.0 };
        let s = Song { id: 7, artist: "Abba".into(), title: "Waterloo".into(), year: 0, path: "C:/a.mp3".into(), duration: 104.0, marks, fade_out: 6.0, ..Default::default() };
        let mut db = Database::default();
        db.songs = vec![s.clone()];
        (db, PlaylistItem::from_song(&s, 1))
    }

    #[test]
    fn bornes_du_refrain() {
        let at = |a, b| {
            let (db, it) = base(a, b);
            of(&db, &it)
        };
        assert_eq!(at(40.0, 60.0), Some((40.0, 60.0)));
        assert_eq!(at(0.0, 20.0), Some((0.0, 20.0)), "la chanson commence par lui");
        assert_eq!((at(40.0, 0.0), at(102.0, 0.0)), (Some((40.0, 45.0)), Some((102.0, 104.0))), "début seul");
        assert_eq!((at(0.0, 0.0), at(103.9, 0.0)), (None, None));
        // Un créneau pas encore élaboré, une voix ou un extrait n'en ont pas.
        let (db, it) = base(40.0, 60.0);
        assert_eq!(of(&db, &PlaylistItem::random_song(Default::default())), None);
        assert_eq!(of(&db, &PlaylistItem { kind: ItemKind::VoiceTrack, ..it.clone() }), None);
        assert_eq!(of(&db, &before(&it, (40.0, 60.0))), None);
        // Points placés dans la fiche après l'ajout à la playlist, et fichier sans lien avec elle.
        let old = PlaylistItem { marks: Marks { end: 100.0, ..Default::default() }, ..it.clone() };
        assert_eq!(of(&db, &old), Some((40.0, 60.0)));
        assert_eq!(of(&db, &PlaylistItem { kind: ItemKind::File, song_id: None, ..old }), Some((40.0, 60.0)));
    }

    #[test]
    fn un_extrait_ne_touche_pas_a_la_chanson() {
        let (mut db, it) = base(40.0, 60.0);
        let new = PlaylistItem { uid: 2, ..before(&it, of(&db, &it).unwrap()) };
        assert_eq!((new.title.as_str(), new.song_id, new.kind), ("REFRAIN : Abba - Waterloo", None, ItemKind::File));
        assert_eq!(names(&new.title), (String::new(), "REFRAIN : Abba - Waterloo".into()));
        assert_eq!((new.marks.start, new.marks.end, new.fade_out), (40.0, 60.0, FADE));
        // Ses points ne sont pas retenus pour le fichier, et un réglage de la chanson ne les change pas.
        db.learn_points(&[], std::slice::from_ref(&new));
        assert!(db.bed_presets.is_empty());
        let mut l = [new.clone()];
        crate::model::adopt_points(l.iter_mut(), &new.path, &new.marks, &Marks { end: 90.0, ..Default::default() }, 3.0);
        assert_eq!(l[0], new);
        // Relu tel quel ; une ligne ordinaire ne dit rien du refrain.
        let json = serde_json::to_string(&new).unwrap();
        assert_eq!(serde_json::from_str::<PlaylistItem>(&json).unwrap(), new);
        assert!(!serde_json::to_string(&it).unwrap().contains("\"refrain\""));
    }
}
