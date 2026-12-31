//! Raccourcis des commandes principales : une touche du clavier et un bouton MIDI pour chacune.
//! Les boutons MIDI lancent aussi les cartouches de la banque chargée (voir `cartwall.rs`).

use crate::i18n::tr;
use crate::app::{App, View};
use crate::cartwall::key_name;
use crate::engine::{Mode, Role};
use crate::midi::{device_name, Lights};
use crate::model::Pad;
use crate::theme::*;
use crate::widgets::{draw_glyph, glyph, Icon};
use crate::windows::CfgPage;
use egui::{pos2, vec2, Rect, Sense, Ui};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Control {
    Automatic,
    Pause,
    Stop,
    /// « Play » des premiers réglages faisait la même chose à l'arrêt.
    #[serde(alias = "Play")]
    Next,
    Repeat,
    /// STOP TOUT du cartoucheur.
    CartStop,
    /// Action enregistrée.
    Set(u64),
}

const ALL: [(Control, Icon, &str, &str); 6] = [
    (Control::Automatic, Icon::Automatic, k!("Automatique"), k!("Active le mode AUTOMATIQUE, ou repasse en manuel : le titre en cours va alors au bout, sans suite")),
    (Control::Pause, Icon::Pause, k!("Pause"), k!("Suspend, puis reprend")),
    (Control::Stop, Icon::Stop, k!("Stop"), k!("Arrête la diffusion et passe en manuel")),
    (Control::Next, Icon::Next, k!("Suivant"), k!("Lance l'objet suivant, même si rien n'est diffusé")),
    (Control::Repeat, Icon::Repeat, k!("Boucle (Répétition)"), k!("Active ou désactive la répétition de la chanson en cours")),
    (Control::CartStop, Icon::Cart, k!("Cartoucheur : stop tout"), k!("Arrête toutes les cartouches, sans toucher à l'antenne")),
];

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Shortcut {
    pub what: Control,
    /// Par exemple « Ctrl+F1 » ; vide : aucune.
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub pad: Option<Pad>,
}

impl Shortcut {
    /// Réglage d'origine : la barre d'espace lance le suivant.
    pub fn first() -> Vec<Shortcut> {
        vec![Shortcut { what: Control::Next, key: "Space".into(), pad: None }]
    }
}

/// Lit les réglages. Une commande présente deux fois (Suivant et l'ancien Play) n'en fait plus qu'une.
pub fn read<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Shortcut>, D::Error> {
    let mut list: Vec<Shortcut> = vec![];
    for s in Vec::<Shortcut>::deserialize(d)? {
        match list.iter_mut().find(|o| o.what == s.what) {
            Some(o) => {
                if o.key.is_empty() {
                    o.key = s.key;
                }
                o.pad = o.pad.take().or(s.pad);
            }
            None => list.push(s),
        }
    }
    Ok(list)
}

/// Donne une touche ou un bouton à une commande ; il est retiré à celle qui l'avait.
fn assign(list: &mut Vec<Shortcut>, what: Control, key: Option<String>, pad: Option<Pad>) {
    if !list.iter().any(|s| s.what == what) {
        list.push(Shortcut { what, key: String::new(), pad: None });
    }
    for s in list.iter_mut() {
        if let Some(k) = &key {
            if s.what == what {
                s.key = k.clone();
            } else if s.key == *k {
                s.key.clear();
            }
        }
        if let Some(p) = &pad {
            if s.what == what {
                s.pad = Some(p.clone());
            } else if s.pad.as_ref() == Some(p) {
                s.pad = None;
            }
        }
    }
}

/// Touche dans la langue choisie. Elle est enregistrée sous son nom d'origine, avec « Maj ».
pub fn key_label(k: &str) -> String {
    [("Space", t!("Espace")), ("Enter", t!("Entrée")), ("Delete", t!("Suppr")), ("Backspace", t!("Retour arrière")), ("Left", t!("Gauche")), ("Right", t!("Droite")), ("Up", t!("Haut")), ("Down", t!("Bas"))]
        .iter()
        .fold(k.replace("Maj+", t!("Maj+")), |s, (en, fr)| match s.strip_suffix(en) {
            Some(head) if head.is_empty() || head.ends_with('+') => format!("{head}{fr}"),
            _ => s,
        })
}

pub fn pad_label(p: &Pad) -> String {
    let kind = match p.status & 0xF0 {
        0xB0 => "CC",
        0xC0 => t!("programme"),
        _ => t!("note"),
    };
    format!("{} · {kind} {}", device_name(&p.device), p.num)
}

impl App {
    pub(crate) fn control_label(&self, c: Control) -> String {
        match c {
            Control::Set(id) => self.db.settings.action_sets.iter().find(|s| s.id == id).map_or(String::new(), |s| s.name.clone()),
            c => ALL.iter().find(|a| a.0 == c).map_or("", |a| tr(a.2)).into(),
        }
    }

    pub(crate) fn control_do(&mut self, c: Control) {
        match c {
            Control::Automatic => self.engine.set_mode(if self.engine.mode == Mode::Automatic { Mode::Manual } else { Mode::Automatic }),
            Control::Next => self.engine.next(&mut self.db, &self.audio),
            Control::Pause => self.engine.toggle_pause(),
            Control::Stop => self.engine.stop(&mut self.db),
            Control::Repeat => self.engine.repeat = !self.engine.repeat,
            Control::CartStop => self.engine.stop_carts(None),
            Control::Set(id) => drop(self.run_set(id)),
        }
    }

    fn control_on(&self, c: Control) -> bool {
        match c {
            Control::Automatic => self.engine.mode == Mode::Automatic,
            Control::Pause => self.engine.paused,
            Control::Repeat => self.engine.repeat,
            Control::CartStop => self.engine.decks.iter().any(|d| d.role == Role::Cart && !d.fading()),
            Control::Stop | Control::Next | Control::Set(_) => false,
        }
    }

    pub(crate) fn control_key(&self, key: &str) -> Option<Control> {
        self.db.settings.controls.iter().find(|s| s.key == key).map(|s| s.what)
    }

    pub(crate) fn control_pad(&self, pad: &Pad) -> Option<Control> {
        self.db.settings.controls.iter().find(|s| s.pad.as_ref() == Some(pad)).map(|s| s.what)
    }

    fn on_controls_page(&self) -> bool {
        self.view == View::Config && matches!(self.w.cfg_page, CfgPage::Raccourcis | CfgPage::Actions)
    }

    /// Touches du clavier dans la fenêtre principale. Vrai pour celles qui commandent une fonction.
    pub(crate) fn control_keys(&mut self, ctx: &egui::Context) -> Vec<String> {
        if !self.on_controls_page() {
            self.w.learn = None;
        }
        let keys: Vec<_> = ctx.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. } => Some((*key, *modifiers)),
                    _ => None,
                })
                .collect()
        });
        let mut used = vec![];
        for (key, m) in keys {
            let name = key_name(key, m);
            if let Some(what) = self.w.learn {
                if let Some(n) = name {
                    assign(&mut self.db.settings.controls, what, Some(n.clone()), None);
                    used.push(n);
                }
                self.w.learn = None;
            } else if let Some((n, c)) = name.and_then(|n| self.control_key(&n).map(|c| (n, c))) {
                // Espace lance aussi l'écoute dans d'autres fenêtres : ailleurs que devant l'antenne, elle ne fait rien.
                if n == "Space" && self.view != View::Antenne {
                    continue;
                }
                if !ctx.wants_keyboard_input() {
                    self.control_do(c);
                    used.push(n);
                }
            }
        }
        used
    }

    /// Boutons MIDI et couleurs des Launchpad, à chaque image.
    pub(crate) fn midi_tick(&mut self, time: f64) {
        // Une capture ne touche pas aux appareils.
        if self.screenshot.is_some() {
            return;
        }
        let used = self.db.settings.controls.iter().any(|s| s.pad.is_some()) || self.db.cart_banks.iter().any(|b| b.carts.iter().any(|c| c.pad.is_some()));
        let wait = self.on_controls_page() || self.w.wall.learning();
        self.midi.run(self.db.settings.midi && (used || wait));
        for pad in self.midi.hits() {
            crate::logger::log("MIDI", &pad_label(&pad));
            if let Some(what) = self.w.learn.take() {
                assign(&mut self.db.settings.controls, what, None, Some(pad.clone()));
                let label = self.control_label(what);
                for c in self.db.cart_banks.iter_mut().flat_map(|b| &mut b.carts).filter(|c| c.pad.as_ref() == Some(&pad)) {
                    // Rendu plus tard à la commande, il ne relancerait pas la cartouche par surprise.
                    c.pad = None;
                    self.status = tf!("Ce bouton lançait la cartouche « {} » : il commande maintenant {}", c.name, label);
                }
            } else if self.w.wall.learning() {
                self.wall_learn(pad);
            } else if let Some(c) = self.control_pad(&pad) {
                self.control_do(c);
            } else {
                self.wall_pad(&pad);
            }
        }
        if self.db.settings.midi && used {
            let mut lights: Lights = self.wall_lights(time);
            for s in &self.db.settings.controls {
                if let Some(p) = &s.pad {
                    // Commandes principales : vert quand elles sont actives, blanc faible sinon.
                    // Stop tout : rouge tant qu'il y a une cartouche à arrêter.
                    let on = if s.what == Control::CartStop { [255, 0, 0] } else { [0, 255, 0] };
                    lights.insert(p.clone(), if self.control_on(s.what) { on } else { [70, 70, 70] });
                }
            }
            self.midi.show(lights);
        } else {
            self.midi.show(Lights::new());
        }
    }

    /// Une commande, sa touche et son bouton.
    pub(crate) fn shortcut_row(&mut self, ui: &mut Ui, what: Control, icon: Icon, name: &str, tip: &str, w: f32) {
        // Commande, bouton, touche, et le reste pour le nom de l'appareil.
        let key_w = 140.0;
        let pad_w = (w - 194.0 - 84.0 - key_w - 18.0).max(140.0);
        let cur = self.db.settings.controls.iter().find(|s| s.what == what).cloned();
        let (key, pad) = cur.map_or((String::new(), None), |s| (s.key, s.pad));
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let (r, resp) = ui.allocate_exact_size(vec2(194.0, 32.0), Sense::hover());
            draw_glyph(ui.painter(), Rect::from_min_size(r.min, vec2(26.0, r.height())), (glyph(icon), SOFT()), 17.0);
            cell(ui.painter(), r.with_min_x(r.left() + 26.0), name, bold(12.5), TEXT(), egui::Align2::LEFT_CENTER);
            resp.on_hover_text(tip);
            let learn = self.w.learn == Some(what);
            if btn(ui, if learn { Look::Primary } else { Look::Neutral }, if learn { t!("Appuyez…") } else { t!("Assigner") }, vec2(84.0, 30.0), true).clicked() {
                self.w.learn = (!learn).then_some(what);
            }
            let key_text = if key.is_empty() { t!("Aucune touche").into() } else { key_label(&key) };
            let pad_text = pad.as_ref().map_or(t!("Aucun bouton MIDI").into(), pad_label);
            for (midi, set, text) in [(false, !key.is_empty(), key_text), (true, pad.is_some(), pad_text)] {
                let (r, resp) = ui.allocate_exact_size(vec2(if midi { pad_w } else { key_w }, 30.0), Sense::hover());
                ui.painter().rect_filled(r, 6.0, FIELD());
                let clip = r.with_max_x(r.right() - if set { 28.0 } else { 0.0 });
                cell(ui.painter(), clip.shrink2(vec2(8.0, 0.0)), &text, reg(12.0), if set { TEXT() } else { FAINT() }, egui::Align2::LEFT_CENTER);
                resp.on_hover_text(&text);
                if set {
                    let x = Rect::from_center_size(pos2(r.right() - 15.0, r.center().y), vec2(24.0, 24.0));
                    let resp = ui.interact(x, ui.id().with((what, midi)), Sense::click()).on_hover_text(t!("Retirer"));
                    center(ui.painter(), x, G_X, icons(12.0), if resp.hovered() { TEXT() } else { MUTED() });
                    if resp.clicked() {
                        for s in self.db.settings.controls.iter_mut().filter(|s| s.what == what) {
                            if midi { s.pad = None } else { s.key.clear() }
                        }
                    }
                }
            }
        });
    }

    pub(crate) fn controls_page(&mut self, ui: &mut Ui, w: f32) {
        heading(ui, t!("Raccourcis clavier et MIDI"));
        hint(ui, t!("Cliquez sur « Assigner », puis appuyez sur une touche du clavier ou sur un bouton de l'appareil MIDI. Échap pour annuler."));
        ui.add_space(4.0);
        for (what, icon, name, tip) in ALL {
            self.shortcut_row(ui, what, icon, tr(name), tr(tip), w);
        }
        if !self.db.settings.action_sets.is_empty() {
            small_label(ui, t!("Actions enregistrées"));
            for (id, name) in self.db.settings.action_sets.iter().map(|s| (s.id, s.name.clone())).collect::<Vec<_>>() {
                self.shortcut_row(ui, Control::Set(id), Icon::Command, &name, &name, w);
            }
        }
        ui.add_space(4.0);
        hint(ui, t!("Les touches agissent dans la fenêtre principale et dans le cartoucheur, où une cartouche qui a la même touche passe avant. La barre d'espace n'agit que devant la page « À l'antenne ». Les boutons MIDI agissent toujours, même quand un autre logiciel est devant."));
        ui.separator();

        heading(ui, t!("Appareils MIDI"));
        check(ui, &mut self.db.settings.midi, t!("Utiliser les appareils MIDI"));
        if self.db.settings.midi {
            let mut list = self.midi.devices();
            // Un même appareil a parfois plusieurs ports : il est montré une fois.
            list.iter_mut().for_each(|d| d.name = device_name(&d.name));
            let mut seen: Vec<crate::midi::Device> = vec![];
            for d in list {
                match seen.iter_mut().find(|s| s.name == d.name) {
                    Some(s) => (s.open, s.lights) = (s.open || d.open, s.lights || d.lights),
                    None => seen.push(d),
                }
            }
            if seen.is_empty() {
                note(ui, t!("Aucun appareil trouvé. Branchez-le : il apparaît ici en deux secondes."));
            }
            for d in seen {
                let (text, col) = match (d.open, d.lights) {
                    (false, _) => (t!("utilisé par un autre logiciel"), WARN()),
                    (_, true) => (t!("connecté, en couleurs"), OK()),
                    _ => (t!("connecté"), OK()),
                };
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(d.name).font(bold(12.5)).color(TEXT()));
                    ui.label(egui::RichText::new(text).font(reg(12.0)).color(col));
                });
            }
        }
        hint(ui, t!("Cartouches : clic droit sur une case du cartoucheur, « Touche ou bouton MIDI... ». Sur un Launchpad de Novation, le bouton prend la couleur de la cartouche, ou le blanc, et clignote à la fin du son."));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Saisie japonaise dans un champ, image par image. `guard` : les touches passent d'abord par le filtre d'egui-winit.
    /// Rend le texte, le nombre d'images où la barre d'espace ou Entrée aurait commandé l'antenne, et si le champ est resté actif.
    fn compose(guard: bool) -> (String, usize, bool) {
        use egui::{Event, ImeEvent::*, Key};
        let key = |key, pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE };
        let ime = Event::Ime;
        let (ctx, mut text, mut fired, mut g) = (egui::Context::default(), String::new(), 0, egui_winit::ImeGuard::default());
        let id = egui::Id::new("champ");
        let frames = vec![
            vec![],
            vec![key(Key::K, true), ime(Enabled), ime(Preedit("ｋ".into()))],
            vec![key(Key::K, false), key(Key::A, true), ime(Preedit("か".into()))],
            // Espace convertit, deux fois, puis Entrée valide.
            vec![key(Key::Space, true), ime(Preedit("化".into())), key(Key::Space, false)],
            vec![key(Key::Space, true)],
            vec![ime(Preedit("歌".into())), key(Key::Space, false)],
            vec![key(Key::Enter, true)],
            vec![ime(Commit("歌".into())), ime(Disabled), key(Key::Enter, false)],
            // Un second mot, abandonné par Échap après un Espace et un Tab.
            vec![ime(Enabled), ime(Preedit("い".into()))],
            vec![key(Key::Space, true)],
            vec![key(Key::Tab, true)],
            vec![key(Key::Escape, true)],
            vec![ime(Preedit(String::new())), ime(Disabled)],
            vec![],
        ];
        let mut focus = false;
        for (n, mut events) in frames.into_iter().enumerate() {
            events.retain(|e| g.keep(e) || !guard);
            let _ = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                // Comme `control_keys`, au début de l'image.
                if n > 0 && !ctx.wants_keyboard_input() && ctx.input(|i| i.key_pressed(Key::Space) || i.key_pressed(Key::Enter)) {
                    fired += 1;
                }
                egui::CentralPanel::default().show(ctx, |ui| {
                    let r = ui.add(egui::TextEdit::singleline(&mut text).id(id));
                    if n == 0 {
                        r.request_focus();
                    }
                    focus = r.has_focus();
                });
            });
        }
        assert!(!g.composing());
        (text, fired, focus)
    }

    #[test]
    fn conversion_japonaise_sans_commande() {
        assert_eq!(compose(true), ("歌".into(), 0, true));
        // Sans le filtre, Entrée fait quitter le champ en pleine conversion et la suite commande l'antenne.
        let (_, fired, focus) = compose(false);
        assert!(fired > 0 && !focus, "{fired}");
    }

    #[test]
    fn une_touche_par_commande() {
        let mut l = Shortcut::first();
        let p = Pad { device: "x".into(), status: 0x90, num: 1 };
        assign(&mut l, Control::Pause, Some("Space".into()), None);
        assign(&mut l, Control::Pause, None, Some(p.clone()));
        assert_eq!((l[0].key.as_str(), l[1].key.as_str()), ("", "Space"));
        assign(&mut l, Control::Next, None, Some(p.clone()));
        assert_eq!((l[0].pad.as_ref(), l[1].pad.as_ref()), (Some(&p), None));
        assert_eq!((key_label("Ctrl+Space"), key_label("PageDown"), key_label("F5")), ("Ctrl+Espace".into(), "PageDown".into(), "F5".into()));
        // Des réglages d'avant cette fonction gardent la barre d'espace.
        let s: crate::model::Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(s.controls, Shortcut::first());
        // L'ancien « Play » donne son bouton à Suivant, qui n'en avait pas.
        let s: crate::model::Settings = serde_json::from_str(
            r#"{"controls":[{"what":"Next","key":"","pad":null},{"what":"Automatic","key":"F2"},{"what":"Play","key":"","pad":{"device":"x","status":144,"num":82}}]}"#,
        )
        .unwrap();
        assert_eq!(s.controls.len(), 2);
        assert_eq!((s.controls[0].what, s.controls[0].pad.as_ref().map(|p| p.num)), (Control::Next, Some(82)));
    }
}
