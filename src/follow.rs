//! La file d'antenne avance toute seule. Ce que l'animateur a choisi suit son objet, et non son rang.

use crate::app::App;
use std::collections::HashMap;

/// Clé des choix confiés à `App::pick`.
pub(crate) const PICK: &str = "app";

/// Ce que sont devenus les rangs d'avant.
struct Moved {
    old: Vec<u64>,
    now: HashMap<u64, usize>,
    len: usize,
}

impl Moved {
    fn new(old: Vec<u64>, now: &[u64]) -> Self {
        Moved { old, now: now.iter().enumerate().rev().map(|(i, u)| (*u, i)).collect(), len: now.len() }
    }

    /// Le même objet, ou rien s'il a quitté la file.
    fn same(&self, i: usize) -> Option<usize> {
        self.now.get(self.old.get(i)?).copied()
    }

    /// Une place entre deux objets : devant celui qui s'y trouvait, sinon devant le premier qui le suivait encore.
    fn place(&self, i: usize) -> usize {
        (i..self.old.len()).find_map(|k| self.same(k)).unwrap_or(self.len)
    }
}

/// Endroit où insérer, gardé pendant qu'on choisit un fichier : la playlist a pu bouger entre-temps.
pub(crate) struct Spot {
    at: usize,
    old: Vec<u64>,
    to_editor: bool,
    /// Playlist ouverte dans l'éditeur.
    sheet: Option<u64>,
    /// Habillage : partie visée et numéro de l'habillage.
    slot: Option<u8>,
    pack: Option<u64>,
}

impl App {
    pub(crate) fn spot(&self, at: usize, to_editor: bool) -> Spot {
        let list = if to_editor { &self.w.ple.edit.items } else { &self.db.queue };
        Spot { at, old: list.iter().map(|i| i.uid).collect(), to_editor, sheet: self.w.ple.editing_id, slot: self.w.insert_ad_slot, pack: self.w.spot.sel_packaging }
    }

    /// Insère à l'endroit retenu, ou dit pourquoi ce n'est plus possible.
    pub(crate) fn insert_spot(&mut self, s: &Spot, items: Vec<crate::model::PlaylistItem>) {
        if (s.slot.is_some() && s.pack != self.w.spot.sel_packaging) || (s.slot.is_none() && s.to_editor && s.sheet != self.w.ple.editing_id) {
            self.status = t!("La liste ouverte a changé entre-temps : rien n'a été ajouté").into();
            return;
        }
        let at = if s.slot.is_some() {
            s.at
        } else {
            let list = if s.to_editor { &self.w.ple.edit.items } else { &self.db.queue };
            let now: Vec<u64> = list.iter().map(|i| i.uid).collect();
            Moved::new(s.old.clone(), &now).place(s.at)
        };
        let before = (self.w.insert_to_editor, self.w.insert_ad_slot);
        for (k, it) in items.into_iter().enumerate() {
            (self.w.insert_to_editor, self.w.insert_ad_slot) = (s.to_editor, s.slot);
            self.insert_item(at + k, it);
        }
        (self.w.insert_to_editor, self.w.insert_ad_slot) = before;
    }

    /// Ouvre une fenêtre de choix ; `then` reçoit la réponse, vide si rien n'est choisi. L'antenne n'attend pas.
    pub(crate) fn pick(&mut self, ask: crate::pick::Ask, kind: crate::pick::Kind, then: impl FnOnce(&mut App, Vec<std::path::PathBuf>) + 'static) {
        if ask.start(kind) {
            self.picked = Some(Box::new(then));
        }
    }

    pub(crate) fn pick_tick(&mut self) {
        if let Some(v) = crate::pick::answer(PICK) {
            if let Some(then) = self.picked.take() {
                then(self, v);
            }
        }
        if let Some(t) = crate::pick::said() {
            self.status = t;
        }
    }

    fn queue_uids(&self) -> Vec<u64> {
        self.db.queue.iter().map(|i| i.uid).collect()
    }

    /// Après le moteur et les demandes à distance, avant de dessiner l'écran.
    pub(crate) fn follow_queue(&mut self) {
        if self.queue_was.len() == self.db.queue.len() && self.queue_was.iter().zip(&self.db.queue).all(|(u, i)| *u == i.uid) {
            return;
        }
        let now = self.queue_uids();
        let m = Moved::new(std::mem::take(&mut self.queue_was), &now);
        self.sel = self.sel.and_then(|i| m.same(i));
        self.drag_row = self.drag_row.and_then(|i| m.same(i));
        let to_queue = !self.w.insert_to_editor && self.w.insert_ad_slot.is_none();
        let w = &mut self.w;
        w.modify_at = w.modify_at.and_then(|i| m.same(i));
        if to_queue {
            for at in [&mut w.insert_at, &mut w.library_insert_at].into_iter().flatten() {
                *at = m.place(*at);
            }
        }
        for (at, _) in [&mut w.overlay_at, &mut w.bed_at, &mut w.pick_seq, &mut w.pick_template, &mut w.pick_event, &mut w.pick_news].into_iter().flatten().filter(|x| !x.1) {
            *at = m.place(*at);
        }
        for (at, _, _) in [&mut w.rand_song, &mut w.rand_jingle].into_iter().flatten().filter(|x| !x.1) {
            *at = m.place(*at);
        }
        if let Some((at, false, _)) = &mut w.delay {
            *at = m.place(*at);
        }
        if let Some(ed) = w.comment_edit.as_mut().filter(|e| !e.to_editor) {
            match (ed.insert, m.same(ed.at)) {
                (true, _) => ed.at = m.place(ed.at),
                (false, Some(i)) => ed.at = i,
                (false, None) => w.comment_edit = None,
            }
        }
        if let Some((at, false)) = w.voice.as_mut().map(|v| v.spot()) {
            *at = m.place(*at);
        }
        if let Some((at, false)) = w.actions.as_mut().map(|a| a.spot()) {
            *at = m.place(*at);
        }
        if let Some((at, false)) = w.rec_mix.as_mut().map(|r| r.spot()) {
            *at = m.place(*at);
        }
        if let Some(mix) = w.mix_editor.as_mut().filter(|x| !x.to_editor) {
            mix.at = m.place(mix.at);
        }
    }

    /// Une fois l'écran dessiné : les rangs retenus valent pour cette file-là.
    pub(crate) fn note_queue(&mut self) {
        self.queue_was.clear();
        self.queue_was.extend(self.db.queue.iter().map(|i| i.uid));
    }
}

#[cfg(test)]
mod tests {
    use super::Moved;

    #[test]
    fn le_choix_suit_son_objet() {
        // L'objet 1 passe à l'antenne, une pub (9) arrive en tête.
        let m = Moved::new(vec![1, 2, 3, 4], &[9, 2, 3, 4]);
        assert_eq!((m.same(0), m.same(2)), (None, Some(2)));
        let m = Moved::new(vec![1, 2, 3, 4], &[2, 3, 4]);
        assert_eq!((m.same(2), m.same(0)), (Some(1), None));
        // Insérer devant l'objet qui vient de partir : devant le suivant. Tout au bout : au bout.
        assert_eq!((m.place(0), m.place(2), m.place(4)), (0, 1, 3));
        // File remplacée en entier.
        let m = Moved::new(vec![1, 2], &[7, 8, 9]);
        assert_eq!((m.same(1), m.place(0)), (None, 3));
    }
}
