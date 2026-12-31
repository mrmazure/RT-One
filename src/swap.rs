//! « Remplacer », au clic droit sur une ligne de la playlist à l'antenne ou de l'éditeur : elle est remplacée par
//! un objet du même genre, choisi dans la même liste ou la même fenêtre que pour l'insérer.

use crate::app::{App, View};
use crate::command::Command;
use crate::dialog::dialog;
use crate::editors::right;
use crate::model::*;
use crate::theme::*;
use crate::widgets::{self, Icon};
use crate::windows::{queue_sequence_bounds, CommentEdit};
use egui::vec2;

/// Ligne à remplacer. Elle est suivie par son numéro : la file avance pendant qu'on choisit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Swap {
    pub uid: u64,
    pub to_editor: bool,
}

/// Lignes qui partent avec la ligne `at` : tout le bloc d'une publicité ou d'un agenda, sinon elle seule.
fn range(list: &[PlaylistItem], at: usize, new: &PlaylistItem) -> (usize, usize) {
    let old = &list[at];
    if new.kind == ItemKind::SequenceMarker {
        // Deux fois la même séquence à la suite : seul le bloc cliqué part.
        let (s, e) = queue_sequence_bounds(list, at).unwrap_or((at, at + 1));
        let head = |i: &usize| list[*i].kind == ItemKind::SequenceMarker;
        return ((s..=at).rev().find(head).unwrap_or(s), (at + 1..e).find(head).unwrap_or(e));
    }
    if let (Some(r), Some(Command::News { .. })) = (old.news, &new.command) {
        let same = |i: &&PlaylistItem| i.news.is_some_and(|x| x.block == r.block);
        return (at - list[..at].iter().rev().take_while(same).count(), at + list[at..].iter().take_while(same).count());
    }
    (at, at + 1)
}

/// Met `new` à la place de la ligne `at`. Rend la place du premier.
fn put(list: &mut Vec<PlaylistItem>, at: usize, mut new: Vec<PlaylistItem>) -> usize {
    let (s, e) = range(list, at, &new[0]);
    if let ([one], true) = (&mut new[..], e - s == 1) {
        // Le numéro, les actions et le bloc tiennent à la place dans la playlist.
        let old = &list[s];
        one.uid = old.uid;
        one.keep_actions(old);
        if one.kind != ItemKind::SequenceMarker && old.kind != ItemKind::SequenceMarker {
            one.sequence_id = one.sequence_id.or(old.sequence_id);
        }
        one.from_template = old.from_template;
    }
    list.splice(s..e, new);
    s
}

/// Ligne de playlist pour un fichier choisi sur le disque. `len` si sa durée ne se lit pas.
pub(crate) fn file_item(kind: ItemKind, p: &std::path::Path, len: f64) -> PlaylistItem {
    let path = p.to_string_lossy().to_string();
    let end = crate::audio::quick_duration(&path).unwrap_or(len);
    PlaylistItem { kind, title: short_name(&path), path, marks: Marks { end, ..Default::default() }, ..Default::default() }
}

impl App {
    /// « Remplacer » est-il interdit ? Playlist bloquée, ou publicité protégée.
    pub(crate) fn swap_locked(&self, at: usize, to_editor: bool) -> bool {
        !to_editor && (self.engine.block || (self.db.settings.ads_lock_delete && crate::windows::is_ad_queue_item(&self.db.queue, at)))
    }

    /// Ouvre de quoi remplacer la ligne `at` par un objet du même genre.
    pub(crate) fn swap_at(&mut self, at: usize, to_editor: bool) {
        let list = if to_editor { &self.w.ple.edit.items } else { &self.db.queue };
        let Some(it) = list.get(at).cloned() else { return };
        if self.swap_locked(at, to_editor) {
            return;
        }
        let whole = !to_editor && self.db.settings.ads_as_block && it.sequence_id.is_some();
        self.w.swap = Some(Swap { uid: it.uid, to_editor });
        if it.news.is_some() || matches!(it.command, Some(Command::News { .. })) {
            self.w.pick_news = Some((at, to_editor));
            return;
        }
        let kind = if whole { ItemKind::SequenceMarker } else { it.kind };
        match kind {
            ItemKind::Song => self.swap_in_view(View::Songs, at, to_editor),
            ItemKind::Jingle => self.swap_in_view(View::Jingles, at, to_editor),
            ItemKind::Stream => self.swap_in_view(View::Streams, at, to_editor),
            ItemKind::File | ItemKind::TimeAnnounce => {
                let mine = self.w.swap.take();
                self.pick(crate::pick::audio(crate::follow::PICK), crate::pick::Kind::File, move |app, mut v| {
                    let Some(p) = v.pop() else { return };
                    let new = file_item(ItemKind::File, &p, 10.0);
                    let other = std::mem::replace(&mut app.w.swap, mine);
                    app.swap_done(vec![new]);
                    app.w.swap = other;
                });
            }
            ItemKind::Overlay => self.w.overlay_at = Some((at, to_editor)),
            ItemKind::Bed => self.w.bed_at = Some((at, to_editor)),
            ItemKind::Delay => self.w.delay = Some((at, to_editor, if it.command.is_some() { 0.0 } else { it.marks.end })),
            ItemKind::Template => self.w.pick_template = Some((at, to_editor)),
            ItemKind::Spot => self.w.pick_spot = Some(String::new()),
            ItemKind::SequenceMarker => {
                self.w.pick_seq = Some((at, to_editor));
                self.w.pick_seq_sel = it.sequence_id;
            }
            ItemKind::Comment => self.w.comment_edit = Some(CommentEdit { at, to_editor, insert: true, text: String::new() }),
            // Ces deux fenêtres savent déjà enregistrer sur la ligne d'où elles viennent.
            ItemKind::VoiceTrack | ItemKind::VoiceIntro | ItemKind::VoiceOutro => {
                self.w.swap = None;
                self.open_voice(at, to_editor, true);
                self.voice_anew();
            }
            ItemKind::Command => {
                self.w.swap = None;
                self.open_actions(at, to_editor);
                self.actions_anew();
            }
        }
    }

    fn swap_in_view(&mut self, v: View, at: usize, to_editor: bool) {
        self.show(v);
        self.w.library_insert_at = Some(at);
        self.w.library_replace = true;
        self.w.insert_to_editor = to_editor;
    }

    /// L'objet est choisi : il prend la place de la ligne. Rend sa position, ou rien si la ligne est partie.
    pub(crate) fn swap_done(&mut self, mut new: Vec<PlaylistItem>) -> Option<usize> {
        let s = self.w.swap.take()?;
        if if s.to_editor { !self.lock_says(self.ple_key()) } else { self.queue_locked() } {
            return None;
        }
        let title = new.first()?.title.clone();
        for it in &mut new {
            if it.uid == 0 {
                it.uid = self.db.new_id();
            }
            self.db.apply_bed_preset(it);
        }
        let list = if s.to_editor { &mut self.w.ple.edit.items } else { &mut self.db.queue };
        let Some(at) = list.iter().position(|i| i.uid == s.uid) else {
            self.status = t!("La ligne à remplacer n'existe plus").into();
            return None;
        };
        let at = put(list, at, new);
        *(if s.to_editor { &mut self.w.ple.sel } else { &mut self.sel }) = Some(at);
        if s.to_editor {
            self.w.ple.sel_set = [at].into();
        }
        self.status = tf!("Remplacé par : {title}");
        Some(at)
    }

    /// Chaque image : la ligne visée a pu avancer ou partir, ou le choix être abandonné.
    pub(crate) fn swap_tick(&mut self) {
        let Some(s) = self.w.swap else { return };
        let w = &self.w;
        let open = w.delay.is_some() || w.pick_seq.is_some() || w.pick_spot.is_some() || w.pick_template.is_some() || w.pick_news.is_some() || w.comment_edit.is_some() || w.bed_at.is_some() || w.overlay_at.is_some();
        if !open && !(w.library_insert_at.is_some() && w.library_replace) {
            self.w.swap = None;
            return;
        }
        let list = if s.to_editor { &w.ple.edit.items } else { &self.db.queue };
        let at = list.iter().position(|i| i.uid == s.uid);
        if self.w.library_insert_at.is_some() {
            if let Some(at) = at {
                self.w.library_insert_at = Some(at);
            }
        }
    }

    /// Titre d'une fenêtre d'insertion, qui sert aussi à remplacer.
    pub(crate) fn put_title(&self, insert: &'static str) -> &'static str {
        if self.w.swap.is_some() { t!("Remplacer") } else { insert }
    }

    /// L'objet choisi dans une fenêtre : à la place de la ligne visée, sinon inséré.
    pub(crate) fn put_item(&mut self, at: usize, to_editor: bool, item: PlaylistItem) {
        if self.w.swap.is_some() {
            self.swap_done(vec![item]);
            return;
        }
        let before = std::mem::replace(&mut self.w.insert_to_editor, to_editor);
        self.insert_item(at, item);
        self.w.insert_to_editor = before;
    }

    /// Verbe des fenêtres d'insertion, qui servent aussi à remplacer.
    pub(crate) fn put_label(&self) -> &'static str {
        if self.w.swap.is_some() { t!("Remplacer") } else { t!("Insérer") }
    }

    /// Choix d'un autre spot, à la place de celui d'une séquence.
    pub(crate) fn pick_spot_window(&mut self, ctx: &egui::Context) {
        let Some(mut find) = self.w.pick_spot.take() else { return };
        let (mut open, mut cancel, mut chosen) = (true, false, None);
        dialog(t!("Remplacer la publicité"), vec2(520.0, 460.0)).id(egui::Id::new("pick_spot_dlg")).open(&mut open).show(ctx, |ui| {
            ui.set_width(488.0);
            field(ui, &mut find, 470.0, t!("Rechercher..."), false);
            ui.add_space(6.0);
            let q = crate::story::query(&find);
            let mut rows: Vec<(String, &Spot)> = self.db.spots.iter().map(|s| (self.db.client_name(s.client_id), s)).filter(|(c, s)| q.is_empty() || crate::width::fold(&format!("{c} {}", s.title)).contains(&q)).collect();
            rows.sort_by_key(|(c, s)| (c.to_lowercase(), s.title.to_lowercase()));
            egui::ScrollArea::vertical().id_salt("pick_spot_scroll").auto_shrink([false, false]).max_height(320.0).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 3.0;
                if rows.is_empty() {
                    note(ui, t!("Aucun résultat."));
                }
                for (client, s) in rows {
                    if widgets::list_row(ui, ui.id().with(("pspot", s.id)), false, Some((widgets::glyph(Icon::Spot), WARN())), ("", &s.title), &client, &dur(s.length())).clicked() {
                        chosen = Some(s.clone());
                    }
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| right(ui, |ui| cancel = btn(ui, Look::Neutral, t!("Annuler"), vec2(100.0, 32.0), true).clicked()));
        });
        if let Some(s) = chosen {
            let new = crate::engine::spot_item(&self.db, &s);
            self.swap_done(vec![new]);
        } else if open && !cancel {
            self.w.pick_spot = Some(find);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::news::NewsRef;

    fn row(uid: u64, kind: ItemKind) -> PlaylistItem {
        PlaylistItem { uid, kind, title: format!("L{uid}"), ..Default::default() }
    }

    fn uids(l: &[PlaylistItem]) -> Vec<u64> {
        l.iter().map(|i| i.uid).collect()
    }

    #[test]
    fn la_place_garde_ses_actions() {
        let mut l = vec![row(1, ItemKind::Song), PlaylistItem { on_end: vec![Command::StopBed], sequence_id: Some(4), from_template: Some(8), ..row(2, ItemKind::File) }, row(3, ItemKind::Song)];
        assert_eq!(put(&mut l, 1, vec![PlaylistItem { path: "b.mp3".into(), ..row(50, ItemKind::File) }]), 1);
        assert_eq!(uids(&l), [1, 2, 3]);
        assert_eq!((l[1].path.as_str(), l[1].on_end.len(), l[1].sequence_id, l[1].from_template), ("b.mp3", 1, Some(4), Some(8)));
    }

    /// À l'antenne, une séquence s'étale sur plusieurs lignes : elle part en entier, même cliquée au milieu.
    #[test]
    fn un_bloc_part_en_entier() {
        let ad = |uid, kind| PlaylistItem { sequence_id: Some(7), ..row(uid, kind) };
        let block = |a: u64| vec![ad(a, ItemKind::SequenceMarker), ad(a + 1, ItemKind::Spot), ad(a + 2, ItemKind::Jingle)];
        let new = || vec![PlaylistItem { sequence_id: Some(9), ..row(90, ItemKind::SequenceMarker) }, PlaylistItem { sequence_id: Some(9), ..row(91, ItemKind::Spot) }];
        // Deux fois la même séquence à la suite : un seul bloc part.
        let whole = || [vec![row(1, ItemKind::Song)], block(10), block(20), vec![row(2, ItemKind::Song)]].concat();
        for at in [1, 2, 3] {
            let mut l = whole();
            assert_eq!(put(&mut l, at, new()), 1);
            assert_eq!(uids(&l), [1, 90, 91, 20, 21, 22, 2]);
        }
        let mut l = whole();
        put(&mut l, 5, new());
        assert_eq!(uids(&l), [1, 10, 11, 12, 90, 91, 2]);

        let info = |uid, block| PlaylistItem { news: Some(NewsRef { news: 1, block, story: uid, gap: false }), ..row(uid, ItemKind::File) };
        let mut l = vec![info(1, 5), info(2, 6), info(3, 6), info(4, 7)];
        put(&mut l, 2, vec![PlaylistItem { command: Some(Command::News { id: 2, name: "Flash".into(), secs: 0 }), ..row(60, ItemKind::Command) }]);
        assert_eq!(uids(&l), [1, 60, 4]);
    }
}
