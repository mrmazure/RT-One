//! Enregistreur : fenêtre simple, et enregistrement d'une voix entre deux chansons avec son mix.
//!
//! Dans le mix, la chanson précédente se termine à son point Next, la voix démarre là, et la
//! chanson suivante est placée pour que son intro finisse avec la voix. À l'antenne, ce calage est
//! porté par le point Outro de la voix.

use crate::app::{recorder_path, App, View};
use crate::audio::{RecFormat, Recorder};
use crate::dialog::dialog;
use crate::editors::{action, right};
use crate::mix_editor::{toolbar, window_size, workspace, RecAsk, MixEditorState, MixRow, Part, Slot, TIMELINE_H, TRACKS_H, TRACKS_MAX, TRACKS_MIN, VOICE_UID};
use crate::model::*;
use crate::ffmpeg::Codecs;
use crate::streaming::{Codec, REC_CODECS};
use crate::theme::*;
use crate::widgets::{self, Icon};
use egui::{pos2, vec2, Align2, Color32, Rect, RichText, Sense, Stroke, Ui};
use std::path::PathBuf;

/// Longueur affichée d'une voix qui n'est pas encore enregistrée.
const VOICE_GUESS: f64 = 10.0;
/// En dessous, une prise est un clic de trop.
const SHORTEST: f64 = 0.3;
/// Hauteur prise par tout ce qui n'est pas la timeline, dans l'enregistreur avec mix.
const CHROME_H: f32 = 228.0;

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Idle,
    /// La fin de la chanson précédente passe, l'enregistrement va partir.
    Count,
    Rec,
}

pub struct RecMix {
    mix: MixEditorState,
    /// Rang de la voix parmi les clips : 0 s'il n'y a rien avant elle.
    v: usize,
    to_editor: bool,
    phase: Phase,
    /// La chanson suivante suit la voix tant qu'on ne l'a pas déplacée à la main.
    auto: bool,
    take: Option<PathBuf>,
    /// Prise que REC est en train de remplacer : effacée une fois la nouvelle gardée.
    old: Option<PathBuf>,
    /// Ouvert depuis l'éditeur de mix, où il retourne.
    nest: Option<Nest>,
    /// Pour un agenda : lequel, et l'info dont c'est le nouveau son.
    news: Option<(u64, Option<u64>)>,
}

struct Nest {
    /// Outro de la piste précédente posé pour la voix, et sa valeur d'avant.
    outro: Option<(f64, f64)>,
}

impl RecMix {
    /// Une voix est enregistrée, ou en train de l'être, et pas encore placée.
    pub(crate) fn has_take(&self) -> bool {
        self.take.is_some() || self.phase == Phase::Rec
    }
    /// Place dans la playlist, et vrai pour celle de l'éditeur.
    pub(crate) fn spot(&mut self) -> (&mut usize, bool) {
        (&mut self.mix.at, self.to_editor)
    }

    pub fn nested(&self) -> bool {
        self.nest.is_some()
    }

    pub fn stop_preview(&mut self) {
        self.mix.stop_preview();
    }

    /// Place de la voix sur la timeline.
    fn rec_at(&self) -> f64 {
        self.mix.origins()[self.v] + self.mix.rows[self.v].start
    }

    /// Cale la chanson suivante : son intro se termine avec la voix. Une intro plus longue que la
    /// voix démarre en même temps qu'elle. Rend le point obtenu.
    fn lay(&mut self) -> f64 {
        if self.auto {
            let intro = self.mix.rows.get(self.v + 1).map_or(0.0, |n| (n.get(Part::Intro) - n.start).max(0.0));
            let r = &mut self.mix.rows[self.v];
            r.outro = if intro > 0.05 { (r.end - intro).max(r.start + 0.05) } else { 0.0 };
        }
        self.mix.rows[self.v].outro
    }

    fn reset_voice(&mut self, slot: Slot, len: f64) {
        let r = &mut self.mix.rows[self.v];
        r.slot = slot;
        r.start = 0.0;
        r.outro = 0.0;
        r.end = len;
        r.file = len;
        r.fade = 0.0;
        r.item.speech_end = 0.0;
        r.item.path.clear();
        self.lay();
    }

    fn show_around(&mut self) {
        let t = self.rec_at();
        let len = self.mix.rows[self.v].end;
        self.mix.show_range(t - 15.0, t + len.max(10.0) + 15.0);
    }
}

#[derive(Clone, Copy)]
enum Act {
    Rec,
    Pause,
    Stop,
    Play,
    /// Remettre la chanson suivante sur la fin de la voix.
    Relay,
    SaveAs,
    Insert,
    Cancel,
}

impl App {
    /// Lance l'enregistrement avec la carte et le codec choisis ; ne part pas si ce codec manque.
    pub fn start_recording(&mut self, prefix: &str) {
        let codec = rec_codec(&self.db.settings);
        match Codecs::wait(&self.db.webcast.ffmpeg).file_error(codec) {
            Some(e) => self.status = e,
            None => self.record_as(prefix, codec),
        }
    }

    /// Départ sans personne devant l'écran : en WAV si le codec manque, plutôt que de perdre l'émission.
    /// Rend alors la raison.
    pub fn start_unattended(&mut self, prefix: &str) -> Option<String> {
        let codec = rec_codec(&self.db.settings);
        let lack = Codecs::wait(&self.db.webcast.ffmpeg).file_error(codec);
        self.record_as(prefix, if lack.is_some() { Codec::Wav } else { codec });
        lack
    }

    fn record_as(&mut self, prefix: &str, codec: Codec) {
        let ffmpeg = self.db.webcast.ffmpeg.clone();
        let st = &self.db.settings;
        let fmt = RecFormat { codec, bitrate: st.rec_bitrate, ffmpeg, mono: st.rec_mono };
        let device = st.input_device.clone();
        let path = recorder_path(&self.db, prefix, codec.ext());
        self.recorder.start(path, &device, &fmt);
    }

    /// Ouvre la carte d'acquisition pour voir le niveau. Une carte en erreur n'est pas réessayée à
    /// chaque image.
    fn arm_recorder(&mut self) {
        let dev = self.db.settings.input_device.clone();
        if self.recorder.armed_device != dev {
            self.recorder.disarm();
            self.recorder.error = None;
        }
        if self.recorder.due() {
            self.recorder.arm(&dev);
        }
        // Lister les cartes est lent : une seule fois, et sans attendre.
        if self.w.cached_ins.is_empty() && self.w.ins_rx.is_none() && !self.w.ins_asked {
            self.w.ins_asked = true;
            self.relist_inputs();
        }
        if let Some(v) = crate::reply::take(&mut self.w.ins_rx) {
            self.w.cached_ins = v;
        }
    }

    /// Relit les cartes à l'ouverture de leur liste : un micro branché depuis y apparaît. En arrière-plan,
    /// parce que c'est lent.
    fn relist_inputs(&mut self) {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || _ = tx.send(crate::audio::input_devices()));
        self.w.ins_rx = Some(rx);
    }

    // ------------------------------------------------------------ enregistreur simple
    pub fn recorder_window(&mut self, ctx: &egui::Context) {
        if self.w.rec_mix.is_some() {
            // Un seul enregistreur à la fois : celui du mix tient déjà le micro.
            self.w.recorder = false;
        }
        if !self.w.recorder {
            return;
        }
        self.arm_recorder();
        let to_editor = self.view == View::Playlists;
        let codecs = Codecs::of(&self.db.webcast.ffmpeg);
        let lack = codecs.file_error(rec_codec(&self.db.settings));
        // La lecture s'arrête d'elle-même au bout de la prise.
        let len = self.w.rec.last.as_ref().map(|l| l.1);
        if self.w.rec.preview.playing() && self.w.rec.preview.pos() >= len.unwrap_or(0.0) {
            self.w.rec.preview.stop();
        }
        let playing = self.w.rec.preview.playing();
        let recording = self.recorder.is_recording();
        let paused = self.recorder.pause_started.is_some();

        let mut open = true;
        let mut act = None;
        let mut relist = false;
        dialog(t!("Enregistreur"), vec2(560.0, 560.0)).id(egui::Id::new("recorder")).open(&mut open).show(ctx, |ui| {
            let w = 520.0;
            ui.set_width(w);
            ui.spacing_mut().item_spacing = vec2(8.0, 12.0);

            // Écran : état, compteur et forme d'onde.
            let (r, _) = ui.allocate_exact_size(vec2(w, 176.0), Sense::hover());
            let p = ui.painter().clone();
            p.rect_filled(r, 12.0, FIELD());
            let (state, c) = match (recording, paused, len) {
                (true, true, _) => (t!("Pause"), CAUTION()),
                (true, false, _) => (t!("Enregistrement"), REC_HOVER()),
                (_, _, Some(_)) if playing => (t!("Écoute"), ACCENT_TEXT()),
                (_, _, Some(_)) => (t!("Voix prête"), OK()),
                _ => (t!("Prêt à enregistrer"), MUTED()),
            };
            lamp(ui, r.min + vec2(18.0, 20.0), state, c, recording && !paused);
            let t = if recording { self.recorder.elapsed() } else if playing { self.w.rec.preview.pos() } else { len.unwrap_or(0.0) };
            p.text(pos2(r.center().x, r.top() + 64.0), Align2::CENTER_CENTER, clock(t), mono(44.0), if recording { INTRO().1 } else { TEXT() });
            let strip = Rect::from_min_max(pos2(r.left() + 16.0, r.bottom() - 70.0), r.max - vec2(16.0, 12.0));
            if recording || len.is_some() {
                let (from, to) = if recording { ((t - 20.0).max(0.0), t.max(20.0)) } else { (0.0, len.unwrap_or(1.0).max(0.1)) };
                let (done, at) = if recording { (REC_HOVER(), to) } else { (ACCENT_TEXT(), if playing { t } else { 0.0 }) };
                widgets::waveform(&p, strip, &self.recorder.peaks, from, to, at, done, MUTED());
            } else {
                p.line_segment([strip.left_center(), strip.right_center()], Stroke::new(1.0_f32, LINE()));
            }

            level(ui, w, &self.recorder);

            // Commandes, REC au milieu.
            ui.horizontal(|ui| {
                // Hauteur de REC dès le premier bouton : sans elle, il se place plus haut que les suivants.
                ui.set_height(72.0);
                ui.spacing_mut().item_spacing.x = 16.0;
                ui.add_space((w - (3.0 * 48.0 + 72.0 + 3.0 * 16.0)) / 2.0);
                if round(ui, 48.0, widgets::glyph(Icon::Pause), if paused { CAUTION() } else { RAISED() }, recording, t!("Pause")) {
                    act = Some(Act::Pause);
                }
                if rec_button(ui, 72.0, recording, lack.as_deref()) {
                    act = Some(if recording { Act::Stop } else { Act::Rec });
                }
                if round(ui, 48.0, G_STOP, RAISED(), recording || playing, t!("Arrêter")) {
                    act = Some(Act::Stop);
                }
                if round(ui, 48.0, G_PLAY, RAISED(), len.is_some() && !recording, t!("Écouter la prise")) {
                    act = Some(Act::Play);
                }
            });

            if let Some(e) = lack.as_ref().filter(|_| !recording).or(self.recorder.error.as_ref()).or(self.monitor.error.as_ref()) {
                ui.add(egui::Label::new(RichText::new(e).color(BAD())).wrap());
            }
            relist = options(ui, w, &mut self.db.settings, &mut self.recorder, &self.w.cached_ins, &codecs, false);
            form(ui, t!("Mode de lecture"), |ui| {
                egui::ComboBox::from_id_salt("rec_mode").selected_text(self.w.rec.kind.label()).width(w - 16.0).show_ui(ui, |ui| {
                    for k in [ItemKind::VoiceTrack, ItemKind::VoiceIntro, ItemKind::VoiceOutro, ItemKind::File, ItemKind::Jingle] {
                        ui.selectable_value(&mut self.w.rec.kind, k, k.label());
                    }
                });
            });
            ui.horizontal(|ui| {
                if action(ui, Look::Ghost, G_SAVE, t!("Sauver sous"), len.is_some() && !recording) {
                    act = Some(Act::SaveAs);
                }
                right(ui, |ui| {
                    let label = if to_editor { t!("Insérer dans la playlist éditée") } else { t!("Insérer dans la playlist") };
                    if action(ui, Look::Primary, G_INSERT, label, self.target_key(to_editor).when(recording || len.is_some())) {
                        act = Some(Act::Insert);
                    }
                });
            });
        });
        if relist {
            self.relist_inputs();
        }

        match act {
            Some(Act::Rec) => {
                self.w.rec.preview.stop();
                self.w.rec.last = None;
                let prefix = match self.w.rec.kind {
                    ItemKind::VoiceIntro => "VoiceIntro",
                    ItemKind::VoiceOutro => "VoiceOutro",
                    _ => "VoiceTrack",
                };
                self.start_recording(prefix);
            }
            Some(Act::Pause) => self.recorder.toggle_pause(),
            Some(Act::Stop) => {
                if recording {
                    self.w.rec.last = self.recorder.stop();
                }
                self.w.rec.preview.stop();
            }
            Some(Act::Play) => {
                if let Some((p, _)) = &self.w.rec.last {
                    let p = p.to_string_lossy().to_string();
                    self.w.rec.preview.play(&self.monitor, &p, 0.0);
                }
            }
            Some(Act::SaveAs) => self.save_take_as(),
            Some(Act::Insert) => self.insert_take(to_editor),
            Some(Act::Relay | Act::Cancel) | None => {}
        }
        if !open {
            self.w.recorder = false;
            self.w.rec.preview.stop();
            // Un enregistrement en cours continue, fenêtre fermée.
            self.recorder.disarm();
            self.recorder.error = None;
        }
    }

    fn save_take_as(&mut self) {
        let Some((p, d)) = self.w.rec.last.clone() else { return };
        let name = p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        self.pick(crate::pick::new(crate::follow::PICK).set_file_name(name), crate::pick::Kind::Save, move |app, mut v| {
            let Some(dest) = v.pop() else { return };
            let (tx, rx) = std::sync::mpsc::channel();
            app.status = t!("Copie en cours...").into();
            app.w.rec.copy = Some(rx);
            std::thread::spawn(move || {
                let done = std::fs::copy(&p, &dest).map(|_| ()).map_err(|e| e.to_string());
                drop(tx.send((p, dest, d, done)));
            });
        });
    }

    /// Arrête l'enregistrement s'il tourne et insère la voix après l'objet choisi, dans la playlist
    /// sur laquelle on travaille.
    fn insert_take(&mut self, to_editor: bool) {
        if self.recorder.is_recording() {
            self.w.rec.last = self.recorder.stop();
        }
        self.w.rec.preview.stop();
        let Some((p, dur)) = self.w.rec.last.take() else { return };
        if dur < SHORTEST {
            self.status = t!("Prise trop courte : rien n'a été inséré").into();
            return;
        }
        let path = p.to_string_lossy().to_string();
        let voice = self.w.rec.kind.is_voice();
        let (start, end, _) = if voice { self.take_points(&path, dur) } else { (0.0, dur, dur) };
        let item = PlaylistItem {
            kind: self.w.rec.kind,
            title: short_name(&path),
            path,
            marks: Marks { start, end, ..Default::default() },
            speech_end: if voice { end } else { 0.0 },
            points: if voice { crate::automix::Points::Done } else { Default::default() },
            ..Default::default()
        };
        let (sel, n) = if to_editor { (self.w.ple.sel, self.w.ple.edit.items.len()) } else { (self.sel, self.db.queue.len()) };
        self.insert_voice(sel.map_or(n, |s| s + 1), item, to_editor);
    }

    fn insert_voice(&mut self, at: usize, item: PlaylistItem, to_editor: bool) {
        let before = self.w.insert_to_editor;
        self.w.insert_to_editor = to_editor;
        self.insert_item(at, item);
        self.w.insert_to_editor = before;
        self.status = if to_editor { t!("Voix insérée dans la playlist éditée").into() } else { t!("Voix insérée dans la playlist").into() };
    }

    // ------------------------------------------------------------ enregistreur avec mix
    /// Ouvre l'enregistreur à la position `at`, entre les deux objets qui l'entourent.
    pub fn open_rec_mix(&mut self, at: usize, to_editor: bool) {
        self.open_rec(at, to_editor, None);
    }

    /// Ouvre l'enregistreur pour une info d'agenda, seule sur sa piste.
    pub(crate) fn open_rec_news(&mut self, news: (u64, Option<u64>)) {
        self.open_rec(0, true, Some(news));
    }

    fn open_rec(&mut self, at: usize, to_editor: bool, news: Option<(u64, Option<u64>)>) {
        if self.w.rec_mix.is_some() {
            return;
        }
        if self.recorder.is_recording() {
            self.status = t!("Un enregistrement est déjà en cours").into();
            self.w.recorder = true;
            return;
        }
        let items: &[PlaylistItem] = if news.is_some() { &[] } else if to_editor { &self.w.ple.edit.items } else { &self.db.queue };
        let at = at.min(items.len());
        let (mut rows, v) = if news.is_some() { (vec![], 0) } else { self.mix_rows(at, 2, to_editor) };
        let mut voice = MixRow::new(blank_voice(), at, false);
        voice.fresh = true;
        rows.insert(v, voice);
        let mut mix = MixEditorState::new(rows, v, &self.db.settings);
        mix.at = at;
        mix.adopt_beds(items, self.engine.music_bed().filter(|_| !to_editor));
        let mut m = RecMix { mix, v, to_editor, phase: Phase::Idle, auto: true, take: None, old: None, nest: None, news };
        m.reset_voice(Slot::Empty, VOICE_GUESS);
        m.mix.playhead = m.rec_at();
        m.show_around();
        self.w.recorder = false;
        self.w.rec.preview.stop();
        self.recorder.error = None;
        self.w.rec_mix = Some(m);
    }

    /// Passe de l'éditeur de mix à l'enregistreur, dans la même fenêtre et avec les mêmes pistes.
    pub(crate) fn record_in_mix(&mut self, mut mix: MixEditorState, ask: RecAsk) {
        mix.stop_preview();
        mix.sheets.clear();
        mix.refrains.clear();
        mix.insert_at(blank_voice(), ask.at, ask.from.is_none());
        let v = mix.focus;
        let outro = ask.from.filter(|_| v > 0).map(|t| mix.voice_from(v, t));
        let to_editor = mix.to_editor;
        let mut m = RecMix { mix, v, to_editor, phase: Phase::Idle, auto: true, take: None, old: None, nest: Some(Nest { outro }), news: None };
        m.reset_voice(Slot::Empty, VOICE_GUESS);
        m.mix.playhead = m.rec_at();
        m.show_around();
        self.w.recorder = false;
        self.w.rec.preview.stop();
        self.recorder.error = None;
        self.w.rec_mix = Some(m);
    }

    pub fn rec_mix_window(&mut self, ctx: &egui::Context) {
        let Some(mut m) = self.w.rec_mix.take() else { return };
        self.arm_recorder();
        m.mix.tick(&self.monitor);
        if m.phase == Phase::Count && (!m.mix.playing || m.mix.playhead >= m.rec_at()) {
            self.launch(&mut m);
        }
        m.mix.solo = m.news.is_some();
        // La prise s'est interrompue toute seule : disque plein ou micro débranché.
        if m.phase == Phase::Rec && !self.recorder.is_recording() {
            self.finish(&mut m);
        }
        if m.phase == Phase::Rec {
            let t = self.recorder.elapsed();
            let r = &mut m.mix.rows[m.v];
            r.end = t.max(0.1);
            r.file = r.end;
            m.lay();
            m.mix.playhead = m.rec_at() + t;
            // La vue avance avec la voix.
            let (a, b) = m.mix.view;
            if m.mix.playhead > b - (b - a) * 0.2 {
                let from = m.mix.playhead - (b - a) * 0.5;
                m.mix.show_range(from, from + b - a);
            }
        }
        let laid = m.lay();
        m.mix.keep_all = !m.to_editor && self.engine.block;
        // Clic droit : une voix ailleurs dans le mix, une fois celle-ci arrêtée.
        m.mix.can_rec = m.phase == Phase::Idle && m.news.is_none();
        if !m.to_editor {
            m.mix.track_air(&self.engine);
        }
        let nested = m.nested();
        self.w.mix_lib.measure(&mut self.analyzer);
        let mut waves = m.mix.waves(&mut self.analyzer);
        // La prise se dessine en direct, puis en attendant l'analyse du fichier.
        if m.phase == Phase::Rec || (m.take.is_some() && waves[m.v].is_empty()) {
            waves[m.v] = self.recorder.peaks.clone();
        }

        let audio = &self.monitor;
        let codecs = Codecs::of(&self.db.webcast.ffmpeg);
        let lack = codecs.file_error(rec_codec(&self.db.settings));
        let paused = self.recorder.pause_started.is_some();
        // Depuis l'éditeur de mix, sa fenêtre est réutilisée telle quelle.
        let (size, min) = if nested { window_size() } else { (vec2(1392.0, CHROME_H + TIMELINE_H + TRACKS_H + 32.0), vec2(1046.0, CHROME_H + TIMELINE_H + TRACKS_MIN + 32.0)) };
        let (title, id) = if nested { (t!("RT One - Éditeur de mix : enregistrement"), "mix_editor") } else { (t!("Enregistreur - Voix et mix"), "rec_mix") };
        let mut open = true;
        let mut act = None;
        let mut relist = false;
        dialog(title, size).id(egui::Id::new(id)).resizable(min).open(&mut open).show(ctx, |ui| {
            let busy = m.phase != Phase::Idle;
            if ui.input(|i| i.key_pressed(egui::Key::Space)) && !ui.ctx().wants_keyboard_input() {
                act = Some(if busy || m.mix.playing { Act::Stop } else { Act::Play });
            }
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            let w = ui.available_width().max(1000.0);
            let wave_h = (ui.available_height() - CHROME_H - TIMELINE_H).clamp(TRACKS_MIN, TRACKS_MAX);

            // ---------------- commandes, écran, niveau et réglages
            ui.horizontal(|ui| {
                ui.set_height(98.0);
                if rec_button(ui, 76.0, busy, lack.as_deref()) {
                    act = Some(if busy { Act::Stop } else { Act::Rec });
                }
                if round(ui, 44.0, widgets::glyph(Icon::Pause), if paused { CAUTION() } else { RAISED() }, m.phase == Phase::Rec, t!("Pause")) {
                    act = Some(Act::Pause);
                }
                if round(ui, 44.0, G_STOP, RAISED(), busy || m.mix.playing, t!("Arrêter (Espace)")) {
                    act = Some(Act::Stop);
                }
                if round(ui, 44.0, G_PLAY, RAISED(), !busy, t!("Écouter le mix (Espace)")) {
                    act = Some(Act::Play);
                }

                let (r, _) = ui.allocate_exact_size(vec2(216.0, 90.0), Sense::hover());
                ui.painter().rect_filled(r, 12.0, FIELD());
                let left_s = (m.rec_at() - m.mix.playhead).max(0.0);
                let len = m.mix.rows[m.v].end - m.mix.rows[m.v].start;
                let (state, c, t) = match m.phase {
                    Phase::Count => (t!("Préparez-vous"), CAUTION(), left_s),
                    Phase::Rec if paused => (t!("Pause"), CAUTION(), self.recorder.elapsed()),
                    Phase::Rec => (t!("Enregistrement"), REC_HOVER(), self.recorder.elapsed()),
                    Phase::Idle if m.take.is_some() => (t!("Voix prête"), OK(), len),
                    Phase::Idle => (t!("Prêt à enregistrer"), MUTED(), 0.0),
                };
                lamp(ui, r.min + vec2(16.0, 18.0), state, c, m.phase == Phase::Rec && !paused);
                let txt = if m.phase == Phase::Count { format!("- {:.0}", t.ceil()) } else { clock(t) };
                ui.painter().text(r.center() + vec2(0.0, 12.0), Align2::CENTER_CENTER, txt, mono(32.0), if busy { INTRO().1 } else { TEXT() });

                let room = ui.available_width();
                level(ui, (room - 468.0).max(160.0), &self.recorder);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 5.0;
                    relist = options(ui, 460.0, &mut self.db.settings, &mut self.recorder, &self.w.cached_ins, &codecs, true);
                });
            });
            toolbar(ui, &mut m.mix, &mut self.w.mix_lib);
            if let Some(e) = lack.as_ref().filter(|_| !busy).or(self.recorder.error.as_ref()).or(audio.error.as_ref()) {
                ui.colored_label(BAD(), e);
            }

            workspace(ui, &mut m.mix, &mut self.w.mix_lib, (&self.db.songs, &self.db.jingles), &waves, audio, w, wave_h);
            let (r, _) = ui.allocate_exact_size(vec2(w, 22.0), Sense::hover());
            let txt = match m.phase {
                Phase::Count if m.news.is_some() || !hints() => t!("Préparez-vous"),
                Phase::Rec if m.news.is_some() || !hints() => t!("Parlez."),
                Phase::Idle if !hints() => "",
                Phase::Idle if m.news.is_some() && m.take.is_none() => t!("Appuyez sur REC, puis parlez."),
                Phase::Idle if m.news.is_some() => t!("Écoutez, puis gardez la voix ou refaites REC."),
                Phase::Count => t!("Préparez-vous : l'enregistrement part au point Next de la chanson précédente."),
                Phase::Rec => t!("Parlez. La chanson suivante recule avec votre voix, pour que son intro se termine avec elle."),
                Phase::Idle if m.take.is_some() => t!("Écoutez le mix, tirez les points ou les clips pour l'ajuster, ou refaites REC."),
                Phase::Idle => t!("Appuyez sur REC. Pour parler plus tôt, sur la fin de la chanson, glissez d'abord la voix vers la gauche."),
            };
            left(ui.painter(), r, txt, reg(12.0), SOFT());
            ui.horizontal(|ui| {
                small_hint(
                    ui,
                    if nested {
                        t!("« Garder la voix » arrête l'enregistrement et revient au mix. La playlist ne change qu'avec « Appliquer ».")
                    } else if m.news.is_some() {
                        t!("« Garder la voix » arrête l'enregistrement et place la voix dans l'agenda ou le flash info.")
                    } else {
                        t!("« Insérer » arrête l'enregistrement et place la voix et son mix dans la playlist.")
                    },
                );
                right(ui, |ui| {
                    let ready = m.phase == Phase::Rec || m.take.is_some();
                    if action(ui, Look::Primary, G_INSERT, if nested || m.news.is_some() { t!("Garder la voix") } else { t!("Insérer") }, ready) {
                        act = Some(Act::Insert);
                    }
                    if btn(ui, Look::Ghost, if nested { t!("Retour au mix sans la voix") } else { t!("Annuler") }, vec2(0.0, 34.0), true).clicked() {
                        act = Some(Act::Cancel);
                    }
                    if !m.auto && m.news.is_none() && action(ui, Look::Neutral, G_REFRESH, t!("Recaler sur l'intro"), !busy) {
                        act = Some(Act::Relay);
                    }
                });
            });
        });
        if relist {
            self.relist_inputs();
        }
        // Un clip ajouté ou retiré avant la voix la décale.
        m.v = m.mix.rows.iter().position(|r| r.uid == VOICE_UID).unwrap_or(m.v);
        // La chanson suivante a été déplacée à la main : elle ne suit plus la voix.
        if m.auto && (m.mix.rows[m.v].outro - laid).abs() > 1e-6 {
            m.auto = false;
        }

        let mut close = !open;
        let mut kept = false;
        match act {
            Some(Act::Rec) => self.begin(&mut m),
            Some(Act::Pause) => {
                self.recorder.toggle_pause();
                // Ce qu'on entend s'arrête avec le micro, et reprend au même endroit.
                if m.phase == Phase::Rec && self.recorder.pause_started.is_some() {
                    m.mix.stop_preview();
                } else if m.phase == Phase::Rec {
                    let at = m.rec_at() + self.recorder.elapsed();
                    m.mix.play(&self.monitor, at);
                }
            }
            Some(Act::Stop) => self.finish(&mut m),
            Some(Act::Play) => {
                let ph = m.mix.playhead;
                m.mix.play(&self.monitor, ph);
            }
            Some(Act::Relay) => {
                m.auto = true;
                m.lay();
            }
            Some(Act::Insert) => {
                self.finish(&mut m);
                if m.take.is_some() {
                    if let Some(news) = m.news {
                        // Tels que réglés sur la piste.
                        let r = &m.mix.rows[m.v];
                        let mut voice = r.item.clone();
                        (voice.marks.start, voice.marks.end) = (r.start, r.end);
                        self.keep_news_take(news, &voice);
                        kept = true;
                    } else if nested {
                        kept = true;
                    } else {
                        kept = self.insert_mix(&mut m);
                    }
                    // Playlist verrouillée entre-temps : la fenêtre reste, la voix aussi.
                    close = kept;
                }
            }
            Some(Act::Cancel) => close = true,
            Some(Act::SaveAs) | None => {}
        }
        if close {
            if m.phase == Phase::Rec {
                self.finish(&mut m);
            }
            if let Some(p) = m.take.as_ref().filter(|_| !kept) {
                self.status = tf!("Voix non insérée, fichier conservé : {}", p.display());
            }
            self.recorder.disarm();
            self.recorder.error = None;
            self.w.mix_lib.carry = None;
            if let Some(nest) = m.nest.take() {
                self.back_to_mix(m, nest, kept);
            }
        } else if let Some(ask) = m.mix.ask.take() {
            self.record_again(m, ask);
        } else {
            self.w.rec_mix = Some(m);
        }
    }

    /// Une autre voix, à un autre endroit du mix. Celle qui vient d'être enregistrée y reste ; sans prise, la place change.
    /// La suite se passe dans l'éditeur de mix, qui réunit toutes les voix avant « Appliquer ».
    fn record_again(&mut self, m: RecMix, mut ask: RecAsk) {
        let RecMix { mut mix, v, to_editor, take, nest, .. } = m;
        mix.stop_preview();
        if nest.is_none() {
            mix.to_editor = to_editor;
            mix.presets = self.db.shared_points(true);
            self.w.mix_lib.points = self.db.shared_points(false);
        }
        if take.is_some() {
            mix.rows[v].item.title = short_name(&mix.rows[v].item.path);
            mix.settle_first(v);
        } else {
            // Seule dans le mix, elle n'a pas d'autre place.
            if mix.rows.len() > 1 {
                mix.abandon(v, nest.and_then(|n| n.outro));
                ask.at -= (ask.at > v) as usize;
            }
            mix.remember();
        }
        self.record_in_mix(mix, ask);
    }

    /// Rend la fenêtre à l'éditeur de mix, avec la voix enregistrée ou sans elle.
    fn back_to_mix(&mut self, mut m: RecMix, nest: Nest, kept: bool) {
        // Annuler pendant le décompte le laisse sinon verrouillé.
        self.finish(&mut m);
        let RecMix { mut mix, v, .. } = m;
        if kept {
            let title = short_name(&mix.rows[v].item.path);
            mix.rows[v].item.title = title;
            mix.settle(v);
            self.status = t!("Voix ajoutée au mix : « Appliquer » pour la placer dans la playlist").into();
        } else {
            mix.abandon(v, nest.outro);
        }
        self.w.mix_editor = Some(mix);
    }

    /// REC : la fin de la chanson précédente d'abord, puis l'enregistrement au point Next.
    fn begin(&mut self, m: &mut RecMix) {
        if self.recorder.is_recording() {
            self.status = t!("Un enregistrement est déjà en cours").into();
            return;
        }
        m.mix.stop_preview();
        m.old = m.take.take().or(m.old.take());
        m.auto = true;
        m.reset_voice(Slot::Empty, VOICE_GUESS);
        m.mix.focus = m.v;
        m.mix.locked = true;
        // Pendant la prise, on entend la fin de ce qui précède et le fond sonore.
        m.mix.audible = m.v;
        m.show_around();
        let at = m.rec_at();
        if m.v == 0 {
            m.mix.play(&self.monitor, at);
            self.launch(m);
            return;
        }
        let from = (at - self.db.settings.rec_preroll as f64).max(m.mix.rows[0].start);
        m.mix.play(&self.monitor, from);
        m.phase = Phase::Count;
        if from >= at {
            self.launch(m);
        }
    }

    fn launch(&mut self, m: &mut RecMix) {
        self.start_recording("VoiceTrack");
        if self.recorder.is_recording() {
            m.phase = Phase::Rec;
            m.reset_voice(Slot::Live, 0.1);
        } else {
            m.phase = Phase::Idle;
            m.mix.locked = false;
            m.mix.audible = usize::MAX;
            m.mix.stop_preview();
        }
    }

    /// Arrête ce qui tourne : l'écoute, le décompte ou l'enregistrement, qui devient la voix.
    fn finish(&mut self, m: &mut RecMix) {
        m.mix.stop_preview();
        m.mix.locked = false;
        m.mix.audible = usize::MAX;
        let phase = std::mem::replace(&mut m.phase, Phase::Idle);
        if phase != Phase::Rec {
            return;
        }
        let at = m.rec_at();
        match self.recorder.stop() {
            Some((p, d)) if d < SHORTEST => {
                let _ = std::fs::remove_file(p);
                self.recorder.error = Some(t!("Prise trop courte : refaites REC").into());
                m.reset_voice(Slot::Empty, VOICE_GUESS);
            }
            Some((p, d)) => {
                let path_str = p.to_string_lossy().to_string();
                // Next à la fin de la parole ; le fichier, lui, joue jusqu'au bout.
                let (auto_start, auto_end, real_dur) = self.take_points(&path_str, d);
                m.reset_voice(Slot::Ready, real_dur.max(0.1));
                m.mix.rows[m.v].item.path = path_str;
                m.mix.rows[m.v].start = auto_start;
                m.mix.rows[m.v].end = auto_end.max(auto_start + 0.1);
                m.mix.rows[m.v].item.marks.start = auto_start;
                m.mix.rows[m.v].item.marks.end = auto_end.max(auto_start + 0.1);
                m.mix.rows[m.v].item.speech_end = auto_end;
                m.lay();
                crate::logger::log(
                    "INFO",
                    &format!("Voice track auto-trim : début={auto_start:.2}s next={auto_end:.2}s durée={real_dur:.2}s"),
                );
                m.take = Some(p);
                if self.recorder.peaks.iter().all(|v| *v < 0.003) {
                    self.recorder.error = Some(t!("Aucun son n'a été capté pendant cette prise : vérifiez le micro").into());
                }
                // La prise refaite ne sert plus : elle n'a été placée nulle part.
                if let Some(old) = m.old.take().filter(|o| Some(o) != m.take.as_ref()) {
                    let _ = std::fs::remove_file(old);
                }
            }
            None => m.reset_voice(Slot::Empty, VOICE_GUESS),
        }
        // Prêt à réécouter la prise dans son mix.
        m.mix.playhead = if m.v > 0 { (at - 5.0).max(m.mix.rows[0].start) } else { at };
        m.show_around();
    }

    /// Reporte le mix dans la playlist, avec la voix à sa place.
    /// Faux si la playlist ne peut pas être modifiée : rien n'est alors placé.
    fn insert_mix(&mut self, m: &mut RecMix) -> bool {
        if !self.lock_says(self.target_key(m.to_editor)) {
            return false;
        }
        let r = &mut m.mix.rows[m.v];
        r.item.title = short_name(&r.item.path);
        let missed = self.apply_mix(&m.mix, m.to_editor);
        self.save();
        let target = if m.to_editor { t!("la playlist éditée") } else { t!("la playlist") };
        self.status = if missed == 0 {
            tf!("Voix insérée dans {target}")
        } else {
            tf!("Voix insérée dans {target}, mais {missed} élément(s) du mix n'y sont plus")
        };
        true
    }
}

impl App {
    /// Comme `voice_points`. Un fichier encore en cours d'écriture ne dit rien de sûr : le niveau relevé pendant
    /// la prise le remplace.
    fn take_points(&self, path: &str, dur: f64) -> (f64, f64, f64) {
        let peaks = &self.recorder.peaks;
        // Le relevé de la prise suffit : relire le fichier ferait attendre l'antenne, qui partage ce fil.
        if peaks.is_empty() {
            return voice_points(path, dur);
        }
        let start = crate::audio::detect_trim(peaks, dur).0;
        (start, crate::audio::speech_end(peaks, dur).max(start + 0.1).min(dur), dur)
    }
}

/// Début, fin de la parole et durée d'une prise ; `dur` sert si le fichier ne se lit pas.
pub(crate) fn voice_points(path: &str, dur: f64) -> (f64, f64, f64) {
    let Some(a) = crate::audio::analyze_file(path) else { return (0.0, dur, dur) };
    let start = crate::audio::detect_trim(&a.peaks, a.duration).0;
    (start, crate::audio::speech_end(&a.peaks, a.duration).max(start + 0.1).min(a.duration), a.duration)
}

/// Voix qui reste à enregistrer.
fn blank_voice() -> PlaylistItem {
    PlaylistItem {
        uid: VOICE_UID,
        kind: ItemKind::VoiceTrack,
        title: t!("Votre voix").into(),
        marks: Marks { end: VOICE_GUESS, ..Default::default() },
        ..Default::default()
    }
}

// ---------------------------------------------------------------- éléments communs

fn clock(t: f64) -> String {
    let c = (t.max(0.0) * 10.0) as u64;
    let (m, s) = (c / 600, c / 10 % 60);
    if m >= 60 {
        format!("{}:{:02}:{:02}", m / 60, m % 60, s)
    } else {
        format!("{:02}:{:02}.{}", m, s, c % 10)
    }
}

/// Voyant et état. Le voyant bat pendant l'enregistrement.
fn lamp(ui: &Ui, at: egui::Pos2, text: &str, c: Color32, beat: bool) {
    let k = if beat { 0.65 + 0.35 * (ui.input(|i| i.time) * 5.0).sin() as f32 } else { 1.0 };
    ui.painter().circle_filled(at, 5.0, c.gamma_multiply(k));
    ui.painter().text(at + vec2(12.0, 0.0), Align2::LEFT_CENTER, text, bold(12.0), c);
}

/// Bouton rond portant une icône.
fn round(ui: &mut Ui, d: f32, glyph: &str, fill: Color32, enabled: bool, tip: &str) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(d, d), if enabled { Sense::click() } else { Sense::hover() });
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, tip));
    let p = ui.painter();
    let bg = if !enabled { CARD() } else if resp.hovered() && fill == RAISED() { RAISED_HOVER() } else { fill };
    p.circle_filled(r.center(), d / 2.0, bg);
    if resp.has_focus() {
        p.circle_stroke(r.center(), d / 2.0 - 0.75, Stroke::new(1.5_f32, ACCENT_TEXT()));
    }
    let c = if !enabled { FAINT() } else if fill == RAISED() { TEXT() } else { INK() };
    p.text(r.center(), Align2::CENTER_CENTER, glyph, icons(d * 0.42), c);
    let clicked = resp.clicked();
    resp.on_hover_text(tip);
    clicked
}

/// Codec choisi pour l'enregistreur.
fn rec_codec(st: &Settings) -> Codec {
    if REC_CODECS.contains(&st.rec_codec) { st.rec_codec } else { Codec::Wav }
}

/// Liste de codecs : ceux qui manquent sur cet ordinateur sont grisés, avec la raison au survol.
pub fn codec_list(ui: &mut Ui, id: &str, w: f32, cur: &mut Codec, all: &[Codec], lack: impl Fn(Codec) -> Option<String>, tip: &str) {
    egui::ComboBox::from_id_salt(id).selected_text(cur.label()).width(w).show_ui(ui, |ui| {
        for &c in all {
            let no = lack(c);
            let r = ui.add_enabled_ui(no.is_none(), |ui| ui.selectable_value(cur, c, c.label())).inner;
            match no {
                Some(e) => _ = r.on_disabled_hover_text(e),
                None if !tip.is_empty() => _ = r.on_hover_text(tip),
                None => {}
            }
        }
    });
}

/// Le bouton REC : un disque rouge, qui devient un carré pour arrêter ; gris s'il ne peut pas partir.
fn rec_button(ui: &mut Ui, d: f32, on: bool, lack: Option<&str>) -> bool {
    let lack = lack.filter(|_| !on);
    let tip = lack.unwrap_or(if on { t!("Arrêter l'enregistrement") } else { t!("Enregistrer") });
    let (r, resp) = ui.allocate_exact_size(vec2(d, d), if lack.is_some() { Sense::hover() } else { Sense::click() });
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, lack.is_none(), tip));
    let p = ui.painter();
    let ring = if on || resp.has_focus() { REC_HOVER() } else { RAISED_HOVER() };
    p.circle(r.center(), d / 2.0 - 1.5, FIELD(), Stroke::new(3.0_f32, ring));
    let c = if lack.is_some() { RAISED() } else if resp.hovered() { REC_HOVER() } else { REC() };
    if on {
        p.rect_filled(Rect::from_center_size(r.center(), vec2(d, d) * 0.36), 4.0, c);
    } else {
        p.circle_filled(r.center(), d * 0.36, c);
        p.text(r.center(), Align2::CENTER_CENTER, "REC", bold(d * 0.19), if lack.is_some() { MUTED() } else { Color32::WHITE });
    }
    let clicked = resp.clicked();
    resp.on_hover_text(tip);
    clicked
}

fn level(ui: &mut Ui, w: f32, rec: &Recorder) {
    let (r, _) = ui.allocate_exact_size(vec2(w, 78.0), Sense::hover());
    ui.painter().rect_filled(r, 12.0, FIELD());
    let [ll, lr] = rec.levels_lr();
    let stereo = [widgets::db_pos_input(ll.min(1.0)), widgets::db_pos_input(lr.min(1.0))];
    widgets::meter(ui.painter(), r.shrink2(vec2(14.0, 10.0)), t!("Niveau du micro"), stereo, [0.0; 2]);
}

/// Carte d'acquisition, codec et débit, tous mémorisés ; `mix` ajoute le lancement. Vrai quand la liste des
/// cartes vient d'être ouverte.
fn options(ui: &mut Ui, w: f32, st: &mut Settings, rec: &mut Recorder, ins: &[String], codecs: &Codecs, mix: bool) -> bool {
    let mut opened = false;
    // Ces réglages ne changent pas au milieu d'une prise.
    ui.add_enabled_ui(!rec.is_recording(), |ui| {
        let before = st.input_device.clone();
        form(ui, t!("Carte d'acquisition"), |ui| {
            let list = egui::ComboBox::from_id_salt("rec_dev").selected_text(crate::bus::device_label(&before)).width(w - 16.0).truncate().show_ui(ui, |ui| {
                for d in ins {
                    ui.selectable_value(&mut st.input_device, d.clone(), crate::bus::device_label(d));
                }
            });
            opened = list.response.clicked();
        });
        if before != st.input_device {
            rec.disarm();
            rec.error = None;
            rec.arm(&st.input_device);
        }
        ui.horizontal(|ui| {
            let cols = if mix { 4.0 } else { 3.0 };
            let cw = (w - 16.0) / cols - 12.0;
            form(ui, t!("Codec"), |ui| {
                codec_list(ui, "rec_codec", cw, &mut st.rec_codec, &REC_CODECS, |c| codecs.file_error(c), t!("Mémorisé pour les prochains enregistrements"));
            });
            let codec = st.rec_codec;
            form(ui, t!("Débit"), |ui| {
                ui.add_enabled_ui(!codec.lossless(), |ui| {
                    let txt = if codec.lossless() { t!("Sans perte").to_string() } else { format!("{} kb/s", st.rec_bitrate) };
                    egui::ComboBox::from_id_salt("rec_rate").selected_text(txt).width(cw).show_ui(ui, |ui| {
                        for b in [96, 128, 192, 256, 320] {
                            ui.selectable_value(&mut st.rec_bitrate, b, format!("{b} kb/s"));
                        }
                    });
                });
            });
            form(ui, t!("Canaux"), |ui| {
                let lbl = if st.rec_mono { t!("Mono") } else { t!("Stéréo") };
                egui::ComboBox::from_id_salt("rec_mono").selected_text(lbl).width(cw).show_ui(ui, |ui| {
                    ui.selectable_value(&mut st.rec_mono, false, t!("Stéréo"));
                    ui.selectable_value(&mut st.rec_mono, true, t!("Mono"));
                });
            });
            if mix {
                form(ui, t!("Preroll"), |ui| {
                    let label = |s: u32| if s == 0 { t!("Direct").to_string() } else { format!("{s} s") };
                    egui::ComboBox::from_id_salt("rec_pre").selected_text(label(st.rec_preroll)).width(cw).show_ui(ui, |ui| {
                        for s in [0, 3, 5, 10, 15] {
                            ui.selectable_value(&mut st.rec_preroll, s, label(s));
                        }
                    }).response.on_hover_text(t!("Secondes de chanson jouées avant l'enregistrement"));
                });
            }
        });
    });
    opened
}
