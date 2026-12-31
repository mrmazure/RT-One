//! Envoi d'une sélection vers la playlist, commun aux Chansons et aux Jingles / Habillage :
//! mêmes boutons, même menu et même effet, à l'antenne ou dans la playlist en cours d'édition.

use crate::app::{App, View};
use crate::editors::action;
use crate::lock::Key;
use crate::model::{ItemKind, Jingle, PlaylistItem};
use crate::theme::*;
use crate::widgets::{menu_row, tinted, Icon};
use egui::{vec2, Ui};

/// Ce qui est demandé pour la sélection.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Send {
    /// À la fin de la playlist.
    Append,
    /// À la position choisie.
    Insert,
}

pub fn jingle_item(j: &Jingle, uid: u64) -> PlaylistItem {
    PlaylistItem {
        uid,
        kind: ItemKind::Jingle,
        title: j.title.clone(),
        path: j.path.clone(),
        marks: j.marks.clone(),
        fade_out: j.fade_out,
        volume: j.volume,
        note: j.group.clone(),
        lufs: j.lufs,
        peak: j.peak,
        ..Default::default()
    }
}

/// Place les objets dans l'ordre à partir de `at` (ou à la fin). Renvoie la position qui suit.
fn place(list: &mut Vec<PlaylistItem>, at: Option<usize>, items: Vec<PlaylistItem>) -> usize {
    let at = at.unwrap_or(list.len()).min(list.len());
    let next = at + items.len();
    list.splice(at..at, items);
    next
}

/// Les identifiants choisis, dans l'ordre affiché, puis ceux que le filtre masque.
pub fn in_order(shown: &[u64], all: impl Iterator<Item = u64>, selected: impl Fn(u64) -> bool) -> Vec<u64> {
    let mut out: Vec<u64> = shown.iter().copied().filter(|id| selected(*id)).collect();
    let seen: std::collections::HashSet<u64> = out.iter().copied().collect();
    out.extend(all.filter(|id| selected(*id) && !seen.contains(id)));
    out
}

/// Les deux mêmes choix au clic droit.
pub fn send_menu(ui: &mut Ui, count: usize, can: Key) -> Option<Send> {
    let sfx = if count > 1 { format!(" ({count})") } else { String::new() };
    let mut out = None;
    if menu_row(ui, (G_APPEND, TEXT()), &tf!("Ajouter à la playlist (bas){sfx}"), can) {
        out = Some(Send::Append);
    }
    if menu_row(ui, tinted(Icon::Insert), &tf!("Insérer{sfx}"), can) {
        out = Some(Send::Insert);
    }
    if out.is_some() {
        ui.close_menu();
    }
    out
}

impl App {
    /// Vrai si l'envoi va dans la playlist en cours d'édition, faux s'il va à l'antenne.
    pub(crate) fn sends_to_editor(&self) -> bool {
        self.w.insert_ad_slot.is_none() && (self.w.insert_to_editor || self.back == View::Playlists)
    }

    /// Permission de changer la liste visée : un habillage, la playlist de l'éditeur, ou la file d'antenne, jamais protégée.
    pub(crate) fn target_key(&self, to_editor: bool) -> Key {
        if self.w.insert_ad_slot.is_some() {
            self.pack_key()
        } else if to_editor {
            self.ple_key()
        } else {
            Key(true)
        }
    }

    pub(crate) fn send_key(&self) -> Key {
        self.target_key(self.sends_to_editor())
    }

    fn ad_slot_label(slot: u8) -> &'static str {
        match slot {
            0 => t!("l'habillage avant les pubs"),
            1 => t!("l'habillage entre chaque pub"),
            _ => t!("l'habillage après les pubs"),
        }
    }

    fn target_label(&self) -> String {
        if let Some(slot) = self.w.insert_ad_slot {
            if self.dresses_news() { t!("l'habillage de l'agenda") } else { Self::ad_slot_label(slot) }.into()
        } else if self.sends_to_editor() {
            format!("« {} »", self.w.ple.edit.title)
        } else {
            t!("la playlist à l'antenne").into()
        }
    }

    pub(crate) fn insert_pos(&self) -> usize {
        if let Some(slot) = self.w.insert_ad_slot {
            let pkg = self.db.packaging_by_id(self.w.spot.sel_packaging);
            let n = match slot {
                0 => pkg.before.len(),
                1 => pkg.between.len(),
                _ => pkg.after.len(),
            };
            self.w.library_insert_at.unwrap_or(n).min(n)
        } else if self.sends_to_editor() {
            let n = self.w.ple.edit.items.len();
            self.w.library_insert_at.or(self.w.ple.sel).unwrap_or(n).min(n)
        } else {
            self.w.library_insert_at.or(self.sel).unwrap_or(0).min(self.db.queue.len())
        }
    }

    pub fn send_buttons(&mut self, ui: &mut Ui, count: usize) -> Option<Send> {
        let mut out = None;
        let target = self.target_label();
        let can = self.send_key();
        let append_label = if self.w.insert_ad_slot.is_some() {
            tf!("{G_APPEND}  Ajouter à l'habillage")
        } else {
            tf!("{G_APPEND}  Ajouter à la playlist (bas)")
        };
        if btn(ui, Look::Primary, &append_label, vec2(0.0, 34.0), can.when(count > 0))
            .on_hover_text(tf!("À la fin de {target}"))
            .clicked()
        {
            out = Some(Send::Append);
        }
        let at = self.insert_pos() + 1;
        let (label, tip) = if self.w.library_replace {
            (t!("Remplacer"), tf!("Remplacer la position {at} de {target}"))
        } else {
            (t!("Insérer"), tf!("À la position {at} de {target}"))
        };
        if btn(ui, Look::Neutral, &format!("{G_INSERT}  {label}"), vec2(0.0, 34.0), can.when(count > 0)).on_hover_text(tip).clicked() {
            out = Some(Send::Insert);
        }
        out
    }

    /// Boutons de droite de la première ligne : fermer, et fermer après une sélection.
    /// À appeler dans une disposition de droite à gauche ; vrai si « Fermer » est cliqué.
    pub fn close_controls(ui: &mut Ui, close_after: &mut bool) -> bool {
        let close = action(ui, Look::Neutral, G_X, t!("Fermer"), true);
        check(ui, close_after, t!("Fermer après une sélection"));
        close
    }

    /// Double-clic : à la position demandée par « Insérer » ou « Remplacer », sinon à la fin.
    pub fn double_click_send(&self) -> Send {
        if self.w.library_insert_at.is_some() { Send::Insert } else { Send::Append }
    }

    /// Rappel pendant le choix de ce qui remplace une ligne.
    pub fn swap_note(&self, ui: &mut Ui, at: usize) {
        small_label(ui, &tf!("{G_INSERT}  Double-cliquez sur ce qui remplacera la ligne {}.", at + 1));
    }

    /// Rappel pendant le choix d'une superposition.
    pub fn over_note(&self, ui: &mut Ui, at: usize) {
        small_label(ui, &tf!("{G_INSERT}  Superposition : double-cliquez sur ce qui passera sur le fond sonore, à la position {}.", at + 1));
    }

    /// Rappel pendant le choix d'un fond sonore.
    pub fn bed_note(&self, ui: &mut Ui, at: usize) {
        small_label(ui, &tf!("{G_INSERT}  Fond sonore : double-cliquez sur ce qui servira de fond sonore, à la position {}.", at + 1));
    }

    pub fn send_items(&mut self, mut items: Vec<PlaylistItem>, how: Send, close_after: bool) {
        // Un double-clic arrive ici sans passer par les boutons.
        if !self.lock_says(self.send_key()) {
            return;
        }
        let n = items.len();
        if self.w.library_bed {
            items.iter_mut().for_each(|i| {
                i.kind = ItemKind::Bed;
                i.over_bed = false;
            });
        } else if self.w.library_over {
            items.iter_mut().for_each(|i| i.over_bed = true);
        }
        let Some(first) = items.first().cloned() else {
            return;
        };
        let ad_slot = self.w.insert_ad_slot;
        let editor = self.sends_to_editor();
        if ad_slot.is_none() && !editor && self.queue_locked() {
            return;
        }
        let target = self.target_label();
        let insert = how == Send::Insert;
        let pos = self.insert_pos();
        let list = if let Some(slot) = ad_slot {
            let pkg = self.db.active_packaging_mut(self.w.spot.sel_packaging);
            match slot {
                0 => &mut pkg.before,
                1 => &mut pkg.between,
                _ => &mut pkg.after,
            }
        } else if editor {
            &mut self.w.ple.edit.items
        } else {
            &mut self.db.queue
        };

        if insert && self.w.library_replace {
            // Un remplacement ne sert qu'une fois : la vue se ferme toujours.
            self.swap_done(vec![first]);
            self.leave_picker(editor);
            return;
        }

        let next = place(list, insert.then_some(pos), items);
        let len = list.len();
        self.status = if n == 1 { tf!("{} : ajouté à {target}", first.title) } else { tf!("{n} objets ajoutés à {target}") };
        if close_after {
            if editor {
                self.w.ple.sel = Some(next - 1);
            }
            self.leave_picker(editor);
        } else if insert {
            // La vue reste ouverte : la prochaine insertion se placera à la suite de celle-ci.
            if self.w.library_insert_at.is_some() {
                self.w.library_insert_at = Some(next);
            } else if ad_slot.is_some() {
                // Habillage : reste sur la liste en cours.
            } else if editor {
                self.w.ple.sel = (next < len).then_some(next);
            } else {
                self.sel = Some(next);
            }
        }
    }

    fn leave_picker(&mut self, editor: bool) {
        self.w.jingle.preview.stop();
        self.w.stream_live = None;
        if editor && self.back != View::Playlists {
            self.show(View::Playlists);
        } else {
            self.close_view();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(ids: &[u64]) -> Vec<PlaylistItem> {
        ids.iter().map(|i| PlaylistItem { uid: *i, ..Default::default() }).collect()
    }
    fn uids(v: &[PlaylistItem]) -> Vec<u64> {
        v.iter().map(|i| i.uid).collect()
    }

    #[test]
    fn placement_dans_l_ordre() {
        let mut l = items(&[1, 2, 3]);
        assert_eq!(place(&mut l, Some(1), items(&[10, 11])), 3);
        assert_eq!(uids(&l), [1, 10, 11, 2, 3]);
        // Une deuxième insertion se place à la suite de la première.
        assert_eq!(place(&mut l, Some(3), items(&[12])), 4);
        assert_eq!(uids(&l), [1, 10, 11, 12, 2, 3]);
        assert_eq!(place(&mut l, None, items(&[20, 21])), 8);
        assert_eq!(uids(&l), [1, 10, 11, 12, 2, 3, 20, 21]);
        // La playlist a pu raccourcir entre-temps.
        assert_eq!(place(&mut l, Some(99), items(&[30])), 9);
        assert_eq!(l.last().unwrap().uid, 30);
    }

    #[test]
    fn selection_dans_l_ordre_affiche() {
        let sel = [2, 5, 7];
        assert_eq!(in_order(&[7, 3, 2], [1, 2, 3, 5, 7].into_iter(), |i| sel.contains(&i)), [7, 2, 5]);
    }
}
