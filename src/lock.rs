//! Verrouillage global : ce qu'un poste verrouillé a le droit d'ajouter, d'éditer et de supprimer.
//!
//! Le verrou n'existe que dans l'interface. Une action interdite est grisée, porte un cadenas et ne se clique pas ;
//! `lock_asks` la refuse aussi au moment de l'exécuter, si un autre chemin y menait. Rien ici ne lit, ne copie ni
//! n'écrit les fiches de la station : une modification interdite n'a jamais lieu, il n'y a donc rien à annuler.
use egui::{RichText, Ui};

use crate::app::App;
use crate::model::*;
use crate::theme::*;
use crate::widgets::{glyph, Icon};

/// Une permission : vraie si l'action est autorisée sur ce poste.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Key(pub bool);

/// Ce qu'il faut pour qu'un bouton se clique : la permission, et que l'action ait un sens à cet instant.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Gate {
    pub open: bool,
    pub ready: bool,
}

impl Key {
    /// Permise, et possible si `ready`.
    pub fn when(self, ready: bool) -> Gate {
        Gate { open: self.0, ready }
    }
    pub fn and(self, other: Key) -> Key {
        Key(self.0 && other.0)
    }
    pub fn or(self, other: Key) -> Key {
        Key(self.0 || other.0)
    }
}

impl Gate {
    pub fn ok(self) -> bool {
        self.open && self.ready
    }
}

impl From<bool> for Gate {
    fn from(ready: bool) -> Self {
        Gate { open: true, ready }
    }
}
impl From<Key> for Gate {
    fn from(k: Key) -> Self {
        k.when(true)
    }
}

/// Permissions d'une rubrique.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Can {
    pub add: Key,
    pub edit: Key,
    pub delete: Key,
}

impl Can {
    pub const ALL: Can = Can { add: Key(true), edit: Key(true), delete: Key(true) };

    fn of(p: Perm) -> Self {
        Can { add: Key(p.add), edit: Key(p.edit), delete: Key(p.delete) }
    }
}

pub fn padlock() -> &'static str {
    glyph(Icon::Lock)
}

/// Bulle d'une action grisée par le verrouillage.
pub fn why() -> &'static str {
    t!("Verrouillage actif : cette action n'est pas permise sur ce poste.")
}

/// Le libellé d'une action verrouillée : le cadenas prend la place de son icône.
pub fn locked_label(label: &str) -> String {
    let icon = |c: char| ('\u{e000}'..='\u{f8ff}').contains(&c);
    let rest = label.strip_prefix(icon).unwrap_or(label).trim_start();
    if rest.is_empty() {
        padlock().into()
    } else {
        format!("{}  {rest}", padlock())
    }
}

/// Ce que dessine `add` est grisé et ne réagit plus quand la permission manque.
pub fn gate<R>(ui: &mut Ui, key: Key, add: impl FnOnce(&mut Ui) -> R) -> R {
    if key.0 {
        return add(ui);
    }
    ui.scope(|ui| {
        ui.disable();
        add(ui)
    })
    .inner
}

/// Comme [`gate`], pour une fiche : un cadenas l'annonce au-dessus.
pub fn sheet<R>(ui: &mut Ui, key: Key, add: impl FnOnce(&mut Ui) -> R) -> R {
    headline(ui, key);
    gate(ui, key, add)
}

/// Comme [`sheet`], pour une grille qui doit encore défiler : grisée, elle garde la souris.
/// C'est à elle de refuser les clics.
pub fn faded<R>(ui: &mut Ui, key: Key, add: impl FnOnce(&mut Ui) -> R) -> R {
    headline(ui, key);
    ui.scope(|ui| {
        if !key.0 {
            ui.multiply_opacity(0.5);
        }
        add(ui)
    })
    .inner
}

fn headline(ui: &mut Ui, key: Key) {
    if !key.0 {
        ui.label(RichText::new(format!("{}  {}", padlock(), t!("Verrouillé : consultation seule"))).font(bold(12.0)).color(WARN())).on_hover_text(why());
    }
}

/// Ligne d'un menu déroulant classique. Vrai si cliquée.
pub fn item(ui: &mut Ui, gate: impl Into<Gate>, label: &str) -> bool {
    let g = gate.into();
    if g.open {
        return ui.add_enabled(g.ready, egui::Button::new(label)).clicked();
    }
    ui.add_enabled(false, egui::Button::new(locked_label(label))).on_disabled_hover_text(why()).clicked()
}

impl App {
    /// Le poste est verrouillé : les permissions de chaque section s'appliquent.
    pub fn lock_on(&self) -> bool {
        self.db.settings.lock.enabled && !self.cfg_unlocked
    }

    /// Permissions d'une rubrique en ce moment. Toutes accordées sans verrouillage.
    pub fn can(&self, f: impl Fn(&LockCfg) -> Perm) -> Can {
        if self.lock_on() {
            Can::of(f(&self.db.settings.lock))
        } else {
            Can::ALL
        }
    }

    /// Permissions sur une fiche précise : celle qu'on vient d'ajouter ici se remplit et se retire librement.
    pub fn can_on(&self, id: u64, f: impl Fn(&LockCfg) -> Perm) -> Can {
        let can = self.can(f);
        if can.add.0 && self.made_here.contains(&id) {
            Can::ALL
        } else {
            can
        }
    }

    /// Permissions sur plusieurs fiches à la fois.
    pub fn can_on_all(&self, ids: impl IntoIterator<Item = u64>, f: impl Fn(&LockCfg) -> Perm) -> Can {
        let can = self.can(f);
        let mut ids = ids.into_iter().peekable();
        if can.add.0 && ids.peek().is_some() && ids.all(|id| self.made_here.contains(&id)) {
            Can::ALL
        } else {
            can
        }
    }

    /// Retient le numéro d'une fiche ajoutée sur ce poste verrouillé.
    pub fn note_made(&mut self, id: u64) {
        if self.lock_on() {
            self.made_here.insert(id);
        }
    }

    /// Dernier contrôle avant d'exécuter une action : prévient si elle n'est pas permise.
    pub fn lock_asks(&mut self, f: impl Fn(&LockCfg) -> bool) -> bool {
        let ok = self.lock_allows(f);
        self.lock_says(Key(ok))
    }

    /// Le même contrôle, pour une permission déjà connue.
    pub fn lock_says(&mut self, key: Key) -> bool {
        if !key.0 {
            self.act.warn(why());
            self.status = why().into();
        }
        key.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cadenas_a_la_place_de_l_icone() {
        let p = padlock();
        assert_eq!(locked_label(&format!("{G_TRASH}  Supprimer")), format!("{p}  Supprimer"));
        assert_eq!(locked_label("Supprimer"), format!("{p}  Supprimer"));
        assert_eq!(locked_label(G_TRASH), p);
    }

    /// Un clic au milieu de l'écran sur ce que dessine `add`. Vrai si l'action part.
    fn clicks(mut add: impl FnMut(&mut Ui) -> bool) -> bool {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let at = egui::pos2(40.0, 20.0);
        let press = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        let mut hit = false;
        for events in [vec![], vec![egui::Event::PointerMoved(at)], vec![press(true)], vec![press(false)], vec![]] {
            let _ = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| hit |= add(ui));
            });
        }
        hit
    }

    #[test]
    fn une_action_verrouillee_ne_se_clique_pas() {
        let size = egui::vec2(200.0, 40.0);
        for (open, hit) in [(true, true), (false, false)] {
            let k = Key(open);
            assert_eq!(clicks(|ui| btn(ui, Look::Neutral, "Supprimer", size, k).clicked()), hit, "bouton");
            assert_eq!(clicks(|ui| crate::widgets::menu_row(ui, (G_TRASH, TEXT()), "Supprimer", k)), hit, "menu");
            assert_eq!(clicks(|ui| item(ui, k, "Supprimer de la base")), hit, "menu déroulant");
            assert_eq!(clicks(|ui| gate(ui, k, |ui| btn(ui, Look::Neutral, "Ajouter", size, true).clicked())), hit, "zone");
            let mut on = false;
            clicks(|ui| gate(ui, k, |ui| check(ui, &mut on, "Active").changed()));
            assert_eq!(on, hit, "case");
        }
    }
}
