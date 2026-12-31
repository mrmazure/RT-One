//! Colonne de fichiers des éditeurs de mix : chansons, jingles et fichiers du disque, à tirer sur
//! la timeline.

use crate::app::is_audio;
use crate::audio::Analyzer;
use crate::mix_editor::Drop;
use crate::model::{fmt_ms, short_name, ItemKind, Jingle, Marks, PlaylistItem, Song};
use crate::theme::*;
use crate::widgets::{compact_menu, double_click, draw_glyph, kind_icon, menu_row, tinted, Icon};
use egui::{pos2, vec2, Align2, Rect, Sense, Ui};
use std::path::PathBuf;

pub(crate) const LIB_W: f32 = 280.0;
const ROW: f32 = 38.0;

#[derive(Clone, Copy, PartialEq, Default)]
enum Tab {
    #[default]
    Songs,
    Jingles,
    Files,
}

/// Fichier ajouté depuis le disque ; sa durée est lue en arrière-plan.
struct DiskFile {
    path: String,
    /// `None` : pas encore lu. Zéro : illisible.
    len: Option<f64>,
}

/// Partagée par les deux éditeurs : ce qu'on y a ajouté reste là pendant la session.
#[derive(Default)]
pub struct MixLib {
    /// Points enregistrés, relevés à l'ouverture de l'éditeur.
    pub points: std::collections::BTreeMap<String, crate::model::BedPreset>,
    pub(crate) open: bool,
    /// Dans le cartoucheur : une seule façon de placer un son.
    pub(crate) wall: bool,
    tab: Tab,
    q: String,
    files: Vec<DiskFile>,
    /// Rangs trouvés par la dernière recherche, et ce qui l'a produite.
    hits: Vec<usize>,
    key: Option<(Tab, String, usize)>,
    /// Une fiche peut changer sans que leur nombre change : la recherche est refaite chaque seconde.
    at: Option<std::time::Instant>,
    /// Fichier en train d'être tiré à la souris.
    pub(crate) carry: Option<PlaylistItem>,
}

impl MixLib {
    fn add_files(&mut self, files: Vec<PathBuf>) {
        for p in files.iter().filter(|p| is_audio(p)) {
            let path = p.to_string_lossy().to_string();
            if !self.files.iter().any(|f| f.path == path) {
                self.files.push(DiskFile { path, len: None });
            }
        }
        self.tab = Tab::Files;
        self.q.clear();
        self.open = true;
    }

    /// Lit la durée des fichiers ajoutés, sans bloquer la fenêtre.
    pub(crate) fn measure(&mut self, analyzer: &mut Analyzer) {
        for f in self.files.iter_mut().filter(|f| f.len.is_none()) {
            if let Some(a) = analyzer.get(&f.path, 1.0) {
                f.len = Some(if a.real { a.duration } else { 0.0 });
            } else if analyzer.unreadable(&f.path) {
                f.len = Some(0.0);
            }
        }
    }

    /// Fichiers lâchés sur la fenêtre depuis l'explorateur de Windows.
    pub(crate) fn take_dropped(&mut self, ui: &Ui) {
        let files: Vec<PathBuf> = ui.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if !files.is_empty() {
            self.add_files(files);
        }
    }

    fn search(&mut self, songs: &[Song], jingles: &[Jingle]) {
        let len = match self.tab {
            Tab::Songs => songs.len(),
            Tab::Jingles => jingles.len(),
            Tab::Files => self.files.len(),
        };
        let key = (self.tab, self.q.clone(), len);
        if self.key.as_ref() == Some(&key) && self.at.is_some_and(|t| t.elapsed().as_millis() < 1000) {
            return;
        }
        let q = crate::width::fold(self.q.trim());
        let found = |s: String| q.is_empty() || crate::width::fold(&s).contains(&q);
        self.hits = match self.tab {
            Tab::Songs => (0..len).filter(|i| found(format!("{} {} {}", songs[*i].artist, songs[*i].title, songs[*i].album))).collect(),
            Tab::Jingles => (0..len).filter(|i| found(format!("{} {}", jingles[*i].title, jingles[*i].group))).collect(),
            Tab::Files => (0..len).filter(|i| found(short_name(&self.files[*i].path))).collect(),
        };
        self.key = Some(key);
        self.at = Some(std::time::Instant::now());
    }

    /// Objet de playlist pour une ligne ; `None` tant que la durée du fichier n'est pas connue.
    fn item(&self, i: usize, songs: &[Song], jingles: &[Jingle]) -> Option<PlaylistItem> {
        match self.tab {
            Tab::Songs => songs.get(i).map(|s| PlaylistItem::from_song(s, 0)),
            Tab::Jingles => jingles.get(i).map(|j| {
                let mut marks = j.marks.clone();
                if marks.end <= 0.0 {
                    marks.end = j.duration;
                }
                PlaylistItem {
                    kind: ItemKind::Jingle,
                    title: j.title.clone(),
                    path: j.path.clone(),
                    marks,
                    fade_out: j.fade_out,
                    volume: j.volume,
                    ..Default::default()
                }
            }),
            Tab::Files => self.files.get(i).and_then(|f| Some((f, f.len.filter(|d| *d > 0.0)?))).map(|(f, d)| {
                let mut it = PlaylistItem {
                    kind: ItemKind::File,
                    title: short_name(&f.path),
                    path: f.path.clone(),
                    marks: Marks { end: d, ..Default::default() },
                    ..Default::default()
                };
                if let Some(p) = crate::model::find_preset(&self.points, &f.path, d) {
                    (it.marks, it.fade_out, it.volume, it.points) = (p.marks.clone(), p.fade_out, p.volume, crate::automix::Points::Done);
                }
                it
            }),
        }
    }

    /// La colonne. Rend ce qui est à placer sans passer par la souris : double-clic ou clic droit.
    /// `focus` est le rang du clip choisi, `swap` dit s'il peut être remplacé.
    pub(crate) fn show(&mut self, ui: &mut Ui, songs: &[Song], jingles: &[Jingle], h: f32, focus: usize, swap: bool, locked: bool) -> Option<(PlaylistItem, Drop)> {
        let mut put = None;
        ui.vertical(|ui| {
            ui.set_width(LIB_W);
            ui.spacing_mut().item_spacing.y = 6.0;
            let top = ui.cursor().top();
            segmented(ui, &[(Tab::Songs, t!("Chansons")), (Tab::Jingles, t!("Jingles")), (Tab::Files, t!("Fichiers"))], &mut self.tab, LIB_W, 3);
            field(ui, &mut self.q, LIB_W, t!("Recherche"), false);
            let go = btn(ui, Look::Neutral, &tf!("{G_FOLDER}  Importer des fichiers"), vec2(LIB_W, 30.0), true)
                .on_hover_text(if cfg!(windows) { t!("On peut aussi les glisser ici depuis l'explorateur de Windows") } else { t!("On peut aussi les glisser ici depuis un dossier ouvert") })
                .clicked();
            if let Some(files) = crate::pick::audio("mix_lib").files(go) {
                self.add_files(files);
            }
            self.search(songs, jingles);
            let room = (h - (ui.cursor().top() - top)).max(60.0);
            if self.hits.is_empty() {
                note(ui, if self.tab == Tab::Files && self.files.is_empty() { t!("Aucun fichier importé pour l'instant.") } else { t!("Aucun résultat.") });
                return;
            }
            ui.spacing_mut().item_spacing.y = 0.0;
            let tab = self.tab;
            let area = egui::ScrollArea::vertical().id_salt(("mix_lib", tab as u8)).max_height(room).auto_shrink([false, false]).drag_to_scroll(false);
            area.show_rows(ui, ROW, self.hits.len(), |ui, range| {
                for n in range {
                    let Some(&i) = self.hits.get(n) else { continue };
                    let item = self.item(i, songs, jingles);
                    let (kind, lead, main, len) = match tab {
                        Tab::Songs => songs.get(i).map(|s| (ItemKind::Song, s.artist.clone(), s.title.clone(), s.marks.end - s.marks.start)),
                        Tab::Jingles => jingles.get(i).map(|j| (ItemKind::Jingle, j.group.clone(), j.title.clone(), j.length())),
                        Tab::Files => self.files.get(i).map(|f| (ItemKind::File, String::new(), short_name(&f.path), item.as_ref().map(|i| i.length()).or(f.len).unwrap_or(-1.0))),
                    }
                    .unwrap_or((ItemKind::File, String::new(), String::new(), 0.0));
                    let ready = item.is_some() && !locked;
                    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
                    let resp = ui.interact(r, egui::Id::new(("mix_lib_row", tab as u8, i)), Sense::click_and_drag());
                    let p = ui.painter();
                    if resp.hovered() || resp.dragged() {
                        p.rect_filled(r.shrink2(vec2(0.0, 1.0)), 6.0, CARD());
                    }
                    draw_glyph(p, Rect::from_min_size(r.min, vec2(26.0, ROW)), kind_icon(kind), 15.0);
                    let text = r.with_min_x(r.left() + 20.0).with_max_x(r.right() - 48.0);
                    let c = if ready { TEXT() } else { FAINT() };
                    if lead.is_empty() {
                        left(p, text, &main, bold(12.0), c);
                    } else {
                        left(p, text.with_max_y(r.center().y + 1.0), &main, bold(12.0), c);
                        left(p, text.with_min_y(r.center().y), &lead, reg(11.0), MUTED());
                    }
                    let d = if len < 0.0 { "...".to_string() } else if len == 0.0 { t!("illisible").into() } else { fmt_ms(len) };
                    p.text(pos2(r.right() - 6.0, r.center().y), Align2::RIGHT_CENTER, d, mono(10.5), MUTED());

                    let Some(item) = item.filter(|_| ready) else { continue };
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                    }
                    if resp.drag_started_by(egui::PointerButton::Primary) {
                        self.carry = Some(item.clone());
                    }
                    if double_click(ui, &resp) {
                        put = Some((item.clone(), Drop::Insert(focus + 1)));
                    }
                    resp.context_menu(|ui| {
                        compact_menu(ui, 230.0);
                        if self.wall {
                            if menu_row(ui, tinted(Icon::Insert), t!("Placer dans la case choisie"), true) {
                                put = Some((item.clone(), Drop::Insert(focus)));
                                ui.close_menu();
                            }
                            return;
                        }
                        for (g, label, to, on) in [
                            (tinted(Icon::Insert), t!("Insérer avant le clip choisi"), Drop::Insert(focus), true),
                            (tinted(Icon::Insert), t!("Insérer après le clip choisi"), Drop::Insert(focus + 1), true),
                            (tinted(Icon::Shuffle), t!("Remplacer le clip choisi"), Drop::Replace(focus), swap),
                            (tinted(Icon::Bed), t!("Fond sonore sous le clip choisi"), Drop::Bed(focus), true),
                        ] {
                            if menu_row(ui, g, label, on) {
                                put = Some((item.clone(), to));
                                ui.close_menu();
                            }
                        }
                    });
                }
            });
        });
        if self.carry.is_some() && locked {
            self.carry = None;
        }
        put
    }

    /// Étiquette qui suit la souris pendant qu'on tire un fichier.
    pub(crate) fn ghost(&self, ui: &Ui, pt: egui::Pos2) {
        let Some(it) = &self.carry else { return };
        let (a, t) = names(&it.title);
        let name = if a.is_empty() { t } else { format!("{a} - {t}") };
        let p = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("mix_lib_ghost")));
        let r = Rect::from_min_size(pt + vec2(12.0, 8.0), vec2(230.0, 28.0));
        p.rect_filled(r, 6.0, ACCENT());
        left(&p, r, &name, bold(12.0), ON_ACCENT());
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    }

    pub(crate) fn toggle(&mut self, ui: &mut Ui) {
        let look = if self.open { Look::Primary } else { Look::Neutral };
        if btn(ui, look, &tf!("{G_FOLDER}  Fichiers"), vec2(0.0, 30.0), true).on_hover_text(t!("Chansons, jingles et fichiers à glisser dans le mix")).clicked() {
            self.open = !self.open;
            self.carry = None;
        }
    }
}
