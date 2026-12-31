//! Voice tracks insérés depuis un fichier : une voix se cale toute seule entre deux chansons.
//!
//! - Entre deux chansons (`VoiceTrack`) : elle part à l'Outro de la précédente, qui continue baissée jusqu'à son
//!   Next, et la suivante démarre de façon que son intro finisse avec la voix.
//! - Sur l'intro (`VoiceIntro`) : elle finit sur l'Intro de la suivante ; trop longue, elle part avant elle.
//!
//! Entre les deux musiques peut rester un blanc : la voix passe seule, ou sur le tapis choisi.

use crate::app::App;
use crate::automix::Points;
use crate::dialog::dialog;
use crate::model::*;
use crate::theme::*;
use crate::widgets::{glyph, Icon};
use crate::windows::{right, Preview};
use egui::{pos2, vec2, Rect, RichText, Sense, Ui};

/// Un tapis ne se lance pas pour moins que ça.
pub const MIN_GAP: f64 = 1.0;

/// Objets qui n'occupent pas l'antenne à eux seuls : ils ne séparent pas une voix de sa chanson.
/// Un fond sonore avec un point Intro joue d'abord ce début tout seul.
fn silent(i: &PlaylistItem) -> bool {
    matches!(i.kind, ItemKind::Command | ItemKind::Comment | ItemKind::SequenceMarker) || under(i)
}

/// Fond sonore qui part avec l'objet qui le suit.
fn under(i: &PlaylistItem) -> bool {
    i.kind == ItemKind::Bed && i.intro_len() <= 0.0
}

/// L'objet qui suit `cur` pour le calage.
pub fn ahead<'a>(cur: Option<&PlaylistItem>, queue: &'a [PlaylistItem]) -> Option<&'a PlaylistItem> {
    let next = queue.iter().find(|i| !silent(i));
    if cur.is_some_and(auto) || next.is_some_and(|n| n.fit && n.kind.is_voice()) { next } else { queue.iter().find(|i| !under(i)) }
}

/// Cette voix se cale-t-elle seule sur la suite ? Un point Outro réglé dans l'éditeur de mix passe avant.
pub fn auto(v: &PlaylistItem) -> bool {
    v.fit && v.late <= 0.0 && v.kind.is_voice() && v.mix == MixMode::Standard && !v.nothing_after && v.mix_point() >= v.marks.end
}

/// Cette voix peut-elle partir après la chanson qui la suit ?
pub fn can_wait(v: &PlaylistItem, next: Option<ItemKind>) -> bool {
    v.kind.is_voice()
        && v.mix == MixMode::Standard
        && !v.nothing_after
        && next.is_some_and(|n| matches!(n, ItemKind::Song | ItemKind::File | ItemKind::Jingle | ItemKind::Spot))
}

/// Secondes entre le départ de la chanson suivante et celui de cette voix, réglées dans l'éditeur de mix ;
/// zéro si la voix part la première.
pub fn wait(v: &PlaylistItem, after: &[PlaylistItem]) -> f64 {
    let next = after.iter().find(|i| !silent(i)).map(|i| i.kind);
    if can_wait(v, next) { v.late.max(0.0) } else { 0.0 }
}

/// Intro sur laquelle une voix peut parler.
pub fn intro_of(next: Option<&PlaylistItem>) -> f64 {
    next.filter(|n| matches!(n.kind, ItemKind::Song | ItemKind::File | ItemKind::Jingle)).map_or(0.0, |n| n.intro_len() / n.speed)
}

/// Secondes de voix avant le départ de la suivante, pour que son intro finisse avec la voix.
pub fn lead(v: &PlaylistItem, intro: f64) -> f64 {
    (v.length() - intro).max(0.0)
}

/// Voix « sur l'intro » plus longue que l'intro : elle commence seule, avant la chanson.
pub fn starts_alone(v: &PlaylistItem, intro: f64) -> bool {
    v.kind == ItemKind::VoiceIntro && auto(v) && v.length() > intro
}

/// Copie pour l'éditeur de mix, où le départ de la suivante est un point Outro. Une voix plus courte que
/// l'intro sur laquelle elle parle attend son tour, la chanson déjà partie.
pub fn resolved(it: &PlaylistItem, after: &[PlaylistItem]) -> PlaylistItem {
    let mut v = it.clone();
    let intro = intro_of(ahead(Some(it), after));
    if auto(it) && intro > 0.05 && (it.kind != ItemKind::VoiceIntro || starts_alone(it, intro)) {
        v.marks.outro = v.marks.start + lead(it, intro).max(0.1);
    } else if auto(it) && intro > 0.05 {
        v.late = (intro - it.length()).max(0.0);
    }
    v
}

/// Fenêtre du voice track.
pub struct VoiceDlg {
    at: usize,
    to_editor: bool,
    /// Voix déjà dans la playlist, qu'on modifie.
    uid: Option<u64>,
    path: String,
    marks: Marks,
    form: ItemKind,
    fill: bool,
    carpet: String,
    preview: Preview,
    /// Début et fin de la parole du fichier choisi, cherchés en arrière-plan.
    look: Option<std::sync::mpsc::Receiver<(f64, f64)>>,
}

/// Déroulement prévu, compté depuis le départ de la voix.
#[derive(Debug, PartialEq)]
struct Plan {
    /// La précédente s'éteint : à son Next, ou au départ de la suivante.
    prev_end: f64,
    /// Départ de la suivante et fin de son intro.
    next: f64,
    intro_end: f64,
    /// Départ et fin de la voix.
    voice: (f64, f64),
    /// Blanc entre les deux musiques.
    gap: f64,
}

fn plan(form: ItemKind, len: f64, outro: f64, intro: f64) -> Plan {
    let on_intro = form == ItemKind::VoiceIntro;
    let outro = if on_intro { 0.0 } else { outro };
    let next = (len - intro).max(0.0);
    // Voix plus courte que l'intro : elle attend son tour, la chanson est déjà partie.
    let from = if on_intro { (intro - len).max(0.0) } else { 0.0 };
    let prev_end = if next < outro { next } else { outro };
    Plan { prev_end, next, intro_end: next + intro, voice: (from, from + len), gap: (next - prev_end).max(0.0) }
}

fn secs(v: f64) -> String {
    fmt_dec1(v)
}

/// Bandes de la précédente, de la voix, du tapis et de la suivante.
fn drawing(ui: &mut Ui, w: f32, p: &Plan, carpet: bool, names: (&str, &str)) {
    let (r, _) = ui.allocate_exact_size(vec2(w, 104.0), Sense::hover());
    let g = ui.painter().with_clip_rect(r);
    g.rect_filled(r, 6.0, FIELD());
    let (t0, t1) = (-4.0f64, p.intro_end.max(p.voice.1) + 4.0);
    let x = |t: f64| r.left() + ((t - t0) / (t1 - t0)) as f32 * r.width();
    let bar = |a: f64, b: f64, row: usize, c: egui::Color32| {
        let y = r.top() + 6.0 + row as f32 * 32.0;
        let b = Rect::from_min_max(pos2(x(a), y), pos2(x(b).max(x(a) + 2.0), y + 27.0));
        g.rect_filled(b, 4.0, c);
        b
    };
    let text = |b: Rect, s: &str, c| left(&g.with_clip_rect(b.intersect(r)), b.with_min_x(b.left().max(r.left()) + 7.0), s, reg(11.0), c);
    let dim = |c: egui::Color32| c.gamma_multiply(0.30);
    let a = bar(t0 - 1.0, p.prev_end, 0, dim(K_SONG()));
    if p.prev_end > 0.05 {
        bar(0.0, p.prev_end, 0, OUTRO().0);
    }
    text(a, names.0, TEXT());
    if carpet && p.gap >= MIN_GAP {
        text(bar(p.prev_end, p.next, 0, dim(WARN())), t!("Tapis"), WARN());
    }
    text(bar(p.voice.0, p.voice.1, 1, dim(K_VOICE())), t!("Voix"), K_VOICE());
    let b = bar(p.next, t1 + 1.0, 2, dim(K_SONG()));
    if p.intro_end - p.next > 0.05 {
        bar(p.next, p.intro_end, 2, INTRO().0);
    }
    text(b, names.1, TEXT());
}

/// Une partie de la fenêtre : un bloc détaché du fond, avec son icône et son titre.
fn section<R>(ui: &mut Ui, w: f32, icon: Icon, tone: egui::Color32, title: &str, add: impl FnOnce(&mut Ui, f32) -> R) -> R {
    egui::Frame::none()
        .fill(CARD())
        .stroke(egui::Stroke::new(1.0_f32, LINE()))
        .rounding(10.0)
        .inner_margin(egui::Margin { left: 14.0, right: 14.0, top: 9.0, bottom: 11.0 })
        .show(ui, |ui| {
            let iw = w - 28.0;
            ui.set_width(iw);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.label(RichText::new(glyph(icon)).font(icons(15.0)).color(tone));
                heading(ui, title);
            });
            add(ui, iw)
        })
        .inner
}

/// Nom du fichier choisi dans un champ, sa durée à droite.
fn file_box(ui: &mut Ui, w: f32, path: &str, length: &str) {
    let (r, resp) = ui.allocate_exact_size(vec2(w, 30.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, 6.0, FIELD());
    let mut room = r.shrink2(vec2(10.0, 0.0));
    if path.is_empty() {
        return left(p, room, t!("Aucun fichier sélectionné"), reg(12.0), FAINT());
    }
    if !length.is_empty() {
        let g = p.layout_no_wrap(length.to_owned(), reg(12.0), MUTED());
        room.max.x -= g.size().x;
        p.galley(pos2(room.max.x, r.center().y - g.size().y / 2.0), g, MUTED());
        room.max.x -= 10.0;
    }
    left(p, room, &short_name(path), reg(12.5), TEXT());
    resp.on_hover_text(path);
}

impl VoiceDlg {
    /// Place dans la playlist, et vrai pour celle de l'éditeur.
    pub(crate) fn spot(&mut self) -> (&mut usize, bool) {
        (&mut self.at, self.to_editor)
    }
}

impl App {
    /// Nouvelle voix à la position `at`, ou réglage de celle qui s'y trouve.
    pub fn open_voice(&mut self, at: usize, to_editor: bool, edit: bool) {
        let list = if to_editor { &self.w.ple.edit.items } else { &self.db.queue };
        let st = &self.db.settings;
        let mut d = VoiceDlg {
            at,
            to_editor,
            uid: None,
            path: String::new(),
            marks: Marks::default(),
            form: ItemKind::VoiceTrack,
            fill: st.voice_fill,
            carpet: st.voice_carpet.clone(),
            preview: Preview::default(),
            look: None,
        };
        if edit {
            let Some(it) = list.get(at) else { return };
            d.uid = Some(it.uid);
            d.path = it.path.clone();
            d.marks = it.marks.clone();
            d.form = if it.kind == ItemKind::VoiceIntro { ItemKind::VoiceIntro } else { ItemKind::VoiceTrack };
            let prev_bed = at.checked_sub(1).and_then(|i| list.get(i)).filter(|b| b.kind == ItemKind::Bed);
            if !it.carpet.is_empty() {
                d.fill = true;
                d.carpet = it.carpet.clone();
            } else if let Some(b) = prev_bed {
                d.fill = true;
                d.carpet = b.path.clone();
            } else {
                d.fill = false;
            }
        }
        self.w.voice = Some(d);
    }

    /// Repart sans fichier, pour remplacer la voix ouverte.
    pub(crate) fn voice_anew(&mut self) {
        if let Some(d) = &mut self.w.voice {
            d.path.clear();
            d.look = None;
            d.marks = Marks::default();
        }
    }

    pub fn voice_window(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.w.voice.take() else { return };
        let key = self.target_key(d.to_editor);
        let list = if d.to_editor { &self.w.ple.edit.items } else { &self.db.queue };
        // La playlist a pu bouger pendant que la fenêtre était ouverte.
        if let Some(uid) = d.uid {
            match list.iter().position(|i| i.uid == uid) {
                Some(i) => d.at = i,
                None => {
                    self.item_gone(uid);
                    return;
                }
            }
        }
        match d.look.as_ref().map(|rx| rx.try_recv()) {
            Some(Ok((start, end))) => (d.marks, d.look) = (Marks { start, end, ..Default::default() }, None),
            Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => d.look = None,
            Some(Err(_)) => ctx.request_repaint(),
            None => {}
        }
        if d.preview.playing() && d.preview.pos() > d.marks.end + 0.3 {
            d.preview.stop();
        }
        d.at = d.at.min(list.len());
        let after = &list[(d.at + d.uid.is_some() as usize).min(list.len())..];
        let prev = list[..d.at].iter().rev().find(|i| !silent(i)).or_else(|| self.engine.current().map(|c| &c.item).filter(|_| !d.to_editor)).cloned();
        let next = after.iter().find(|i| !silent(i)).cloned();
        let (mut open, mut done, mut record, mut more) = (true, false, false, false);
        let heading = if d.uid.is_some() { t!("Régler le voice track") } else { t!("Insérer un voice track") };
        dialog(heading, vec2(560.0, 625.0)).id(egui::Id::new("voice_track")).open(&mut open).show(ctx, |ui| {
            let w = 520.0;
            ui.set_width(w);
            ui.spacing_mut().item_spacing.y = 8.0;

            section(ui, w, Icon::Mic, K_VOICE(), t!("Fichier voix"), |ui, iw| {
                ui.horizontal(|ui| {
                    let end = ui.max_rect().left() + iw;
                    if let Some(p) = crate::pick::audio(("voice", d.uid)).file(push(ui, &tf!("{G_FOLDER}  Choisir..."))) {
                        d.preview.stop();
                        d.path = p.to_string_lossy().to_string();
                        // Le fichier est lu en entier : l'antenne, dans ce fil, n'attend pas.
                        d.marks = Marks { end: 10.0, ..Default::default() };
                        let ((tx, rx), path) = (std::sync::mpsc::channel(), d.path.clone());
                        std::thread::spawn(move || {
                            let len = crate::audio::quick_duration(&path).unwrap_or(10.0);
                            let (start, end, _) = crate::recorder::voice_points(&path, len);
                            let _ = tx.send((start, end));
                        });
                        d.look = Some(rx);
                    }
                    if d.path.is_empty() {
                        if btn(ui, Look::Neutral, &tf!("{G_RECORD}  Enregistrer"), vec2(0.0, 30.0), true)
                            .on_hover_text(t!("Ouvre l'enregistreur avec les chansons d'avant et d'après"))
                            .clicked()
                        {
                            record = true;
                        }
                    } else {
                        let on = d.preview.playing();
                        if btn(ui, Look::Neutral, if on { G_STOP } else { G_PLAY }, vec2(34.0, 30.0), true)
                            .on_hover_text(if on { t!("Arrêter") } else { t!("Écouter") })
                            .clicked()
                        {
                            if on { d.preview.stop() } else { d.preview.play(&self.monitor, &d.path, d.marks.start) }
                        }
                    }
                    let room = end - ui.cursor().left();
                    file_box(ui, room, &d.path, &format!("{} s", secs(d.marks.end - d.marks.start)));
                });
            });

            section(ui, w, Icon::Note, WARN(), t!("Tapis musical"), |ui, iw| {
                check(ui, &mut d.fill, t!("Ajouter un tapis musical avant la voix"));
                if d.fill {
                    ui.horizontal(|ui| {
                        let end = ui.max_rect().left() + iw;
                        if let Some(p) = crate::pick::audio(("carpet", d.uid)).file(push(ui, &tf!("{G_FOLDER}  Choisir le tapis..."))) {
                            d.carpet = p.to_string_lossy().to_string();
                        }
                        let room = end - ui.cursor().left();
                        file_box(ui, room, &d.carpet, "");
                    });
                }
            });

            section(ui, w, Icon::EditList, ACCENT_TEXT(), t!("Placement"), |ui, iw| {
                segmented(
                    ui,
                    &[
                        (ItemKind::VoiceTrack, t!("Entre les deux chansons")),
                        (ItemKind::VoiceIntro, t!("Avant le chant (sur l'intro)")),
                    ],
                    &mut d.form,
                    iw,
                    2,
                );
                hint(ui, if d.form == ItemKind::VoiceIntro {
                    t!("La voix se termine pile au départ du chant.")
                } else {
                    t!("La voix démarre à l'Outro et finit sur l'Intro suivante.")
                });
            });

            section(ui, w, Icon::Antenna, OK(), t!("Aperçu de l'enchaînement"), |ui, iw| {
                let title = |i: &Option<PlaylistItem>| {
                    i.as_ref().map_or("—".to_string(), |i| match names(&i.title) {
                        (a, t) if a.is_empty() => t,
                        (a, t) => format!("{a} - {t}"),
                    })
                };
                let (a, b) = (title(&prev), title(&next));
                let len = if d.path.is_empty() { 10.0 } else { (d.marks.end - d.marks.start).max(0.1) };
                let outro = prev.as_ref().filter(|p| !p.kind.is_voice()).map_or(0.0, |p| (p.marks.end - p.voice_point()).max(0.0));
                let intro = intro_of(next.as_ref());
                let p = plan(d.form, len, outro, intro);
                drawing(ui, iw, &p, d.fill && !d.carpet.is_empty(), (&a, &b));
                let unknown = next.as_ref().is_some_and(|n| n.undecided() || n.kind == ItemKind::Template);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    ui.spacing_mut().interact_size.y = 16.0;
                    let tag = |ui: &mut Ui, col: egui::Color32, txt: String| {
                        ui.label(RichText::new(txt).font(reg(11.5)).color(col));
                    };
                    if d.path.is_empty() {
                        tag(ui, MUTED(), t!("Aperçu simulé (10 s)").into());
                    }
                    if unknown || next.is_none() {
                        tag(ui, WARN(), t!("Suite inconnue : calage à l'antenne").into());
                    } else if intro > 0.05 {
                        tag(ui, INTRO().1, tf!("Intro : {} s", secs(intro)));
                    } else {
                        tag(ui, MUTED(), t!("Pas de point Intro").into());
                    }
                    if d.form == ItemKind::VoiceTrack && prev.is_some() && outro <= 0.05 {
                        tag(ui, MUTED(), t!("Départ au Next (pas d'Outro)").into());
                    }
                    if p.gap >= MIN_GAP {
                        let gap = secs(p.gap);
                        if d.fill && !d.carpet.is_empty() {
                            tag(ui, WARN(), tf!("Tapis : {gap} s"));
                        } else {
                            tag(ui, SOFT(), tf!("Blanc : {gap} s"));
                        }
                    } else if !d.path.is_empty() {
                        tag(ui, OK(), t!("Enchaînement continu").into());
                    }
                });
            });

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if d.uid.is_some() && !d.to_editor && btn(ui, Look::Ghost, t!("Autres réglages"), vec2(0.0, 34.0), true).clicked() {
                    more = true;
                }
                right(ui, |ui| {
                    let label = if d.uid.is_some() { tf!("{G_CHECK}  Enregistrer") } else { tf!("{G_PLUS}  Insérer") };
                    let ready = !d.path.is_empty() && d.look.is_none() && !(d.fill && d.carpet.is_empty());
                    done = btn(ui, Look::Primary, &label, vec2(0.0, 34.0), key.when(ready)).clicked();
                });
            });
        });
        if record {
            self.open_rec_mix(d.at, d.to_editor);
            return;
        }
        if more {
            self.w.item_props = d.uid;
            return;
        }
        if done {
            self.save_voice(d);
        } else if open {
            self.w.voice = Some(d);
        }
    }

    fn save_voice(&mut self, d: VoiceDlg) {
        if !self.lock_says(self.target_key(d.to_editor)) {
            return;
        }
        let st = &mut self.db.settings;
        st.voice_fill = d.fill;
        if d.fill {
            st.voice_carpet = d.carpet.clone();
        }
        let has_bed = d.fill && !d.carpet.trim().is_empty();
        let make_bed = |db: &mut Database, path: &str| {
            let dur = crate::audio::quick_duration(path).unwrap_or(0.0);
            let mut bed = PlaylistItem {
                uid: db.new_id(),
                kind: ItemKind::Bed,
                title: short_name(path),
                path: path.to_string(),
                marks: Marks { end: dur, ..Default::default() },
                ..Default::default()
            };
            db.apply_bed_preset(&mut bed);
            bed.points = Points::Done;
            bed
        };
        let set = |it: &mut PlaylistItem| {
            if it.kind != d.form {
                // Un autre placement : le calage fait à la main pour l'ancien ne vaut plus.
                it.marks.outro = 0.0;
                it.late = 0.0;
            }
            it.kind = d.form;
            it.fit = true;
            // Le tapis est inséré comme ligne visible juste avant la voix. Il s'arrête seul à la prochaine chanson.
            it.carpet.clear();
            if has_bed {
                it.stop_bed = false;
            }
            if it.path != d.path {
                it.title = short_name(&d.path);
                it.path = d.path.clone();
                it.marks = d.marks.clone();
                it.late = 0.0;
                it.speech_end = d.marks.end;
                (it.lufs, it.peak) = (None, None);
                it.points = Points::Done;
            }
        };
        if let Some(uid) = d.uid {
            let bed_item = has_bed.then(|| make_bed(&mut self.db, &d.carpet));
            let list = if d.to_editor { &mut self.w.ple.edit.items } else { &mut self.db.queue };
            if let Some(pos) = list.iter().position(|i| i.uid == uid) {
                set(&mut list[pos]);
                let prev_is_bed = pos.checked_sub(1).and_then(|i| list.get(i)).is_some_and(|b| b.kind == ItemKind::Bed);
                if let Some(bed) = bed_item {
                    if prev_is_bed {
                        let b = &mut list[pos - 1];
                        b.title = bed.title;
                        b.path = bed.path;
                        b.marks = bed.marks;
                        (b.fade_out, b.volume) = (bed.fade_out, bed.volume);
                        (b.lufs, b.peak) = (None, None);
                        b.points = Points::Done;
                    } else {
                        list.insert(pos, bed);
                    }
                } else if prev_is_bed && !d.fill && list[pos - 1].path == d.carpet {
                    // Tapis décoché : sa ligne part avec.
                    list.remove(pos - 1);
                }
            }
        } else {
            let mut it = PlaylistItem::default();
            set(&mut it);
            self.w.insert_to_editor = d.to_editor;
            if has_bed {
                let bed = make_bed(&mut self.db, &d.carpet);
                self.insert_item(d.at, it);
                self.insert_item(d.at, bed);
            } else {
                self.insert_item(d.at, it);
            }
            self.w.insert_to_editor = false;
            self.status = t!("Voice track inséré").into();
        }
        self.save();
    }

    /// Exemple pour les captures.
    pub fn sample_voice(&mut self, form: ItemKind) {
        self.open_voice(1, false, false);
        if let Some(d) = &mut self.w.voice {
            (d.path, d.form, d.fill) = ("C:/Voix/Matinale 8h.wav".into(), form, true);
            d.marks.end = if form == ItemKind::VoiceIntro { 4.0 } else { 34.0 };
            d.carpet = "C:/Voix/Tapis matinale.mp3".into();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn it(kind: ItemKind, end: f64, intro: f64, outro: f64) -> PlaylistItem {
        PlaylistItem { kind, marks: Marks { intro, outro, end, ..Default::default() }, fit: kind.is_voice(), ..Default::default() }
    }

    #[test]
    fn deroulement() {
        // 12 s de voix, 5 s d'outro, 4 s d'intro : 3 s de blanc.
        let p = plan(ItemKind::VoiceTrack, 12.0, 5.0, 4.0);
        assert_eq!((p.prev_end, p.next, p.intro_end, p.gap), (5.0, 8.0, 12.0, 3.0));
        // Assez de musique des deux côtés : pas de blanc.
        let p = plan(ItemKind::VoiceTrack, 12.0, 10.0, 8.0);
        assert_eq!((p.prev_end, p.next, p.gap), (4.0, 4.0, 0.0));
        // L'exemple de la demande : intro de 10 s, voix de 2 s, départ à la 8e seconde.
        let p = plan(ItemKind::VoiceIntro, 2.0, 5.0, 10.0);
        assert_eq!((p.next, p.voice, p.intro_end, p.gap), (0.0, (8.0, 10.0), 10.0, 0.0));
        let p = plan(ItemKind::VoiceIntro, 14.0, 5.0, 10.0);
        assert_eq!((p.next, p.voice, p.gap), (4.0, (0.0, 14.0), 4.0));
    }

    #[test]
    fn horaires_et_editeur_de_mix() {
        let l = [it(ItemKind::Song, 100.0, 0.0, 90.0), it(ItemKind::Comment, 0.0, 0.0, 0.0), it(ItemKind::VoiceTrack, 12.0, 0.0, 0.0), it(ItemKind::Bed, 30.0, 0.0, 0.0), it(ItemKind::Song, 60.0, 5.0, 0.0)];
        let adv: Vec<f64> = (0..l.len()).map(|i| crate::app::advance(&l[i], &l[i + 1..])).collect();
        assert_eq!(adv, [90.0, 0.0, 7.0, 0.0, 60.0]);
        assert_eq!(resolved(&l[2], &l[3..]).marks.outro, 7.0);
        // Un point Outro réglé à la main passe avant le calage.
        let hand = it(ItemKind::VoiceTrack, 12.0, 0.0, 9.0);
        assert!(!auto(&hand) && crate::app::advance(&hand, &l[4..]) == 9.0);
        // Sur l'intro : la chanson démarre tout de suite, ou après le début d'une voix trop longue.
        assert_eq!(crate::app::advance(&it(ItemKind::VoiceIntro, 3.0, 0.0, 0.0), &l[4..]), 0.0);
        assert_eq!(crate::app::advance(&it(ItemKind::VoiceIntro, 8.0, 0.0, 0.0), &l[4..]), 3.0);
        // Voix partie après la chanson : les deux lignes ont la même heure.
        let late = PlaylistItem { late: 3.0, ..l[2].clone() };
        assert!(crate::app::advance(&late, &l[3..]) == 0.0 && resolved(&late, &l[3..]).marks.outro == 0.0);
        assert_eq!(wait(&late, &[]), 0.0);
        // Une voix d'avant garde son enchaînement : la suite part après elle.
        let old = PlaylistItem { fit: false, ..it(ItemKind::VoiceTrack, 12.0, 0.0, 0.0) };
        assert_eq!(crate::app::advance(&old, &l[4..]), 12.0);
    }
}
