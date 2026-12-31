//! Cartoucheur : une grille de sons à lancer d'un appui, en fenêtre ou en plein écran, et des
//! banques de cartouches à charger d'un clic.
//!
//! Deux modes. À l'antenne, un appui joue la case. En édition, on y dépose des sons, on les déplace
//! et on règle leurs points.

use crate::app::{is_audio, App};
use crate::audio::{detect_trim, Ram};
use crate::controls::{key_label, pad_label};
use crate::dialog::dialog;
use crate::engine::{Engine, Role};
use crate::mix_lib::{MixLib, LIB_W};
use crate::model::*;
use crate::theme::*;
use crate::widgets::{self, compact_menu, draw_glyph, ink_on, menu_row, tinted, Icon};
use crate::windows::Preview;
use egui::{pos2, vec2, Align2, Color32, Key, Modifiers, Rect, RichText, Sense, Stroke, Ui};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

/// Couleurs proposées, reprises de CartWall.
const COLORS: [u32; 15] = [
    0x164e63, 0x1e3a5f, 0x312e81, 0x4c1d95, 0x701a75, 0x7f1d1d, 0x78350f, 0x14532d, 0x134e4a, 0x10b981, 0x3b82f6, 0x8b5cf6, 0xf59e0b, 0xef4444, 0xec4899,
];
/// La case clignote quand il reste moins de temps que cela.
const ALERT: f64 = 5.0;
const GAP: f32 = 8.0;
/// Hauteur du spectre de la dernière cartouche lancée.
const STRIP_H: f32 = 86.0;
/// Hauteur du bandeau de réglages, dont les boutons passent à la ligne sur une petite fenêtre.
const EDIT_H: f32 = 218.0;
/// Un son plus long est lu sur le disque plutôt que gardé en mémoire.
const RAM_SECS: f64 = 90.0;

#[derive(Default)]
pub struct Wall {
    edit: bool,
    sel: usize,
    lib: MixLib,
    /// Case qu'on déplace à la souris.
    moving: Option<usize>,
    /// En attente d'une touche ou d'un bouton MIDI pour la case choisie.
    capture: bool,
    /// Suppression de la banque à confirmer.
    ask_delete: bool,
    /// Un menu était ouvert : le clic qui le ferme ne doit rien lancer.
    menu: bool,
    /// Durée des fichiers vérifiés ; `None` : introuvable ou illisible.
    seen: HashMap<String, Option<f64>>,
    asked: HashSet<String>,
    check: Option<Receiver<(String, Option<f64>)>>,
    ram: HashMap<String, Arc<Ram>>,
    preview: Preview,
    /// Case, fichier et durée affichés par la forme d'onde, partie visible, et point tenu à la souris.
    wave: Option<(u64, String, f64)>,
    zoom: (f64, f64),
    held: Option<Point>,
    /// À enregistrer en quittant l'édition.
    dirty: bool,
    /// Banque affichée ; banque et case qui attendent les fichiers en cours de choix.
    shown_bank: usize,
    pick_at: (usize, usize),
    /// Dernière recherche des fichiers introuvables : un disque réseau peut revenir.
    again: Option<std::time::Instant>,
    /// Dernière case vidée ou remplacée : banque, case, contenu d'avant.
    undo: Option<(u64, usize, Cart)>,
}

/// Clé du choix de fichiers du cartoucheur.
const WALL: &str = "wall";

impl Wall {
    pub fn learning(&self) -> bool {
        self.capture
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Point {
    Start,
    End,
}

fn rgb(c: u32) -> [u8; 3] {
    [(c >> 16) as u8, (c >> 8) as u8, c as u8]
}

fn color(c: &Cart) -> Color32 {
    c.color.map_or(RAISED(), |[r, g, b]| Color32::from_rgb(r, g, b))
}

/// Temps restant ou durée : « 0:07 », « 1:02:09 ».
fn clock(secs: f64) -> String {
    let s = secs.max(0.0).ceil() as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

/// Écriture d'un raccourci. Rien pour les touches réservées à la fenêtre.
pub(crate) fn key_name(key: Key, m: Modifiers) -> Option<String> {
    if matches!(key, Key::Escape | Key::F11) {
        return None;
    }
    let mut s = String::new();
    for (on, t) in [(m.ctrl || m.command, "Ctrl+"), (m.alt, "Alt+"), (m.shift, "Maj+")] {
        if on {
            s += t;
        }
    }
    Some(s + key.name())
}

impl Database {
    /// Rang de la banque chargée. La première est créée avec les sons de l'ancien cartoucheur.
    pub fn open_bank(&mut self) -> usize {
        if self.cart_banks.is_empty() {
            let mut carts = std::mem::take(&mut self.carts);
            carts.retain(|c| !c.is_empty());
            carts.iter_mut().for_each(|c| c.id = self.new_id());
            let id = self.new_id();
            self.cart_banks.push(CartBank { id, name: t!("Ma banque").into(), carts, ..Default::default() });
        }
        let i = self.cart_banks.iter().position(|b| b.id == self.cart_bank).unwrap_or(0);
        self.cart_bank = self.cart_banks[i].id;
        let n = self.cart_banks[i].shown();
        if self.cart_banks[i].carts.len() < n {
            self.cart_banks[i].carts.resize(n, Cart::default());
        }
        i
    }

    /// Cartouche tirée d'un objet de la colonne : elle part du Début de la fiche et va au bout du
    /// fichier. Le Next et le fondu de la fiche sont repris pour qui préfère s'y arrêter.
    fn cart_from(&mut self, it: &PlaylistItem) -> Cart {
        let song = it.song_id.and_then(|id| self.song(id));
        let (name, duration) = match (song, it.kind) {
            (Some(s), _) => (if s.artist.is_empty() { s.title.clone() } else { format!("{} - {}", s.artist, s.title) }, s.duration),
            (_, ItemKind::Jingle) => (it.title.clone(), self.jingles.iter().find(|j| j.path == it.path).map_or(0.0, |j| j.duration)),
            _ => (stem(&it.title), it.marks.end),
        };
        Cart {
            id: self.new_id(),
            name,
            path: it.path.clone(),
            duration,
            kind: it.kind,
            start: it.marks.start,
            end: it.marks.end,
            fade_out: it.fade_out,
            volume: it.volume,
            lufs: it.lufs,
            peak: it.peak,
            ..Default::default()
        }
    }

    fn cart_from_file(&mut self, path: &std::path::Path) -> Cart {
        let path = path.to_string_lossy().to_string();
        Cart { id: self.new_id(), name: stem(&path), path, ..Default::default() }
    }
}

fn stem(p: &str) -> String {
    crate::files::stem(p)
}

impl CartBank {
    /// Place des sons à partir de la case `at`. Un seul son remplace celui de la case ; plusieurs ne
    /// vont que dans des cases vides. Rend la dernière case remplie, et le nombre de sons sans place.
    fn place(&mut self, at: usize, mut new: Vec<Cart>) -> (Option<usize>, usize) {
        let n = self.shown().min(self.carts.len());
        if new.len() == 1 && at < n {
            let old = &self.carts[at];
            // La place garde sa couleur, sa touche et son bouton.
            let c = Cart { color: old.color, key: old.key.clone(), pad: old.pad.clone(), ..new.remove(0) };
            self.carts[at] = c;
            return (Some(at), 0);
        }
        let mut last = None;
        let mut new = new.into_iter();
        for i in at..n {
            if self.carts[i].is_empty() {
                let Some(c) = new.next() else { break };
                self.carts[i] = Cart { color: self.carts[i].color, key: self.carts[i].key.clone(), pad: self.carts[i].pad.clone(), ..c };
                last = Some(i);
            }
        }
        (last, new.count())
    }

    fn free(&self) -> Option<usize> {
        self.carts.iter().take(self.shown()).position(Cart::is_empty)
    }
}

/// Souris dans la fenêtre pendant un dépôt depuis l'explorateur : Windows ne la signale pas à egui.
#[cfg(windows)]
fn drop_pos(ui: &Ui) -> Option<egui::Pos2> {
    use windows_sys::Win32::{Foundation::POINT, UI::WindowsAndMessaging::GetCursorPos};
    let mut p = POINT { x: 0, y: 0 };
    // SAFETY: `p` est un POINT valide, que la fonction remplit.
    if unsafe { GetCursorPos(&mut p) } == 0 {
        return None;
    }
    let ppp = ui.ctx().pixels_per_point();
    let o = ui.input(|i| i.viewport().inner_rect)?.min;
    Some(pos2(p.x as f32 / ppp - o.x, p.y as f32 / ppp - o.y))
}
#[cfg(not(windows))]
fn drop_pos(ui: &Ui) -> Option<egui::Pos2> {
    ui.input(|i| i.pointer.latest_pos())
}

/// Ce qu'on a demandé pendant l'affichage, exécuté ensuite.
enum Do {
    Press(usize),
    Put(usize, Vec<Cart>),
    Edit(usize),
    Swap(usize, usize),
    Clear(usize),
}

impl App {
    pub(crate) fn carts_window(&mut self, ctx: &egui::Context) {
        if !self.w.carts {
            return;
        }
        let mut w = std::mem::take(&mut self.w.wall);
        let mut open = true;
        self.watch_files(&mut w);
        dialog(t!("Cartoucheur"), vec2(1180.0, 760.0)).id(egui::Id::new("carts")).standalone().resizable(vec2(1000.0, 640.0)).open(&mut open).show(ctx, |ui| self.wall(ui, &mut w));
        self.w.wall = w;
        if !open {
            self.toggle_carts();
        }
    }

    /// Ouvre ou ferme le cartoucheur, d'où que vienne la demande : fermé, il n'écoute plus rien et ses réglages sont sauvés.
    pub(crate) fn toggle_carts(&mut self) {
        self.w.carts = !self.w.carts;
        if self.w.carts {
            return;
        }
        let w = &mut self.w.wall;
        w.preview.stop();
        (w.edit, w.capture, w.moving) = (false, false, None);
        w.lib.carry = None;
        if std::mem::take(&mut w.dirty) {
            self.save();
        }
    }

    /// Vérifie les fichiers de la banque et ouvre d'avance ceux qui en ont besoin, sans bloquer.
    fn watch_files(&mut self, w: &mut Wall) {
        let b = self.db.open_bank();
        let bank = &mut self.db.cart_banks[b];
        if let Some(rx) = &w.check {
            loop {
                match rx.try_recv() {
                    Ok((p, d)) => {
                        w.seen.insert(p, d);
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(_) => {
                        w.check = None;
                        break;
                    }
                }
            }
        }
        if w.check.is_none() && w.again.is_none_or(|t| t.elapsed().as_secs() >= 15) {
            w.again = Some(std::time::Instant::now());
            w.asked.retain(|p| !matches!(w.seen.get(p), Some(None)));
        }
        if w.check.is_none() {
            let new: Vec<(String, f64)> = bank.carts.iter().filter(|c| !c.is_empty() && !w.asked.contains(&c.path)).map(|c| (c.path.clone(), c.duration)).collect();
            if !new.is_empty() {
                w.asked.extend(new.iter().map(|n| n.0.clone()));
                let (tx, rx) = channel();
                w.check = Some(rx);
                std::thread::spawn(move || {
                    for (path, known) in new {
                        let real = if crate::files::exists(&path) { Some(path.clone()) } else { crate::audio::find_moved(&path) };
                        let len = real.and_then(|p| if known > 0.0 { Some(known) } else { crate::audio::quick_duration(&p) });
                        if tx.send((path, len)).is_err() {
                            return;
                        }
                    }
                });
            }
        }
        for c in bank.carts.iter_mut().filter(|c| c.duration <= 0.0) {
            if let Some(Some(d)) = w.seen.get(&c.path) {
                c.duration = *d;
                if c.end <= 0.0 {
                    c.end = *d;
                }
                // Déjà à l'antenne, elle ne savait pas encore où finit son tour.
                if *d > 0.0 {
                    self.engine.cart_changed(c);
                }
            }
        }
        // Un MP3 ou un WAV part aussitôt du disque ; les autres formats sont décodés, un à la fois.
        w.ram.retain(|p, _| bank.carts.iter().any(|c| c.path == *p));
        if w.ram.values().all(|r| r.settled()) {
            let slow = |c: &&Cart| {
                let p = c.path.to_lowercase();
                !c.is_empty() && !p.ends_with(".mp3") && !p.ends_with(".wav") && c.duration > 0.0 && c.duration < RAM_SECS && !w.ram.contains_key(&c.path)
            };
            if let Some(c) = bank.carts.iter().find(slow) {
                let r = Ram::prepare(&c.path);
                w.ram.insert(c.path.clone(), r);
            }
        }
        if self.db.settings.normalize_enabled {
            for c in self.db.cart_banks[b].carts.iter().filter(|c| c.lufs.is_none() && !c.is_empty()) {
                self.loudness.request(&c.path);
            }
        }
    }

    fn wall(&mut self, ui: &mut Ui, w: &mut Wall) {
        let b = self.db.open_bank();
        w.lib.wall = true;
        w.sel = w.sel.min(self.db.cart_banks[b].shown() - 1);
        let full = ui.input(|i| i.viewport().fullscreen.unwrap_or(false));
        let mut todo: Vec<Do> = vec![];
        self.wall_keys(ui, w, b, full, &mut todo);

        let all = ui.available_rect_before_wrap();
        let head = if w.edit { 78.0 } else { 38.0 };
        let foot = 52.0;
        ui.allocate_new_ui(egui::UiBuilder::new().id_salt("wall_head").max_rect(all.with_max_y(all.top() + head)), |ui| self.wall_head(ui, w, full));
        // Les onglets peuvent avoir changé de banque.
        let b = self.db.open_bank();
        w.sel = w.sel.min(self.db.cart_banks[b].shown() - 1);

        w.shown_bank = b;
        if let Some(files) = crate::pick::audio(WALL).files(false).filter(|_| w.pick_at.0 == b) {
            let carts = files.iter().map(|p| self.db.cart_from_file(p)).collect();
            todo.push(Do::Put(w.pick_at.1, carts));
        }

        let mut body = Rect::from_min_max(pos2(all.left(), all.top() + head + 6.0), pos2(all.right(), all.bottom() - foot - 6.0));
        if w.edit {
            w.lib.measure(&mut self.analyzer);
            let col = Rect::from_min_size(body.min, vec2(LIB_W, body.height()));
            let picked = ui.allocate_new_ui(egui::UiBuilder::new().id_salt("wall_lib").max_rect(col), |ui| w.lib.show(ui, &self.db.songs, &self.db.jingles, col.height(), w.sel, true, false)).inner;
            if let Some((it, _)) = picked {
                todo.push(Do::Put(w.sel, vec![self.db.cart_from(&it)]));
            }
            body.min.x += LIB_W + 14.0;
            let edit = body.with_min_y((body.bottom() - if body.width() < 900.0 { EDIT_H + 34.0 } else { EDIT_H }).max(body.top() + 120.0));
            body.max.y = edit.top() - 10.0;
            ui.painter().rect_filled(edit, 10.0, CARD());
            ui.allocate_new_ui(egui::UiBuilder::new().id_salt("wall_edit").max_rect(edit.shrink(12.0)), |ui| self.wall_edit(ui, w, b, &mut todo));
        }
        if !w.edit {
            self.wall_strip(ui, b, body.with_max_y(body.top() + STRIP_H));
            body.min.y += STRIP_H + GAP;
        }
        self.wall_grid(ui, w, b, body, &mut todo);
        let bar = all.with_min_y(all.bottom() - foot);
        ui.allocate_new_ui(egui::UiBuilder::new().id_salt("wall_foot").max_rect(bar), |ui| self.wall_foot(ui, w, b, bar));

        if w.capture {
            self.capture_box(ui, w, b, all);
        }
        for t in todo {
            self.wall_do(w, b, t);
        }
    }

    fn wall_do(&mut self, w: &mut Wall, b: usize, what: Do) {
        match what {
            Do::Press(i) => {
                let bank = &self.db.cart_banks[b];
                let (overlap, again) = (bank.overlap, bank.again);
                let Some(c) = bank.carts.get(i).filter(|c| !c.is_empty()).cloned() else { return };
                // Une capture montre les cases en lecture, mais sans son.
                if let (None, Some(e)) = (&self.screenshot, &self.cart_out.error) {
                    self.status = e.clone();
                    return;
                }
                let gone = matches!(w.seen.get(&c.path), Some(None)) && self.engine.cart_deck(c.id).is_none();
                if gone || !self.engine.press_cart(&self.cart_out, &c, overlap, again, w.ram.get(&c.path).cloned()) {
                    self.status = tf!("Cartouche « {} » : fichier introuvable ou illisible", c.name);
                    w.seen.insert(c.path.clone(), None);
                }
            }
            Do::Put(at, carts) => {
                let n = carts.len();
                // Un fichier remis en place est vérifié de nouveau.
                for c in &carts {
                    if matches!(w.seen.get(&c.path), Some(None)) {
                        w.seen.remove(&c.path);
                        w.asked.remove(&c.path);
                    }
                }
                let bank = &mut self.db.cart_banks[b];
                let old = bank.carts.get(at).filter(|c| !c.is_empty()).map(|c| c.id);
                if n == 1 && old.is_some() {
                    w.undo = Some((bank.id, at, bank.carts[at].clone()));
                }
                let (last, lost) = bank.place(at, carts);
                // Remplacée pendant qu'elle joue : elle n'aurait plus de case pour l'arrêter.
                if let Some(id) = old.filter(|id| bank.carts.iter().all(|c| c.id != *id)) {
                    self.engine.stop_cart(id);
                }
                self.status = match lost {
                    0 => tf!("{n} son(s) ajouté(s) au cartoucheur"),
                    _ => tf!("{} son(s) ajouté(s), {lost} sans place : agrandissez la grille ou videz des cases", n - lost),
                };
                if let Some(l) = last {
                    w.sel = l;
                }
                w.dirty = true;
            }
            Do::Edit(i) => (w.edit, w.sel) = (true, i),
            Do::Swap(a, z) => {
                self.db.cart_banks[b].carts.swap(a, z);
                (w.sel, w.dirty) = (z, true);
            }
            Do::Clear(i) => {
                // Une cartouche en boucle jouerait encore, sans plus de case pour l'arrêter.
                self.engine.stop_cart(self.db.cart_banks[b].carts[i].id);
                let id = self.db.cart_banks[b].id;
                let c = &mut self.db.cart_banks[b].carts[i];
                let old = std::mem::replace(c, Cart { color: c.color, ..Default::default() });
                self.status = tf!("Case {} vidée : « {} »", i + 1, old.name);
                w.undo = Some((id, i, old));
                w.dirty = true;
            }
        }
    }

    fn wall_keys(&mut self, ui: &Ui, w: &mut Wall, b: usize, full: bool, todo: &mut Vec<Do>) {
        let keys: Vec<(Key, Modifiers)> = ui.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. } => Some((*key, *modifiers)),
                    _ => None,
                })
                .collect()
        });
        for (key, m) in keys {
            if w.capture {
                if let Some(name) = key_name(key, m) {
                    let bank = &mut self.db.cart_banks[b];
                    // Une touche ne commande qu'une case.
                    bank.carts.iter_mut().filter(|c| c.key == name).for_each(|c| c.key.clear());
                    bank.carts[w.sel].key = name;
                    w.dirty = true;
                }
                w.capture = false;
                continue;
            }
            match key {
                Key::F11 => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Fullscreen(!full)),
                Key::Escape if full => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Fullscreen(false)),
                _ if ui.ctx().wants_keyboard_input() => {}
                _ => {
                    let Some(n) = key_name(key, m) else { continue };
                    let bank = &self.db.cart_banks[b];
                    if let Some(i) = bank.carts.iter().take(bank.shown()).position(|c| c.key == n && !c.is_empty()) {
                        // En édition, comme un clic : rien ne part à l'antenne.
                        if !w.edit {
                            todo.push(Do::Press(i));
                        }
                    } else if let Some(c) = self.control_key(&n) {
                        self.control_do(c);
                    }
                }
            }
        }
    }

    fn capture_box(&mut self, ui: &mut Ui, w: &mut Wall, b: usize, all: Rect) {
        egui::Area::new(egui::Id::new("wall_key")).order(egui::Order::Foreground).fixed_pos(all.center() - vec2(170.0, 60.0)).show(ui.ctx(), |ui| {
            window_frame().show(ui, |ui| {
                ui.set_width(340.0);
                heading(ui, t!("Appuyez sur une touche ou un bouton MIDI"));
                note(ui, t!("La touche seule, ou avec Ctrl, Alt ou Maj. Échap pour annuler."));
                let c = &self.db.cart_banks[b].carts[w.sel];
                if let Some(p) = &c.pad {
                    small_label(ui, &tf!("Bouton actuel : {}", pad_label(p)));
                }
                if !self.db.settings.midi {
                    small_label(ui, t!("MIDI désactivé dans Configuration > Raccourcis et MIDI"));
                }
                ui.horizontal(|ui| {
                    if push(ui, t!("Annuler")) {
                        w.capture = false;
                    }
                    if btn(ui, Look::Neutral, t!("Retirer la touche"), vec2(0.0, 30.0), !self.db.cart_banks[b].carts[w.sel].key.is_empty()).clicked() {
                        self.db.cart_banks[b].carts[w.sel].key.clear();
                        (w.capture, w.dirty) = (false, true);
                    }
                    if btn(ui, Look::Neutral, t!("Retirer le bouton"), vec2(0.0, 30.0), self.db.cart_banks[b].carts[w.sel].pad.is_some()).clicked() {
                        self.db.cart_banks[b].carts[w.sel].pad = None;
                        (w.capture, w.dirty) = (false, true);
                    }
                });
            });
        });
    }

    // ------------------------------------------------------------ haut : banques

    fn wall_head(&mut self, ui: &mut Ui, w: &mut Wall, full: bool) {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            let h = vec2(0.0, 34.0);
            if btn(ui, Look::Neutral, if full { t!("Quitter le plein écran") } else { t!("Plein écran") }, h, true).on_hover_text("F11").clicked() {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Fullscreen(!full));
            }
            let (look, label) = if w.edit { (Look::Primary, t!("Terminer l'édition")) } else { (Look::Neutral, t!("Modifier")) };
            if btn(ui, look, label, h, true).on_hover_text(t!("Ajouter des sons, les déplacer, régler leurs points")).clicked() {
                w.edit = !w.edit;
                w.ask_delete = false;
                if !w.edit {
                    w.preview.stop();
                    w.lib.carry = None;
                    if std::mem::take(&mut w.dirty) {
                        self.save();
                    }
                }
            }
            let here = self.db.open_bank();
            let here = self.db.cart_banks[here].id;
            if let Some((_, _, old)) = w.undo.as_ref().filter(|u| u.0 == here) {
                let tip = tf!("Remettre « {} » dans sa case", old.name);
                if btn(ui, Look::Neutral, G_UNDO, vec2(34.0, 34.0), true).on_hover_text(tip).clicked() {
                    let b = self.db.open_bank();
                    if let Some((_, i, old)) = w.undo.take() {
                        if let Some(c) = self.db.cart_banks[b].carts.get_mut(i) {
                            self.engine.stop_cart(c.id);
                            *c = old;
                            (w.sel, w.dirty) = (i, true);
                        }
                    }
                }
            }
            ui.add_space(8.0);
            // Une banque par onglet : un clic la charge. Ce qui joue continue.
            let mut pick = None;
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                egui::ScrollArea::horizontal().id_salt("wall_banks").max_height(38.0).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for bank in &self.db.cart_banks {
                            let name = if bank.name.trim().is_empty() { t!("(sans nom)") } else { bank.name.trim() };
                            let on = bank.id == self.db.cart_bank;
                            if chip(ui, name, on, h) && !on {
                                pick = Some(bank.id);
                            }
                        }
                    });
                });
            });
            if let Some(id) = pick {
                self.load_bank(w, id);
            }
        });
        if !w.edit {
            return;
        }
        let b = self.db.open_bank();
        ui.horizontal(|ui| {
            let mut act = 0;
            small_label(ui, t!("Banque"));
            w.dirty |= field(ui, &mut self.db.cart_banks[b].name, 170.0, t!("Nom de l'animateur..."), false).changed();
            for (k, (label, tip)) in [(t!("Nouvelle banque"), t!("Une grille vide")), (t!("Dupliquer"), t!("Une copie de cette banque"))].into_iter().enumerate() {
                if btn(ui, Look::Neutral, label, vec2(0.0, 28.0), true).on_hover_text(tip).clicked() {
                    act = k + 1;
                }
            }
            let (look, label) = if w.ask_delete { (Look::Danger, t!("Confirmer la suppression")) } else { (Look::Neutral, t!("Supprimer")) };
            if btn(ui, look, label, vec2(0.0, 28.0), self.db.cart_banks.len() > 1).on_hover_text(t!("La banque seulement : les fichiers audio restent sur le disque")).clicked() {
                act = if w.ask_delete { 3 } else { 4 };
            }
            if w.ask_delete && push(ui, t!("Garder")) {
                w.ask_delete = false;
            }
            ui.add_space(10.0);
            let bank = &mut self.db.cart_banks[b];
            small_label(ui, t!("Grille"));
            w.dirty |= ui.add(egui::DragValue::new(&mut bank.cols).range(1..=12).suffix(t!(" colonnes"))).changed();
            w.dirty |= ui.add(egui::DragValue::new(&mut bank.rows).range(1..=10).suffix(t!(" rangées"))).changed();
            if bank.hidden() > 0 {
                ui.label(RichText::new(tf!("{} son(s) hors de la grille", bank.hidden())).font(reg(11.5)).color(WARN()));
            }
            match act {
                1 | 2 => {
                    let id = self.db.new_id();
                    let new = if act == 1 {
                        CartBank { id, name: t!("Nouvelle banque").into(), ..Default::default() }
                    } else {
                        let mut new = self.db.cart_banks[b].clone();
                        (new.id, new.name) = (id, tf!("{} (copie)", new.name));
                        new.carts.iter_mut().filter(|c| !c.is_empty()).for_each(|c| c.id = self.db.new_id());
                        new
                    };
                    self.db.cart_banks.insert(b + 1, new);
                    self.load_bank(w, id);
                }
                3 => {
                    for c in self.db.cart_banks.remove(b).carts.iter().filter(|c| !c.is_empty()) {
                        self.engine.stop_cart(c.id);
                    }
                    let id = self.db.cart_banks[b.saturating_sub(1)].id;
                    self.load_bank(w, id);
                }
                4 => w.ask_delete = true,
                _ => {}
            }
        });
    }

    /// Change de banque sans passer par la fenêtre.
    pub(crate) fn wall_bank(&mut self, id: u64) {
        let mut w = std::mem::take(&mut self.w.wall);
        if self.db.cart_bank != id {
            self.load_bank(&mut w, id);
        }
        self.w.wall = w;
    }

    fn load_bank(&mut self, w: &mut Wall, id: u64) {
        self.db.cart_bank = id;
        w.preview.stop();
        (w.sel, w.ask_delete, w.moving, w.capture) = (0, false, None, false);
        // Un fichier absent la dernière fois est cherché de nouveau.
        w.seen.retain(|_, d| d.is_some());
        w.asked.retain(|p| w.seen.contains_key(p));
        w.check = None;
        self.save();
    }

    // ------------------------------------------------------------ dernière cartouche lancée

    /// Celle qui joue ou qui est en pause, même si elle vient d'une autre banque.
    fn last_cart(&self) -> Option<Last> {
        let mut on = self.engine.decks.iter().rev().filter(|d| d.role == Role::Cart && !d.fading());
        let d = on.next()?;
        let others = on.count();
        let cart = self.db.cart_banks.iter().flat_map(|b| &b.carts).find(|c| c.id == d.item.uid);
        let stop = d.cart_stop();
        let rem = stop.map(|t| (t - d.heard_at()).max(0.0));
        Some(Last {
            name: if others > 0 { format!("{}  (+{others})", d.item.title) } else { d.item.title.clone() },
            path: d.item.path.clone(),
            time: if d.held() { t!("PAUSE").into() } else { rem.map_or(String::new(), |r| format!("-{}", clock(r))) },
            hot: rem.is_some_and(|r| r <= ALERT) && !d.held() && !d.endless(),
            from: d.item.marks.start,
            to: stop.unwrap_or(d.item.marks.end),
            pos: d.heard_at(),
            color: cart.and_then(|c| c.color).map(|[r, g, b]| Color32::from_rgb(r, g, b)),
        })
    }

    /// Spectre de la dernière cartouche lancée, dessiné comme celui de l'automate.
    fn wall_strip(&mut self, ui: &Ui, b: usize, r: Rect) {
        // Les spectres de la banque sont prêts avant le premier appui.
        let bank = &self.db.cart_banks[b];
        self.analyzer.ahead(bank.carts.iter().take(bank.shown()).filter(|c| !c.is_empty()).map(|c| c.path.as_str()));
        let p = ui.painter().with_clip_rect(r);
        p.rect_filled(r, 8.0, CARD());
        let Some(l) = self.last_cart() else {
            center(&p, r, t!("Aucune cartouche en lecture"), reg(13.0), FAINT());
            return;
        };
        if let Some(c) = l.color {
            p.rect_filled(r.with_max_x(r.left() + 6.0), 3.0, c);
        }
        let time = Rect::from_min_max(pos2(r.right() - 170.0, r.top()), pos2(r.right() - 14.0, r.bottom()));
        cell(&p, time, &l.time, bold(36.0), if l.hot { REC_HOVER() } else { TEXT() }, Align2::RIGHT_CENTER);
        let body = Rect::from_min_max(r.min + vec2(16.0, 6.0), pos2(time.left() - 10.0, r.bottom() - 8.0));
        let line = body.with_max_y(body.top() + 20.0);
        left(&p, line.with_max_x(line.right() - 130.0), &l.name, bold(15.0), TEXT());
        let heard = |t: f64| (t - l.from).max(0.0);
        cell(&p, line, &format!("{} / {}", hms(heard(l.pos)), hms(heard(l.to))), mono(11.5), SOFT(), Align2::RIGHT_CENTER);
        let wave = body.with_min_y(line.bottom() + 3.0);
        p.rect_filled(wave, 4.0, FIELD());
        if let Some(a) = self.analyzer.get(&l.path, 1.0) {
            widgets::waveform(&p, wave.shrink2(vec2(0.0, 3.0)), &a.peaks, l.from, l.to, l.pos, ACCENT_TEXT(), FAINT());
        }
        let x = wave.left() + ((l.pos - l.from) / (l.to - l.from).max(0.01)).clamp(0.0, 1.0) as f32 * wave.width();
        p.line_segment([pos2(x, wave.top()), pos2(x, wave.bottom())], Stroke::new(2.0_f32, TEXT()));
    }

    // ------------------------------------------------------------ bas : règles, décompte, arrêt

    fn wall_foot(&mut self, ui: &mut Ui, w: &mut Wall, b: usize, bar: Rect) {
        let edit = w.edit;
        ui.painter().rect_filled(bar, 8.0, FIELD());
        let stop = Rect::from_min_max(pos2(bar.right() - 150.0, bar.top() + 5.0), bar.max - vec2(5.0, 5.0));
        let resp = ui.interact(stop, ui.id().with("stop_all"), Sense::click());
        let any = self.engine.decks.iter().any(|d| d.role == Role::Cart && !d.fading());
        let c = if !any { RAISED() } else if resp.hovered() { REC_HOVER() } else { REC() };
        ui.painter().rect_filled(stop, 7.0, c);
        center(ui.painter(), stop, t!("STOP TOUT"), bold(15.0), if any { Color32::WHITE } else { FAINT() });
        if resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) {
            self.engine.stop_carts(None);
        }

        // En édition, le spectre du haut laisse sa place : la dernière cartouche lancée est ici.
        let mut left_edge = stop.left() - 14.0;
        if let Some(l) = self.last_cart().filter(|_| edit) {
            let g = ui.painter().layout_no_wrap(l.time, bold(26.0), if l.hot { REC_HOVER() } else { TEXT() });
            left_edge -= g.size().x;
            ui.painter().galley(pos2(left_edge, bar.center().y - g.size().y / 2.0), g, TEXT());
            let r = Rect::from_min_max(pos2((bar.left() + 520.0).min(left_edge - 20.0), bar.top()), pos2(left_edge - 10.0, bar.bottom()));
            widgets_right(ui, r, &l.name);
        }
        let opts = bar.with_max_x((bar.left() + 520.0).min(left_edge)).shrink2(vec2(12.0, 9.0));
        let bank = &mut self.db.cart_banks[b];
        let before = (bank.overlap, bank.again);
        ui.allocate_new_ui(egui::UiBuilder::new().id_salt("wall_rules").max_rect(opts), |ui| {
            ui.horizontal_centered(|ui| {
                check(ui, &mut bank.overlap, t!("Superposer les sons"));
                ui.add_space(6.0);
                small_label(ui, t!("2e appui"));
                segmented(ui, &[(Again::Stop, t!("Arrêter")), (Again::Pause, t!("Pause")), (Again::Restart, t!("Relancer"))], &mut bank.again, 230.0, 3);
            });
        });
        w.dirty |= before != (bank.overlap, bank.again);
    }

    // ------------------------------------------------------------ grille

    fn wall_grid(&mut self, ui: &mut Ui, w: &mut Wall, b: usize, area: Rect, todo: &mut Vec<Do>) {
        if let Some(e) = self.cart_out.error.as_ref().filter(|_| self.screenshot.is_none()) {
            left(ui.painter(), area.with_max_y(area.top() + 20.0), e, bold(12.5), BAD());
        }
        let area = if self.cart_out.error.is_some() && self.screenshot.is_none() { area.with_min_y(area.top() + 24.0) } else { area };
        let bank = &self.db.cart_banks[b];
        let (cols, rows) = (bank.cols.clamp(1, 12), bank.rows.clamp(1, 10));
        let size = vec2((area.width() - GAP * (cols - 1) as f32) / cols as f32, (area.height() - GAP * (rows - 1) as f32) / rows as f32);
        if size.x < 8.0 || size.y < 8.0 {
            return;
        }
        let cell = |i: usize| Rect::from_min_size(area.min + vec2((i % cols) as f32 * (size.x + GAP), (i / cols) as f32 * (size.y + GAP)), size);
        let at = |p: egui::Pos2| (0..cols * rows).find(|i| cell(*i).contains(p));
        let menu_before = std::mem::take(&mut w.menu);
        let pressed = ui.input(|i| i.pointer.primary_pressed());
        let over = ui.input(|i| i.pointer.latest_pos()).and_then(at);
        let taking = w.lib.carry.is_some() || w.moving.is_some();

        for i in 0..cols * rows {
            let r = cell(i);
            let c = &self.db.cart_banks[b].carts[i];
            let missing = matches!(w.seen.get(&c.path), Some(None)) && !c.is_empty();
            let resp = ui.interact(r, egui::Id::new(("wall_cell", b, i)), if w.edit { Sense::click_and_drag() } else { Sense::click() });
            let look = Look2 { hover: resp.hovered(), sel: w.edit && w.sel == i, target: taking && over == Some(i), edit: w.edit, missing };
            draw_cell(ui, r, c, &self.engine, &look);

            if w.edit {
                if resp.is_pointer_button_down_on() && pressed {
                    w.sel = i;
                }
                if resp.drag_started_by(egui::PointerButton::Primary) && !c.is_empty() {
                    w.moving = Some(i);
                }
            } else if resp.is_pointer_button_down_on() && pressed && !menu_before && !w.capture {
                // Dès l'appui, sans attendre que le bouton remonte.
                todo.push(if c.is_empty() { Do::Edit(i) } else { Do::Press(i) });
            }
            let shown = resp.context_menu(|ui| {
                compact_menu(ui, 240.0);
                self.cell_menu(ui, w, b, i, todo);
            });
            w.menu |= shown.is_some();
        }

        // ---- dépôts
        let released = ui.input(|i| i.pointer.primary_released());
        let down = ui.input(|i| i.pointer.primary_down());
        if let (Some(_), Some(pt)) = (&w.lib.carry, ui.input(|i| i.pointer.latest_pos())) {
            w.lib.ghost(ui, pt);
        }
        if (released || !down) && w.lib.carry.is_some() {
            if let (Some(it), Some(i)) = (w.lib.carry.take(), over.filter(|_| released)) {
                todo.push(Do::Put(i, vec![self.db.cart_from(&it)]));
            }
        }
        if let Some(from) = w.moving {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            if released || !down {
                w.moving = None;
                todo.extend(over.filter(|to| released && *to != from).map(|to| Do::Swap(from, to)));
            }
        }
        let files: Vec<PathBuf> = ui.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if !files.is_empty() {
            let carts: Vec<Cart> = files.iter().filter(|p| is_audio(p)).map(|p| self.db.cart_from_file(p)).collect();
            if carts.is_empty() {
                self.status = t!("Ces fichiers ne sont pas des sons").into();
            } else {
                // Hors de la grille : dans la première case libre, jamais sur un son en place.
                let to = drop_pos(ui).and_then(at).or(self.db.cart_banks[b].free());
                match to {
                    Some(i) => todo.push(Do::Put(i, carts)),
                    None => self.status = t!("Plus de case libre : agrandissez la grille ou visez une case").into(),
                }
            }
        }
    }

    fn cell_menu(&mut self, ui: &mut Ui, w: &mut Wall, b: usize, i: usize, todo: &mut Vec<Do>) {
        let empty = self.db.cart_banks[b].carts[i].is_empty();
        if !empty {
            let c = &mut self.db.cart_banks[b].carts[i];
            ui.label(RichText::new(&c.name).font(bold(12.0)).color(ACCENT_TEXT()));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                small_label(ui, t!("Volume"));
                if ui.add(egui::Slider::new(&mut c.volume, 0..=100).suffix(" %")).changed() {
                    w.dirty = true;
                    self.engine.cart_changed(c);
                }
            });
            ui.add_space(4.0);
            w.dirty |= swatches(ui, c, 20.0);
            ui.add_space(4.0);
            ui.separator();
        }
        if !w.edit && menu_row(ui, tinted(Icon::Props), if empty { t!("Choisir un son...") } else { t!("Modifier, régler les points...") }, true) {
            todo.push(Do::Edit(i));
            ui.close_menu();
        }
        if menu_row(ui, tinted(Icon::File), t!("Prendre un fichier sur le disque..."), true) {
            ui.close_menu();
            self.pick_carts(w, i);
        }
        if empty {
            return;
        }
        let looped = self.db.cart_banks[b].carts[i].looped;
        if menu_row(ui, tinted(Icon::Repeat), if looped { t!("Ne plus lire en boucle") } else { t!("Lire en boucle") }, true) {
            self.db.cart_banks[b].carts[i].looped = !looped;
            self.engine.cart_changed(&self.db.cart_banks[b].carts[i]);
            w.dirty = true;
            ui.close_menu();
        }
        if menu_row(ui, tinted(Icon::Props), t!("Touche ou bouton MIDI..."), true) {
            (w.sel, w.capture) = (i, true);
            ui.close_menu();
        }
        ui.separator();
        if menu_row(ui, (G_TRASH, BAD()), t!("Vider la case"), true) {
            todo.push(Do::Clear(i));
            ui.close_menu();
        }
    }

    fn pick_carts(&mut self, w: &mut Wall, i: usize) {
        if crate::pick::audio(WALL).start(crate::pick::Kind::Files) {
            w.pick_at = (w.shown_bank, i);
        }
    }

    // ------------------------------------------------------------ réglages de la case

    fn wall_edit(&mut self, ui: &mut Ui, w: &mut Wall, b: usize, todo: &mut Vec<Do>) {
        let i = w.sel;
        if self.db.cart_banks[b].carts[i].is_empty() {
            heading(ui, &tf!("Case {}", i + 1));
            hint(ui, t!("Glissez un son de la colonne de gauche ou de l'explorateur sur une case, ou double-cliquez dessus pour le mettre dans celle-ci. On déplace une case en la faisant glisser sur une autre."));
            ui.add_space(6.0);
            if btn(ui, Look::Primary, t!("Choisir des fichiers..."), vec2(0.0, 32.0), true).clicked() {
                self.pick_carts(w, i);
            }
            return;
        }
        let path = self.db.cart_banks[b].carts[i].path.clone();
        let real = self.analyzer.get(&path, 1.0).filter(|a| a.real);
        let c = &mut self.db.cart_banks[b].carts[i];
        if let Some(a) = &real {
            // Mesure exacte : la fiche ou l'en-tête du fichier peuvent se tromper.
            c.duration = a.duration;
            if c.end <= 0.0 {
                c.end = a.duration;
            }
        }
        let file = c.duration.max(0.5);
        if w.wave.as_ref() != Some(&(c.id, path.clone(), file)) {
            if w.wave.as_ref().is_none_or(|k| k.0 != c.id) {
                w.preview.stop();
                w.preview.seek(&self.monitor, &path, c.start);
            }
            (w.wave, w.zoom, w.held) = (Some((c.id, path.clone(), file)), (0.0, file), None);
        }
        let before = c.clone();

        // ---- nom, aspect, lecture
        ui.horizontal(|ui| {
            draw_glyph(ui.painter(), Rect::from_min_size(ui.cursor().min + vec2(0.0, 2.0), vec2(20.0, 26.0)), widgets::kind_icon(c.kind), 16.0);
            ui.add_space(24.0);
            field(ui, &mut c.name, 250.0, t!("Nom affiché"), false);
            swatches(ui, c, 18.0);
        });
        ui.horizontal_wrapped(|ui| {
            small_label(ui, t!("Volume"));
            ui.add(egui::Slider::new(&mut c.volume, 0..=100).suffix(" %"));
            check(ui, &mut c.looped, t!("En boucle"));
            let key = match badge(c) {
                k if k.is_empty() => t!("Touche ou bouton MIDI").to_string(),
                k => tf!("Raccourci : {k}"),
            };
            if btn(ui, Look::Neutral, &key, vec2(0.0, 26.0), true).clicked() {
                w.capture = true;
            }
            if btn(ui, Look::Neutral, t!("Vider la case"), vec2(0.0, 26.0), true).clicked() {
                todo.push(Do::Clear(i));
            }
            if btn(ui, Look::Neutral, t!("Jouer au cartoucheur"), vec2(0.0, 26.0), true).on_hover_text(t!("Comme un appui à l'antenne")).clicked() {
                todo.push(Do::Press(i));
            }
        });

        // ---- forme d'onde
        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 84.0), Sense::click_and_drag());
        let p = ui.painter().with_clip_rect(r);
        p.rect_filled(r, 6.0, FIELD());
        let (a, z) = w.zoom;
        let x_at = |t: f64| r.left() + ((t - a) / (z - a).max(0.01)) as f32 * r.width();
        let t_at = |x: f32| a + ((x - r.left()) / r.width()) as f64 * (z - a);
        let pos = w.preview.pos();
        match &real {
            Some(an) => widgets::waveform(&p, r.shrink2(vec2(0.0, 6.0)), &an.peaks, a, z, pos, ACCENT_TEXT(), K_AUDIO().gamma_multiply(0.7)),
            None if matches!(w.seen.get(&path), Some(None)) => center(&p, r, t!("Fichier introuvable ou illisible"), bold(12.5), BAD()),
            None => center(&p, r, t!("Lecture du fichier..."), reg(12.0), MUTED()),
        }
        let stop = c.stop_at();
        for (from, to) in [(0.0, c.start), (stop, file)] {
            if to > from {
                p.rect_filled(Rect::from_x_y_ranges(x_at(from)..=x_at(to), r.y_range()), 0.0, Color32::from_black_alpha(150));
            }
        }
        if c.cut() && !c.looped && stop > c.end + 0.05 {
            p.line_segment([pos2(x_at(c.end), r.top() + 2.0), pos2(x_at(stop), r.bottom() - 2.0)], Stroke::new(2.0_f32, WARN()));
        }
        let end = if c.cut() { c.end } else { file };
        for (t, name, col, right) in [(c.start, t!("Début"), OK(), false), (end, if c.cut() { t!("Fin") } else { t!("Fin du fichier") }, BAD(), true)] {
            let x = x_at(t);
            p.line_segment([pos2(x, r.top()), pos2(x, r.bottom())], Stroke::new(2.0_f32, col));
            let g = p.layout_no_wrap(name.into(), bold(10.0), INK());
            let s = g.size() + vec2(8.0, 2.0);
            let tag = Rect::from_min_size(pos2(if right { x - s.x } else { x }, if right { r.bottom() - s.y } else { r.top() }), s);
            p.rect_filled(tag, 2.0, col);
            p.galley(tag.min + vec2(4.0, 1.0), g, INK());
        }
        let xp = x_at(pos);
        p.line_segment([pos2(xp, r.top()), pos2(xp, r.bottom())], Stroke::new(1.5_f32, TEXT()));

        let near = |x: f32| {
            let (ds, de) = ((x_at(c.start) - x).abs(), (x_at(end) - x).abs());
            (ds.min(de) <= 9.0).then_some(if ds < de { Point::Start } else { Point::End })
        };
        if w.held.is_some() || resp.hover_pos().is_some_and(|q| near(q.x).is_some()) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        if resp.drag_started_by(egui::PointerButton::Primary) {
            w.held = ui.input(|i| i.pointer.press_origin()).and_then(|q| near(q.x));
        }
        if let (Some(q), true) = (resp.interact_pointer_pos(), resp.dragged_by(egui::PointerButton::Primary)) {
            let t = t_at(q.x).max(0.0).min(file);
            match w.held {
                Some(k) => set_point(c, k, t, file),
                None => w.preview.seek(&self.monitor, &path, t),
            }
        }
        if resp.drag_stopped() {
            w.held = None;
        }
        if let (Some(q), true) = (resp.interact_pointer_pos(), resp.clicked()) {
            w.preview.seek(&self.monitor, &path, t_at(q.x).max(0.0).min(file));
        }
        if let Some(q) = resp.hover_pos() {
            // Molette : zoom sur la souris ; avec Maj ou une molette horizontale, défilement.
            let d = ui.input(|i| i.smooth_scroll_delta);
            let (mut a1, mut z1) = (a, z);
            if d.y != 0.0 {
                let span = ((z - a) * (-d.y as f64 / 250.0).exp()).max(0.5).min(file);
                let f = (t_at(q.x) - a) / (z - a).max(0.01);
                a1 = t_at(q.x) - f * span;
                z1 = a1 + span;
            }
            let dx = -d.x as f64 / r.width() as f64 * (z1 - a1);
            let span = z1 - a1;
            a1 = (a1 + dx).min(file - span).max(0.0);
            w.zoom = (a1, a1 + span);
        }

        // ---- points au clavier et écoute
        ui.horizontal_wrapped(|ui| {
            let on = w.preview.playing();
            if btn(ui, if on { Look::Danger } else { Look::Primary }, if on { t!("Arrêter") } else { t!("Écouter") }, vec2(74.0, 28.0), true).on_hover_text(t!("Sur la sortie de pré-écoute")).clicked() {
                if on {
                    w.preview.stop();
                } else {
                    let from = if (c.start..(stop - 0.05).max(c.start + 0.01)).contains(&pos) { pos } else { c.start };
                    w.preview.play(&self.monitor, &path, from);
                }
            }
            if btn(ui, Look::Neutral, t!("La fin"), vec2(0.0, 28.0), true).on_hover_text(t!("Écouter les 3 dernières secondes")).clicked() {
                w.preview.play(&self.monitor, &path, (stop - 3.0).max(c.start));
            }
            ui.add_space(6.0);
            let num = |ui: &mut Ui, v: &mut f64, max: f64| ui.add(egui::DragValue::new(v).speed(0.02).range(0.0..=max).fixed_decimals(2).suffix(" s")).changed();
            small_label(ui, t!("Début"));
            let mut t = c.start;
            if num(ui, &mut t, file) {
                set_point(c, Point::Start, t, file);
            }
            if btn(ui, Look::Ghost, t!("ici"), vec2(0.0, 26.0), true).on_hover_text(t!("Placer le Début à la tête de lecture")).clicked() {
                set_point(c, Point::Start, pos, file);
            }
            let mut whole = c.whole;
            if check(ui, &mut whole, t!("Jouer jusqu'au bout")).on_hover_text(t!("Décoché : le son s'arrête à son point Fin")).changed() {
                c.whole = whole;
                if !whole && c.end <= c.start + 0.05 {
                    c.end = file;
                }
            }
            if !c.whole {
                small_label(ui, t!("Fin"));
                let mut t = c.end;
                if num(ui, &mut t, file) {
                    set_point(c, Point::End, t, file);
                }
            }
            if btn(ui, Look::Ghost, if c.whole { t!("Fin ici") } else { t!("ici") }, vec2(0.0, 26.0), true).on_hover_text(t!("Placer la Fin à la tête de lecture")).clicked() {
                set_point(c, Point::End, pos, file);
            }
            if !c.whole && !c.looped {
                small_label(ui, t!("Fondu"));
                num(ui, &mut c.fade_out, 15.0);
            }
            if let Some(an) = &real {
                if btn(ui, Look::Neutral, t!("Enlever les silences"), vec2(0.0, 28.0), true).on_hover_text(t!("Cale le Début et la Fin sur le son")).clicked() {
                    let (s, e) = detect_trim(&an.peaks, an.duration);
                    (c.start, c.end, c.whole, c.fade_out) = (s, e, false, 0.0);
                }
            }
        });
        if w.preview.playing() && w.preview.pos() >= stop {
            w.preview.stop();
            w.preview.seek(&self.monitor, &path, c.start);
        }
        if before != *c {
            w.dirty = true;
            self.engine.cart_changed(c);
        }
    }

    /// Banques d'exemple pour les captures d'écran.
    pub fn sample_carts(&mut self, edit: bool) {
        self.w.carts = true;
        self.w.wall.edit = edit;
        if !self.db.cart_banks.is_empty() || self.screenshot.is_none() {
            return;
        }
        let its: Vec<PlaylistItem> = self.db.jingles.iter().map(|j| crate::send::jingle_item(j, 0)).chain(self.db.songs.iter().take(5).map(|s| PlaylistItem::from_song(s, 0))).collect();
        let mut carts: Vec<Cart> = its.iter().map(|i| self.db.cart_from(i)).collect();
        for (k, c) in carts.iter_mut().enumerate() {
            c.color = (k % 4 != 3).then(|| rgb(COLORS[k * 4 % COLORS.len()]));
            c.key = if k < 8 { format!("F{}", k + 1) } else { String::new() };
            c.looped = k == 5;
        }
        for name in [t!("Matinale"), "Camille", "Sport", "Week-end"] {
            let id = self.db.new_id();
            self.db.cart_banks.push(CartBank { id, name: name.into(), overlap: true, carts: std::mem::take(&mut carts), ..Default::default() });
        }
    }
}

fn widgets_right(ui: &Ui, r: Rect, s: &str) {
    if r.width() > 30.0 {
        cell(ui.painter(), r, s, bold(14.0), SOFT(), Align2::RIGHT_CENTER);
    }
}

fn set_point(c: &mut Cart, k: Point, t: f64, file: f64) {
    match k {
        Point::Start => {
            let max = if c.cut() { c.end } else { file };
            c.start = t.min(max - 0.1).max(0.0);
        }
        Point::End => {
            c.end = t.min(file).max(c.start + 0.1);
            // Placer la Fin veut dire s'y arrêter ; tout au bout, le fichier est joué en entier.
            c.whole = c.end >= file - 0.01;
        }
    }
}

/// Pastilles de couleur, la première enlevant la couleur. Vrai si elle a changé.
fn swatches(ui: &mut Ui, c: &mut Cart, s: f32) -> bool {
    let before = c.color;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
        for col in std::iter::once(None).chain(COLORS.iter().map(|c| Some(rgb(*c)))) {
            let (r, resp) = ui.allocate_exact_size(vec2(s, s), Sense::click());
            let fill = col.map_or(RAISED(), |[r, g, b]| Color32::from_rgb(r, g, b));
            ui.painter().rect_filled(r, 4.0, fill);
            if c.color == col {
                ui.painter().rect_stroke(r.expand(1.5), 5.0, Stroke::new(2.0_f32, TEXT()));
            } else if resp.hovered() {
                ui.painter().rect_stroke(r, 4.0, Stroke::new(1.5_f32, SOFT()));
            }
            if resp.clicked() {
                c.color = col;
            }
        }
    });
    c.color != before
}

/// Ce qui est montré de la dernière cartouche lancée.
struct Last {
    name: String,
    path: String,
    /// Décompte, ou « PAUSE ».
    time: String,
    /// Fin proche.
    hot: bool,
    from: f64,
    to: f64,
    pos: f64,
    color: Option<Color32>,
}

struct Look2 {
    hover: bool,
    sel: bool,
    /// Un son qu'on tire est au-dessus.
    target: bool,
    edit: bool,
    missing: bool,
}

/// Touche et bouton MIDI, en court : « F1 · M36 ».
fn badge(c: &Cart) -> String {
    let pad = c.pad.as_ref().map(|p| format!("M{}", p.num));
    [Some(key_label(&c.key)).filter(|k| !k.is_empty()), pad].into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

/// Moment éteint du clignotement de fin, le même à l'écran et sur le Launchpad.
fn blinking(c: &Cart, engine: &Engine, time: f64) -> bool {
    let near = |d: &crate::engine::Deck| !d.held() && !d.endless() && d.cart_stop().is_some_and(|t| t - d.heard_at() <= ALERT);
    time % 0.8 > 0.5 && engine.cart_deck(c.id).is_some_and(near)
}

/// Couleur du bouton : celle de la cartouche en pleine lumière, car les couleurs sombres de l'écran
/// ne se verraient pas ; blanc sans couleur.
fn light(c: &Cart) -> [u8; 3] {
    let rgb = c.color.unwrap_or([255; 3]);
    let max = rgb.into_iter().max().unwrap_or(0) as f32;
    if max < 8.0 {
        return [255; 3];
    }
    rgb.map(|v| ((v as f32 / max).powi(2) * 255.0).round() as u8)
}

/// Boutons MIDI des cartouches.
impl App {
    /// Bouton reçu pendant « Appuyez sur une touche ou un bouton MIDI ».
    pub(crate) fn wall_learn(&mut self, pad: Pad) {
        self.w.wall.capture = false;
        if let Some(c) = self.control_pad(&pad) {
            self.status = tf!("Ce bouton commande déjà « {} » : retirez-le d'abord dans Configuration > Raccourcis et MIDI", self.control_label(c));
            return;
        }
        let (b, sel) = (self.db.open_bank(), self.w.wall.sel);
        let bank = &mut self.db.cart_banks[b];
        bank.carts.iter_mut().filter(|c| c.pad.as_ref() == Some(&pad)).for_each(|c| c.pad = None);
        if let Some(c) = bank.carts.get_mut(sel) {
            c.pad = Some(pad);
            self.w.wall.dirty = true;
        }
    }

    /// Lance la cartouche de la banque chargée, même si la fenêtre est fermée.
    pub(crate) fn wall_pad(&mut self, pad: &Pad) {
        if self.db.cart_banks.is_empty() {
            return;
        }
        let b = self.db.open_bank();
        let bank = &self.db.cart_banks[b];
        if let Some(i) = bank.carts.iter().take(bank.shown()).position(|c| c.pad.as_ref() == Some(pad) && !c.is_empty()) {
            let mut w = std::mem::take(&mut self.w.wall);
            self.wall_do(&mut w, b, Do::Press(i));
            self.w.wall = w;
        }
    }

    /// Couleurs des boutons de la banque chargée. Ses sons sont préparés même fenêtre fermée.
    pub(crate) fn wall_lights(&mut self, time: f64) -> crate::midi::Lights {
        if self.db.cart_banks.is_empty() {
            return Default::default();
        }
        let b = self.db.open_bank();
        if !self.w.carts && self.db.cart_banks[b].carts.iter().any(|c| c.pad.is_some()) {
            let mut w = std::mem::take(&mut self.w.wall);
            self.watch_files(&mut w);
            self.w.wall = w;
        }
        let bank = &self.db.cart_banks[b];
        let on = bank.carts.iter().take(bank.shown()).filter(|c| !c.is_empty());
        on.filter_map(|c| Some((c.pad.clone()?, if blinking(c, &self.engine, time) { [0; 3] } else { light(c) }))).collect()
    }
}

fn draw_cell(ui: &Ui, r: Rect, c: &Cart, engine: &Engine, look: &Look2) {
    let p = ui.painter().with_clip_rect(r.expand(3.0));
    let round = (r.height() * 0.09).clamp(5.0, 12.0);
    let frame = |w: f32, c: Color32| p.rect_stroke(r.shrink(w / 2.0), round, Stroke::new(w, c));
    if c.is_empty() {
        p.rect_filled(r, round, if look.hover { CARD() } else { FIELD() });
        frame(1.0, LINE());
        if look.hover || look.edit {
            p.text(r.center(), Align2::CENTER_CENTER, G_PLUS, bold(18.0), FAINT());
        }
    } else {
        let bg = color(c);
        let ink = ink_on(bg);
        let deck = engine.cart_deck(c.id);
        let rem = deck.and_then(|d| Some((d.cart_stop()? - d.heard_at()).max(0.0)));
        // Fin proche : la case clignote. Une boucle ne finit pas : son décompte repart, sans alerte.
        let blink = blinking(c, engine, ui.input(|i| i.time));
        let dim = if blink { 0.35 } else if look.missing { 0.45 } else { 1.0 };
        p.rect_filled(r, round, BG());
        p.rect_filled(r, round, bg.gamma_multiply(dim));
        if let Some(d) = deck {
            let f = if c.length() > 0.0 { ((d.heard_at() - c.start) / c.length()).clamp(0.0, 1.0) as f32 } else { 0.0 };
            let done = r.with_max_x(r.left() + r.width() * f);
            p.with_clip_rect(done).rect_filled(r, round, ink.gamma_multiply(0.28));
        } else if look.hover {
            p.rect_filled(r, round, ink.gamma_multiply(0.08));
        }
        let small = (r.height() * 0.12).clamp(9.5, 15.0);
        let pad = 7.0;
        // Touche en haut à gauche, boucle en haut à droite.
        let badge = badge(c);
        if !badge.is_empty() {
            let g = p.layout_no_wrap(badge.clone(), bold(small), ink);
            let k = Rect::from_min_size(r.min + vec2(pad - 1.0, pad - 2.0), g.size() + vec2(8.0, 2.0));
            p.rect_filled(k, 4.0, ink.gamma_multiply(0.16));
            p.galley(k.min + vec2(4.0, 1.0), g, ink);
        }
        if c.looped {
            p.text(r.right_top() + vec2(-pad, pad - 1.0), Align2::RIGHT_TOP, widgets::glyph(Icon::Repeat), icons(small + 4.0), ink);
        }
        // Temps en bas, bien plus gros pendant la lecture.
        let (t, big) = match deck {
            Some(d) if d.held() => (t!("PAUSE").to_string(), true),
            Some(_) => (rem.map_or_else(String::new, |x| format!("-{}", clock(x))), true),
            None if look.missing => (t!("INTROUVABLE").into(), false),
            None if c.length() > 0.0 => (clock(c.length()), false),
            None => (String::new(), false),
        };
        let ts = if big { (r.height() * 0.27).min(r.width() * 0.17).clamp(12.0, 64.0) } else { (r.height() * 0.13).clamp(10.0, 20.0) };
        let tg = p.layout_no_wrap(t, bold(ts), ink.gamma_multiply(if big { 1.0 } else { 0.75 }));
        let ty = r.bottom() - tg.size().y - 5.0;
        // Nom au milieu de ce qui reste, sur trois lignes au plus.
        let top = r.top() + if badge.is_empty() && !c.looped { 5.0 } else { small + pad + 4.0 };
        let room = Rect::from_min_max(pos2(r.left() + pad, top), pos2(r.right() - pad, ty.max(top + 8.0)));
        // Un nom long est écrit plus petit avant d'être coupé.
        let mut ns = (r.height() * 0.17).min(r.width() * 0.11).clamp(11.0, 30.0);
        let ng = loop {
            let mut job = egui::text::LayoutJob::simple(c.name.clone(), bold(ns), ink, room.width());
            job.halign = egui::Align::Center;
            job.wrap.max_rows = ((room.height() / (ns * 1.35)) as usize).clamp(1, 3);
            let g = p.layout_job(job);
            if !g.elided || ns <= 10.0 {
                break g;
            }
            ns = (ns - 1.5).max(10.0);
        };
        p.galley(pos2(room.center().x, room.center().y - ng.size().y / 2.0), ng, ink);
        p.galley(pos2(r.center().x - tg.size().x / 2.0, ty), tg, ink);
        if deck.is_some() {
            frame(3.0, TEXT());
        }
    }
    if look.target {
        frame(3.0, ACCENT_TEXT());
    } else if look.sel {
        frame(2.5, ACCENT_TEXT());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::Audio;
    use std::time::{Duration, Instant};

    fn son(name: &str, secs: f64) -> String {
        let p = std::env::temp_dir().join(format!("rtone_cart_{}_{name}.wav", std::process::id()));
        let spec = hound::WavSpec { channels: 1, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(&p, spec).unwrap();
        // La valeur d'un échantillon donne sa place dans le fichier.
        (0..(secs * 8000.0) as i32).for_each(|i| w.write_sample((1000 + i) as i16).unwrap());
        w.finalize().unwrap();
        p.to_string_lossy().to_string()
    }

    fn cart(id: u64, path: &str) -> Cart {
        Cart { id, name: format!("C{id}"), path: path.into(), duration: 2.0, ..Default::default() }
    }

    #[test]
    fn placer_sans_rien_ecraser() {
        let mut b = CartBank { cols: 3, rows: 1, carts: vec![Cart::default(); 3], ..Default::default() };
        b.carts[1] = Cart { color: Some([1, 2, 3]), key: "F1".into(), ..cart(1, "a.wav") };
        // Plusieurs sons contournent la case prise ; le troisième n'a pas de place.
        assert_eq!(b.place(0, vec![cart(2, "b"), cart(3, "c"), cart(4, "d")]), (Some(2), 1));
        assert_eq!(b.carts.iter().map(|c| c.id).collect::<Vec<_>>(), [2, 1, 3]);
        // Un seul remplace, et la place garde couleur et touche.
        assert_eq!(b.place(1, vec![cart(9, "e")]), (Some(1), 0));
        assert_eq!((b.carts[1].id, b.carts[1].color, b.carts[1].key.as_str()), (9, Some([1, 2, 3]), "F1"));
        assert_eq!(b.free(), None);
        b.cols = 2;
        assert_eq!((b.shown(), b.hidden()), (2, 1));
    }

    #[test]
    fn premiere_banque_reprend_l_ancien_cartoucheur() {
        let mut db = Database { carts: vec![Cart { name: "Rires".into(), ..Default::default() }, cart(0, "a.wav")], ..Default::default() };
        let b = db.open_bank();
        assert_eq!((db.cart_banks.len(), db.cart_banks[b].carts.len()), (1, 25));
        assert!(db.cart_banks[b].carts[0].id > 0 && db.cart_banks[b].carts[0].path == "a.wav");
        assert_eq!(db.open_bank(), b);
        assert_eq!(db.cart_banks.len(), 1);
        // Un ancien enregistrement, sans les nouveaux champs, joue en entier à plein volume.
        let c: Cart = serde_json::from_str(r#"{"name":"x","path":"y","duration":3.0}"#).unwrap();
        assert!(c.whole && c.volume == 100 && c.length() == 3.0);
    }

    #[test]
    fn points_et_durees() {
        let mut c = Cart { start: 0.5, end: 1.5, fade_out: 0.3, ..cart(1, "a") };
        assert_eq!(c.stop_at(), 2.0);
        set_point(&mut c, Point::End, 1.2, 2.0);
        assert!(c.cut() && (c.stop_at() - 1.5).abs() < 1e-9);
        set_point(&mut c, Point::Start, 5.0, 2.0);
        assert!((c.start - 1.1).abs() < 1e-9);
        set_point(&mut c, Point::End, 2.0, 2.0);
        assert!(c.whole);
        assert_eq!(key_name(Key::F1, Modifiers::CTRL).unwrap(), "Ctrl+F1");
        assert_eq!(key_name(Key::F11, Modifiers::NONE), None);
        assert_eq!((clock(4.2), clock(75.0)), ("0:05".into(), "1:15".into()));
    }

    /// Fait tourner le moteur et la sortie en temps réel.
    fn tourne(e: &mut Engine, db: &mut Database, audio: &Audio, out: &mut dyn Iterator<Item = f32>, secs: f64) -> Vec<f32> {
        let (t, mut got) = (Instant::now(), vec![]);
        while t.elapsed().as_secs_f64() < secs {
            e.tick(db, audio, &|_, _| 0.0);
            let due = (t.elapsed().as_secs_f64() * 8000.0) as usize;
            while got.len() < due {
                got.push(out.next().unwrap_or(0.0));
                out.next();
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        got
    }

    #[test]
    fn appuis_fin_et_superposition() {
        let p = son("appui", 2.0);
        let (audio, mut out) = Audio::offline(8000);
        let (mut e, mut db) = (Engine::new(), Database::default());
        let on = |e: &Engine| e.decks.iter().filter(|d| d.role == Role::Cart && !d.fading()).map(|d| d.item.uid).collect::<Vec<_>>();
        let (a, b) = (cart(1, &p), Cart { start: 0.5, end: 0.8, whole: false, ..cart(2, &p) });
        assert!(e.press_cart(&audio, &a, true, Again::Pause, None));
        assert!(e.press_cart(&audio, &b, true, Again::Pause, None));
        assert_eq!(on(&e), [1, 2]);
        // B s'arrête à son point Fin.
        tourne(&mut e, &mut db, &audio, &mut out, 0.5);
        assert_eq!(on(&e), [1]);
        // Pause, puis reprise au même endroit.
        e.press_cart(&audio, &a, true, Again::Pause, None);
        let pos = e.cart_deck(1).unwrap().pos();
        let s = tourne(&mut e, &mut db, &audio, &mut out, 0.3);
        assert!(s[s.len() / 2..].iter().all(|v| *v == 0.0));
        assert_eq!(e.cart_deck(1).unwrap().pos(), pos);
        e.press_cart(&audio, &a, true, Again::Pause, None);
        assert!(!e.cart_deck(1).unwrap().held());
        // Un son à la fois : l'autre s'éteint.
        e.press_cart(&audio, &b, false, Again::Stop, None);
        assert_eq!(on(&e), [2]);
        // Deuxième appui : arrêt en fondu, puis plus rien.
        e.press_cart(&audio, &b, false, Again::Stop, None);
        assert_eq!(on(&e), Vec::<u64>::new());
        tourne(&mut e, &mut db, &audio, &mut out, 0.7);
        assert!(e.decks.is_empty());
        // Au bout du fichier, la cartouche se retire.
        e.press_cart(&audio, &Cart { start: 1.2, ..a.clone() }, false, Again::Stop, None);
        tourne(&mut e, &mut db, &audio, &mut out, 1.1);
        assert!(e.decks.is_empty());
        assert!(!e.press_cart(&audio, &cart(3, "absent.wav"), false, Again::Stop, None));
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn couleur_et_clignotement_du_bouton() {
        let c = Cart { color: Some([0x78, 0x35, 0x0f]), ..cart(1, "a") };
        let l = light(&c);
        assert!(l[0] == 255 && l[1] > 30 && l[1] < 80 && l[2] < 10, "{l:?}");
        assert_eq!((light(&cart(1, "a")), light(&Cart { color: Some([0; 3]), ..c })), ([255; 3], [255; 3]));
        let p = son("clignote", 8.0);
        let (audio, _out) = Audio::offline(8000);
        let mut e = Engine::new();
        // Loin de la fin, près de la fin, et une boucle près de sa fin.
        for (id, start, looped, want) in [(1, 0.0, false, false), (2, 5.0, false, true), (3, 5.0, true, false)] {
            let c = Cart { start, looped, duration: 8.0, ..cart(id, &p) };
            assert!(e.press_cart(&audio, &c, true, Again::Stop, None));
            assert_eq!((blinking(&c, &e, 0.7), blinking(&c, &e, 0.2)), (want, false), "{id}");
        }
        let _ = std::fs::remove_file(p);
    }

    /// Le décompte d'une boucle repart de sa durée à chaque tour.
    #[test]
    fn decompte_de_boucle() {
        let p = son("decompte", 2.0);
        let (audio, mut out) = Audio::offline(8000);
        let (mut e, mut db) = (Engine::new(), Database::default());
        let c = Cart { start: 0.5, end: 1.1, whole: false, looped: true, ..cart(1, &p) };
        assert!(e.press_cart(&audio, &c, true, Again::Stop, None));
        let (mut rems, t) = (vec![], Instant::now());
        while t.elapsed().as_secs_f64() < 1.5 {
            tourne(&mut e, &mut db, &audio, &mut out, 0.02);
            rems.push(c.stop_at() - e.cart_deck(1).unwrap().heard_at());
        }
        assert!(rems.iter().all(|r| (0.0..=0.601).contains(r)));
        assert_eq!(rems.windows(2).filter(|w| w[1] > w[0]).count(), 2);
        let _ = std::fs::remove_file(p);
    }

    /// La boucle revient à son Début à l'échantillon près, sans blanc.
    #[test]
    fn boucle_sans_blanc() {
        let p = son("boucle", 1.0);
        let (audio, mut out) = Audio::offline(8000);
        let sink = audio.play_cart(&p, 0.25, 0.5, true, None, &Default::default()).unwrap();
        sink.set_volume(1.0);
        let s: Vec<i32> = (0..9000).map(|_| { let v = out.next().unwrap(); out.next(); (v * 32768.0).round() as i32 }).collect();
        // Le volume ne s'ouvre qu'après quelques millisecondes : la suite se compte à partir de là.
        let from = s.iter().position(|v| *v > 0).unwrap() + 200;
        let first = s[from] - 3000;
        assert!((0..1000).contains(&first), "{first}");
        for (i, v) in s[from..].iter().enumerate() {
            let want = 3000 + (i as i32 + first) % 2000;
            assert!((v - want).abs() <= 2, "{i} : {v} / {want}");
        }
        let _ = std::fs::remove_file(p);
    }
}
