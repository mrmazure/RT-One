//! Chanson ou jingle aléatoire : ses critères, et l'écran où on les choisit.
//! Fichier identique dans RT One et dans RT Link (`one/src`).

use crate::editors::{bpm_edit, right, year_edit};
use crate::model::ItemKind;
use crate::theme::*;
use egui::{vec2, RichText, Ui};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct RandomRule {
    pub styles: Vec<String>,
    pub languages: Vec<String>,
    pub rating_min: u8,
    pub rating_max: u8,
    pub year_from: i32,
    pub year_to: i32,
    /// Tempo ; 0 : sans limite.
    pub bpm_min: f32,
    pub bpm_max: f32,
    /// Autres époques et autres tempos au choix, en plus de la première plage. À part, pour les listes d'avant.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub years: Vec<(i32, i32)>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub bpms: Vec<(f32, f32)>,
    pub hits_only: bool,
    pub comment_filter: String,
    /// Seul groupe de jingles permis ; vide : voir `jingle_groups`. Gardé à part pour les listes d'avant.
    pub jingle_group: String,
    /// Plusieurs groupes au choix ; vide : tous.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub jingle_groups: Vec<String>,
    /// Familles de jingles permises ; vide : toutes.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub jingle_families: Vec<String>,
}

impl Default for RandomRule {
    fn default() -> Self {
        RandomRule {
            styles: vec![],
            languages: vec![],
            rating_min: 1,
            rating_max: 10,
            year_from: 0,
            year_to: 0,
            bpm_min: 0.0,
            bpm_max: 0.0,
            years: vec![],
            bpms: vec![],
            hits_only: false,
            comment_filter: String::new(),
            jingle_group: String::new(),
            jingle_groups: vec![],
            jingle_families: vec![],
        }
    }
}

/// Ce que les critères regardent dans une chanson.
pub struct Traits<'a> {
    pub enabled: bool,
    pub rating: u8,
    pub year: i32,
    pub bpm: f32,
    pub hit: bool,
    pub comment: &'a str,
    pub styles: [&'a str; 3],
    pub language: &'a str,
    /// Temps d'antenne, en secondes ; 0 : inconnu.
    pub secs: f64,
    /// Certains mois, jours, heures ou dates seulement.
    pub limited: bool,
}

fn low(s: &str) -> String {
    s.trim().to_lowercase()
}

/// Même texte, aux majuscules et aux espaces du bord près. Sans copie : appelé des centaines de milliers de fois.
fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.trim(), b.trim());
    if a.is_ascii() && b.is_ascii() { a.eq_ignore_ascii_case(b) } else { a.chars().flat_map(char::to_lowercase).eq(b.chars().flat_map(char::to_lowercase)) }
}

/// « 100-120 », « 100-… » ; `None` : pas de limite.
fn range(a: f64, b: f64) -> Option<String> {
    let v = |n: f64| if n > 0.0 { n.to_string() } else { "…".into() };
    (a > 0.0 || b > 0.0).then(|| format!("{}-{}", v(a), v(b)))
}

impl RandomRule {
    pub fn has_bpm(&self) -> bool {
        self.bpm_min > 0.0 || self.bpm_max > 0.0 || !self.bpms.is_empty()
    }

    /// Une chanson sans tempo connu n'est jamais prise quand un tempo est demandé.
    fn bpm_ok(&self, bpm: f32) -> bool {
        !self.has_bpm() || (bpm > 0.0 && self.tempos().any(|(a, b)| bpm >= a && (b <= 0.0 || bpm <= b)))
    }

    /// Époques permises, la principale laissée vide ne compte pas à côté des autres ; une borne à 0 : sans limite de ce côté.
    pub fn ages(&self) -> impl Iterator<Item = (i32, i32)> + '_ {
        Some((self.year_from, self.year_to)).filter(|p| *p != (0, 0) || self.years.is_empty()).into_iter().chain(self.years.iter().copied())
    }

    /// Tempos permis, écrits de même.
    pub fn tempos(&self) -> impl Iterator<Item = (f32, f32)> + '_ {
        Some((self.bpm_min, self.bpm_max)).filter(|p| *p != (0.0, 0.0) || self.bpms.is_empty()).into_iter().chain(self.bpms.iter().copied())
    }

    fn rest_ok(&self, s: &Traits) -> bool {
        let c = self.comment_filter.trim();
        s.enabled
            && (self.rating_min..=self.rating_max).contains(&s.rating)
            // Comme pour le tempo : une année inconnue ne répond à aucune époque demandée.
            && self.ages().any(|(a, b)| (a == 0 && b == 0) || (s.year > 0 && s.year >= a && (b == 0 || s.year <= b)))
            && (!self.hits_only || s.hit)
            && (self.styles.is_empty() || self.styles.iter().any(|x| s.styles.iter().any(|y| same(x, y))))
            && (self.languages.is_empty() || self.languages.iter().any(|x| same(x, s.language)))
            && (c.is_empty() || s.comment.to_lowercase().contains(&c.to_lowercase()))
    }

    pub fn accepts(&self, s: &Traits) -> bool {
        self.bpm_ok(s.bpm) && self.rest_ok(s)
    }

    /// Règle d'un jingle aléatoire : dans ces familles et ces groupes (vide : tous).
    pub fn jingles(families: Vec<String>, mut groups: Vec<String>) -> Self {
        let jingle_group = if groups.len() == 1 { groups.remove(0) } else { String::new() };
        RandomRule { jingle_group, jingle_groups: groups, jingle_families: families, ..Default::default() }
    }

    /// Groupes de jingles permis ; aucun : tous.
    pub fn groups(&self) -> Vec<String> {
        let one = Some(&self.jingle_group).filter(|g| !g.trim().is_empty());
        one.into_iter().chain(&self.jingle_groups).cloned().collect()
    }

    pub fn accepts_jingle(&self, family: &str, group: &str) -> bool {
        let ok = |want: &[String], have: &str| want.is_empty() || want.iter().any(|w| same(w, have));
        ok(&self.jingle_families, family) && ok(&self.groups(), group)
    }

    /// Familles et groupes demandés, sur une ligne ; vide : tous.
    fn jingle_names(&self) -> String {
        [self.jingle_families.join(", "), self.groups().join(", ")].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
    }

    pub fn jingle_title(&self) -> String {
        let group = self.jingle_names();
        if group.is_empty() { t!("Jingle aléatoire").into() } else { tf!("Jingle aléatoire — {group}") }
    }

    pub fn describe(&self, kind: ItemKind) -> String {
        if kind == ItemKind::Jingle {
            let names = self.jingle_names();
            return if names.is_empty() { t!("Aléatoire : toutes familles").into() } else { tf!("Aléatoire : {}", names) };
        }
        let mut parts = vec![];
        if !self.styles.is_empty() {
            parts.push(tf!("Styles: {}", self.styles.join(", ")));
        }
        if !self.languages.is_empty() {
            parts.push(self.languages.join(", "));
        }
        let ages: Vec<String> = self.ages().filter_map(|(a, b)| range(a as f64, b as f64)).collect();
        let tempos: Vec<String> = self.tempos().filter_map(|(a, b)| range(a as f64, b as f64)).collect();
        if !ages.is_empty() {
            parts.push(ages.join(", "));
        }
        if !tempos.is_empty() {
            parts.push(format!("{} BPM", tempos.join(", ")));
        }
        if self.rating_min > 1 || self.rating_max < 10 {
            parts.push(tf!("Appr. {}-{}", self.rating_min, self.rating_max));
        }
        if self.hits_only {
            parts.push(t!("Rotation Hits").into());
        }
        if !self.comment_filter.trim().is_empty() {
            parts.push(tf!("Comm: {}", self.comment_filter.trim()));
        }
        if parts.is_empty() { t!("Toutes chansons actives").into() } else { parts.join(" · ") }
    }
}

// ---------------------------------------------------------------- Écran

/// Largeur de l'écran des critères.
pub const WIDTH: f32 = 660.0;
/// Hauteur des listes de styles et de langues.
const LIST_H: f32 = 156.0;

/// Chansons permises par la règle, écartées faute de tempo, et actives en tout.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Count {
    pub found: usize,
    pub no_bpm: usize,
    pub active: usize,
    /// Parmi les permises, celles qui ne passent pas tout le temps.
    pub limited: usize,
    pub every: Option<Every>,
}

/// Temps d'antenne moyen entre deux passages d'une même chanson, en secondes.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Every {
    /// Quand seules les chansons de la règle passent.
    pub alone: f64,
    /// Dans la playlist ouverte, avec tout ce qui passe entre ces chansons.
    pub here: Option<f64>,
}

/// Le reste de la playlist où sont les créneaux qu'on règle.
#[derive(Default)]
pub struct Around {
    /// Nombre de créneaux qu'on règle.
    pub mine: usize,
    /// Autres créneaux de chansons aléatoires.
    pub others: Vec<(RandomRule, usize)>,
    /// Temps d'antenne de tout ce qui n'est pas une chanson aléatoire.
    pub air: f64,
}

impl Around {
    pub fn slot(&mut self, r: RandomRule) {
        match self.others.iter_mut().find(|o| o.0 == r) {
            Some(o) => o.1 += 1,
            None => self.others.push((r, 1)),
        }
    }
}

/// Durée comptée pour une chanson quand on ne la connaît pas.
const USUAL: f64 = 210.0;

/// Estime le temps entre deux passages d'une même chanson de la règle. Les autres créneaux comptent aussi quand
/// ils peuvent donner les mêmes chansons. `None` : aucune chanson possible.
pub fn every<'a>(r: &RandomRule, around: &Around, songs: impl Iterator<Item = Traits<'a>>) -> Option<Every> {
    /// Chansons d'un créneau : combien, leur durée totale, et combien sont aussi permises par la règle.
    #[derive(Default)]
    struct Pool(usize, f64, usize);
    let same = around.others.iter().filter(|o| o.0 == *r).map(|o| o.1).sum::<usize>();
    let mine = (around.mine.max(1) + same) as f64;
    let mut others: Vec<(&RandomRule, f64, Pool)> = around.others.iter().filter(|o| o.0 != *r).map(|o| (&o.0, o.1 as f64, Pool::default())).collect();
    let mut own = Pool::default();
    for s in songs.filter(|s| s.enabled) {
        let secs = if s.secs > 1.0 { s.secs } else { USUAL };
        let ok = r.accepts(&s);
        if ok {
            own.0 += 1;
            own.1 += secs;
        }
        for (rule, _, p) in &mut others {
            if rule.accepts(&s) {
                p.0 += 1;
                p.1 += secs;
                p.2 += ok as usize;
            }
        }
    }
    if own.0 == 0 {
        return None;
    }
    let len = |p: &Pool| if p.0 > 0 { p.1 / p.0 as f64 } else { USUAL };
    // Un passage de la playlist : son temps d'antenne, et combien de chansons de la règle il donne.
    let air = around.air + mine * len(&own) + others.iter().map(|(_, n, p)| n * len(p)).sum::<f64>();
    let played = mine + others.iter().filter(|o| o.2 .0 > 0).map(|(_, n, p)| n * p.2 as f64 / p.0 as f64).sum::<f64>();
    let mixed = around.air > 0.0 || !others.is_empty();
    Some(Every { alone: own.1, here: mixed.then(|| own.0 as f64 * air / played) })
}

/// « 45 min », « 5 h 30 », « 3 j 4 h ».
fn span(secs: f64) -> String {
    let min = (secs / 60.0).round().max(1.0) as u64;
    match (min / 60, min % 60) {
        (0, m) => tf!("{m} min"),
        (h, m) if h < 48 => tf!("{h} h {m:02}"),
        _ => {
            let h = (min + 30) / 60;
            tf!("{} j {} h", h / 24, h % 24)
        }
    }
}

pub fn count<'a>(r: &RandomRule, songs: impl Iterator<Item = Traits<'a>>) -> Count {
    let mut n = Count::default();
    for s in songs.filter(|s| s.enabled) {
        n.active += 1;
        if r.bpm_ok(s.bpm) {
            let ok = r.rest_ok(&s);
            n.found += ok as usize;
            n.limited += (ok && s.limited) as usize;
        } else if s.bpm <= 0.0 {
            n.no_bpm += r.rest_ok(&s) as usize;
        }
    }
    n
}

/// Rappel des sons qui ne passent pas tout le temps.
fn limited_note(ui: &mut Ui, n: usize) {
    if n > 0 {
        small_label(ui, &tf!("dont {n} seulement à certains mois, jours, heures ou dates"));
    }
}

fn card(ui: &mut Ui, w: f32, h: f32, add: impl FnOnce(&mut Ui, f32)) {
    egui::Frame::none().fill(CARD()).rounding(8.0).inner_margin(egui::Margin::symmetric(12.0, 10.0)).show(ui, |ui| {
        ui.vertical(|ui| {
            ui.set_width(w - 24.0);
            ui.set_min_height(h);
            ui.spacing_mut().item_spacing.y = 6.0;
            add(ui, w - 24.0);
        });
    });
}

/// Une liste à cocher, avec sa recherche ; rien de coché : tout.
pub fn picks(ui: &mut Ui, w: f32, label: &str, all: &[String], chosen: &mut Vec<String>) {
    let key = ui.id().with(("rule_find", label));
    let mut find: String = ui.data(|d| d.get_temp(key)).unwrap_or_default();
    ui.horizontal(|ui| {
        ui.set_height(24.0);
        heading(ui, label);
        right(ui, |ui| {
            if chosen.is_empty() {
                small_label(ui, t!("Peu importe"));
            } else if btn(ui, Look::Ghost, &tf!("{} choisi(s)  ·  tout enlever", chosen.len()), vec2(0.0, 22.0), true).clicked() {
                chosen.clear();
            }
        });
    });
    if all.len() > 8 {
        field(ui, &mut find, w, t!("Rechercher"), false);
        ui.data_mut(|d| d.insert_temp(key, find.clone()));
    }
    // Ce qui était choisi à l'ouverture vient en tête ; l'ordre ne bouge plus ensuite sous la souris.
    let (now, first_key) = (ui.input(|i| i.time), key.with("first"));
    let first = match ui.data(|d| d.get_temp::<(f64, Vec<String>)>(first_key)) {
        Some((t, l)) if now - t < 1.0 => l,
        _ => chosen.iter().map(|c| low(c)).collect(),
    };
    ui.data_mut(|d| d.insert_temp(first_key, (now, first.clone())));
    let find = low(&find);
    let h = if all.len() > 8 { LIST_H - 34.0 } else { LIST_H };
    egui::ScrollArea::vertical().id_salt(key).max_height(h).min_scrolled_height(h).auto_shrink([false, false]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 1.0;
        // Choisi mais plus présent dans la base : montré quand même, pour pouvoir l'enlever.
        let lost: Vec<String> = chosen.iter().filter(|c| !all.iter().any(|a| low(a) == low(c))).cloned().collect();
        let first = &first;
        let top = |on: bool| all.iter().filter(move |a| first.contains(&low(a)) == on);
        for g in lost.iter().chain(top(true)).chain(top(false)).filter(|g| find.is_empty() || low(g).contains(&find)) {
            let mut on = chosen.iter().any(|x| low(x) == low(g));
            if check(ui, &mut on, g).clicked() {
                if on {
                    chosen.push(g.clone());
                } else {
                    chosen.retain(|x| low(x) != low(g));
                }
            }
        }
        if all.is_empty() {
            note(ui, t!("La liste est vide."));
        }
    });
}

/// Coche ou décoche une plage proposée. Une plage écrite à la main laisse la place ; l'ordre reste celui de `all`.
fn toggle<T: PartialEq + Copy>(all: &[(&str, T, T)], now: &[(T, T)], pick: (T, T)) -> Vec<(T, T)> {
    all.iter().map(|p| (p.1, p.2)).filter(|p| now.contains(p) != (*p == pick)).collect()
}

/// Plages proposées, une ou plusieurs au choix. Vrai s'il y en a plusieurs : il n'y a alors plus une seule plage à écrire.
fn presets<T: PartialEq + Copy + Default>(ui: &mut Ui, all: &[(&str, T, T)], from: &mut T, to: &mut T, more: &mut Vec<(T, T)>) -> bool {
    let none = (T::default(), T::default());
    let now: Vec<(T, T)> = std::iter::once((*from, *to)).filter(|p| *p != none).chain(more.iter().copied()).collect();
    let mut new = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
        for (l, a, b) in all {
            if chip(ui, l, now.contains(&(*a, *b)), vec2(0.0, 24.0)) {
                new = Some(toggle(all, &now, (*a, *b)));
            }
        }
    });
    if now.len() > 1 {
        ui.horizontal(|ui| {
            ui.set_height(26.0);
            small_label(ui, &tf!("{} au choix", now.len()));
            if btn(ui, Look::Ghost, t!("Tout enlever"), vec2(0.0, 24.0), true).clicked() {
                new = Some(vec![]);
            }
        });
    }
    if let Some(mut l) = new {
        (*from, *to) = if l.is_empty() { none } else { l.remove(0) };
        *more = l;
    }
    now.len() > 1
}

/// Tous les critères d'une chanson aléatoire. `of` : la liste où elle se trouve, dont dépend l'estimation. `counted` : refait le compte, seulement quand la règle change.
pub fn edit(ui: &mut Ui, r: &mut RandomRule, styles: &[String], languages: &[String], of: u64, counted: impl Fn(&RandomRule) -> Count) -> Count {
    let w = WIDTH - 32.0;
    ui.set_width(w);
    ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
    let key = egui::Id::new(("rule_count", of));
    let n = match ui.data(|d| d.get_temp::<(RandomRule, Count, f64)>(key)) {
        // Refait aussi de temps en temps : la base peut changer pendant que la fenêtre est ouverte.
        Some((old, n, at)) if old == *r && (0.0..10.0).contains(&(ui.input(|i| i.time) - at)) => n,
        _ => {
            let n = counted(r);
            let at = ui.input(|i| i.time);
            ui.data_mut(|d| d.insert_temp(key, (r.clone(), n, at)));
            n
        }
    };

    // Ce que la règle donne, en une phrase et un nombre.
    card(ui, w, 0.0, |ui, w| {
        let c = match n.found {
            0 => BAD(),
            1..=9 => WARN(),
            _ => OK(),
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new(n.found.to_string()).font(bold(20.0)).color(c));
            ui.label(RichText::new(tf!("chanson(s) possible(s) sur {}", n.active)).font(reg(12.5)).color(SOFT()));
            right(ui, |ui| {
                if n.found == 0 {
                    ui.label(RichText::new(t!("Enlevez un critère")).font(bold(12.0)).color(c));
                } else if n.found < 10 {
                    ui.label(RichText::new(t!("Peu de choix : elles reviendront souvent")).font(bold(12.0)).color(c));
                }
            });
        });
        ui.set_max_width(w);
        limited_note(ui, n.limited);
        if let Some(e) = n.every {
            let alone = span(e.alone);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(RichText::new(t!("Répétition après environ")).font(reg(12.0)).color(SOFT()));
                match e.here.map(span) {
                    Some(here) => {
                        ui.label(RichText::new(here).font(bold(13.0)).color(TEXT()));
                        ui.label(RichText::new(tf!("dans cette playlist  ·  {alone} si rien d'autre ne passe")).font(reg(12.0)).color(SOFT()));
                    }
                    None => {
                        ui.label(RichText::new(alone).font(bold(13.0)).color(TEXT()));
                        ui.label(RichText::new(t!("si rien d'autre ne passe")).font(reg(12.0)).color(SOFT()));
                    }
                }
            })
            .response
            .on_hover_text(t!("Estimation en temps d'antenne, d'après le nombre de chansons possibles, leur durée et tout ce que contient la playlist. C'est une moyenne : une chanson prioritaire revient plus souvent."));
        }
        ui.add(egui::Label::new(RichText::new(r.describe(ItemKind::Song)).font(reg(12.0)).color(MUTED())).truncate());
    });

    let half = (w - 10.0) / 2.0;
    ui.horizontal_top(|ui| {
        card(ui, half, 190.0, |ui, w| picks(ui, w, t!("Styles"), styles, &mut r.styles));
        card(ui, half, 190.0, |ui, w| picks(ui, w, t!("Langues"), languages, &mut r.languages));
    });

    ui.horizontal_top(|ui| {
        card(ui, half, 112.0, |ui, _| {
            heading(ui, t!("Époque"));
            let ages = [("60", 1960, 1969), ("70", 1970, 1979), ("80", 1980, 1989), ("90", 1990, 1999), ("00", 2000, 2009), ("10", 2010, 2019), ("20", 2020, 2029)];
            if presets(ui, &ages, &mut r.year_from, &mut r.year_to, &mut r.years) {
                return;
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                small_label(ui, t!("De l'année"));
                year_edit(ui, &mut r.year_from, 64.0);
                small_label(ui, t!("plage|à"));
                year_edit(ui, &mut r.year_to, 64.0);
            });
            if r.year_from > 0 && r.year_to > 0 && r.year_from > r.year_to {
                ui.label(RichText::new(t!("La première année est après la seconde.")).font(reg(11.5)).color(WARN()));
            }
        });
        card(ui, half, 112.0, |ui, _| {
            heading(ui, t!("Tempo (BPM)"));
            let several = presets(ui, &[(t!("Lent"), 0.0, 95.0), (t!("Moyen"), 95.0, 118.0), (t!("Rapide"), 118.0, 0.0)], &mut r.bpm_min, &mut r.bpm_max, &mut r.bpms);
            if !several {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    small_label(ui, t!("De"));
                    bpm_edit(ui, &mut r.bpm_min, 64.0);
                    small_label(ui, t!("plage|à"));
                    bpm_edit(ui, &mut r.bpm_max, 64.0);
                    small_label(ui, "BPM");
                });
            }
            if !several && r.bpm_min > 0.0 && r.bpm_max > 0.0 && r.bpm_min > r.bpm_max {
                ui.label(RichText::new(t!("Le premier tempo est plus grand que le second.")).font(reg(11.5)).color(WARN()));
            } else if n.no_bpm > 0 {
                small_label(ui, &tf!("{} chanson(s) écartée(s) : tempo pas encore calculé", n.no_bpm));
            }
        });
    });

    card(ui, w, 0.0, |ui, _| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 22.0;
            form(ui, t!("Appréciation"), |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let (a, b) = (r.rating_min, r.rating_max);
                    ui.add_sized(vec2(44.0, 28.0), egui::DragValue::new(&mut r.rating_min).range(1..=10));
                    small_label(ui, t!("plage|à"));
                    ui.add_sized(vec2(44.0, 28.0), egui::DragValue::new(&mut r.rating_max).range(1..=10));
                    // Une borne pousse l'autre : jamais de plage à l'envers.
                    if r.rating_min > a {
                        r.rating_max = r.rating_max.max(r.rating_min);
                    } else if r.rating_max < b {
                        r.rating_min = r.rating_min.min(r.rating_max);
                    }
                });
            });
            form(ui, t!("Commentaire contient"), |ui| field(ui, &mut r.comment_filter, 220.0, t!("Ex: Été, Noël, Soirée..."), false));
            form(ui, "", |ui| check(ui, &mut r.hits_only, t!("Seulement Rotation Hits")));
        });
    });
    n
}

/// Les critères d'un jingle aléatoire : familles et groupes au choix. `count` : jingles permis, actifs en tout, et permis qui ne passent pas tout le temps.
pub fn edit_jingle(ui: &mut Ui, r: &mut RandomRule, families: &[String], groups: &[String], count: impl Fn(&RandomRule) -> (usize, usize, usize)) -> usize {
    let w = WIDTH - 32.0;
    ui.set_width(w);
    ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
    hint(ui, t!("Cochez une ou plusieurs familles, un ou plusieurs groupes. Un fichier actif sera tiré au sort lors de l'élaboration."));
    let (found, active, limited) = count(r);
    card(ui, w, 0.0, |ui, w| {
        let c = if found == 0 { BAD() } else { OK() };
        ui.horizontal(|ui| {
            ui.label(RichText::new(found.to_string()).font(bold(20.0)).color(c));
            ui.label(RichText::new(tf!("jingle(s) / habillage(s) possible(s) sur {}", active)).font(reg(12.5)).color(SOFT()));
            if found == 0 {
                right(ui, |ui| ui.label(RichText::new(t!("Enlevez un critère")).font(bold(12.0)).color(c)));
            }
        });
        ui.set_max_width(w);
        limited_note(ui, limited);
        ui.add(egui::Label::new(RichText::new(r.describe(ItemKind::Jingle)).font(reg(12.0)).color(MUTED())).truncate());
    });
    let (mut fam, mut grp) = (r.jingle_families.clone(), r.groups());
    let half = (w - 10.0) / 2.0;
    ui.horizontal_top(|ui| {
        card(ui, half, 190.0, |ui, w| picks(ui, w, t!("Familles"), families, &mut fam));
        card(ui, half, 190.0, |ui, w| picks(ui, w, t!("Groupes"), groups, &mut grp));
    });
    *r = RandomRule::jingles(fam, grp);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jingles_de_plusieurs_familles_et_groupes() {
        let l = |t: &[&str]| t.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let r = RandomRule::jingles(l(&["Sweeper", "Top"]), l(&["Matin", "Soir"]));
        assert!(r.accepts_jingle(" sweeper", "MATIN") && r.accepts_jingle("Top", "Soir"));
        assert!(!r.accepts_jingle("Top", "Nuit") && !r.accepts_jingle("", "Soir"));
        assert_eq!(r.describe(ItemKind::Jingle), "Aléatoire : Sweeper, Top · Matin, Soir");
        // Un seul groupe : écrit comme avant, et relu de même.
        let one = RandomRule::jingles(vec![], l(&["Matin"]));
        assert!(one == RandomRule { jingle_group: "Matin".into(), ..Default::default() } && one.groups() == ["Matin"]);
        assert!(!serde_json::to_string(&one).unwrap().contains("jingle_groups"));
        assert_eq!(one.jingle_title(), "Jingle aléatoire — Matin");
        assert!(RandomRule::default().accepts_jingle("x", "y"));
    }

    /// Plage principale vide, venue d'un import : seules les autres comptent.
    #[test]
    fn plages_secondaires_seules() {
        let r = RandomRule { years: vec![(1980, 1989)], bpms: vec![(100.0, 120.0)], ..Default::default() };
        assert_eq!(r.ages().collect::<Vec<_>>(), [(1980, 1989)]);
        assert!(r.has_bpm() && r.bpm_ok(110.0) && !r.bpm_ok(90.0));
        assert_eq!(RandomRule::default().ages().collect::<Vec<_>>(), [(0, 0)]);
    }

    #[test]
    fn plusieurs_epoques_et_plusieurs_tempos() {
        let song = |year, bpm| Traits { enabled: true, rating: 5, year, bpm, hit: false, comment: "", styles: [""; 3], language: "", secs: 0.0, limited: false };
        let r = RandomRule { year_from: 1980, year_to: 1989, years: vec![(2000, 2009)], bpm_max: 95.0, bpms: vec![(118.0, 0.0)], ..Default::default() };
        assert!(r.accepts(&song(1985, 80.0)) && r.accepts(&song(2009, 130.0)));
        assert!(!r.accepts(&song(1995, 80.0)) && !r.accepts(&song(1985, 100.0)) && !r.accepts(&song(0, 80.0)) && !r.accepts(&song(1985, 0.0)));
        assert_eq!(r.describe(ItemKind::Song), "1980-1989, 2000-2009 · …-95, 118-… BPM");
        assert_eq!(serde_json::from_str::<RandomRule>(&serde_json::to_string(&r).unwrap()).unwrap(), r);
        // Une seule plage : écrite comme avant.
        let one = serde_json::to_string(&RandomRule { year_from: 1980, ..Default::default() }).unwrap();
        assert!(!one.contains("years") && !one.contains("bpms"));
        // Les cases : dans l'ordre proposé, quel que soit celui des clics ; une plage à la main laisse la place.
        let all = [("80", 1980, 1989), ("90", 1990, 1999), ("00", 2000, 2009)];
        let l = toggle(&all, &toggle(&all, &[(1985, 1987)], (2000, 2009)), (1980, 1989));
        assert_eq!(l, [(1980, 1989), (2000, 2009)]);
        assert_eq!(toggle(&all, &l, (1980, 1989)), [(2000, 2009)]);
        assert!(toggle(&all, &[(1990, 1999)], (1990, 1999)).is_empty());
    }

    #[test]
    fn temps_entre_deux_passages() {
        let song = |style, secs| Traits { enabled: true, rating: 5, year: 0, bpm: 0.0, hit: false, comment: "", styles: ["", style, ""], language: "", secs, limited: false };
        // 20 Pop de 3 min et 10 Rock de 4 min.
        let songs = || (0..30).map(|i| if i < 20 { song("Pop", 180.0) } else { song("Rock", 240.0) });
        let pop = RandomRule { styles: vec!["Pop".into()], ..Default::default() };
        let rock = RandomRule { styles: vec!["Rock".into()], ..Default::default() };
        // Seules : toutes passent une fois avant que la première revienne.
        assert_eq!(every(&pop, &Around::default(), songs()), Some(Every { alone: 3600.0, here: None }));
        let mut a = Around { mine: 1, ..Default::default() };
        a.slot(pop.clone());
        assert_eq!(every(&pop, &a, songs()).unwrap().here, None);
        // Deux Pop, un Rock et 5 min d'autre chose : 15 min par tour, dix tours pour les vingt Pop.
        a.slot(rock.clone());
        a.air = 300.0;
        assert_eq!(every(&pop, &a, songs()).unwrap().here, Some(9000.0));
        // Un créneau « toutes chansons » donne aussi des Pop, deux fois sur trois : 20 / 1,667 tours de 380 s.
        let mut a = Around { mine: 1, ..Default::default() };
        a.slot(RandomRule::default());
        assert!((every(&pop, &a, songs()).unwrap().here.unwrap() - 20.0 / (1.0 + 2.0 / 3.0) * 380.0).abs() < 0.01);
        assert_eq!(every(&RandomRule { year_from: 1990, ..Default::default() }, &a, songs()), None);
        assert_eq!([20.0, 2700.0, 19_800.0, 273_600.0].map(span), ["1 min", "45 min", "5 h 30", "3 j 4 h"]);
    }

    #[test]
    fn criteres_et_tempo() {
        let song = |bpm, style, year| Traits { enabled: true, rating: 5, year, bpm, hit: false, comment: "Été 85", styles: ["", style, ""], language: "French", secs: 0.0, limited: bpm > 90.0 };
        let r = RandomRule { bpm_min: 95.0, bpm_max: 118.0, styles: vec!["pop ".into()], ..Default::default() };
        assert_eq!([95.0, 118.0, 118.5, 94.0, 0.0].map(|b| r.accepts(&song(b, "Pop", 1985))), [true, true, false, false, false]);
        assert!(!r.accepts(&song(100.0, "Rock", 1985)));
        let fast = RandomRule { bpm_min: 118.0, ..Default::default() };
        assert!(fast.accepts(&song(180.0, "Rock", 0)) && !fast.accepts(&song(0.0, "Rock", 0)));
        // Sans tempo demandé, une chanson sans tempo passe.
        assert!(RandomRule::default().accepts(&song(0.0, "", 0)));
        assert_eq!(count(&r, [song(100.0, "Pop", 0), song(0.0, "Pop", 0), song(0.0, "Rock", 0), song(200.0, "Pop", 0)].into_iter()), Count { found: 1, no_bpm: 1, active: 4, limited: 1, every: None });
        assert_eq!(r.describe(ItemKind::Song), "Styles: pop  · 95-118 BPM");
        assert_eq!(fast.describe(ItemKind::Song), "118-… BPM");
        // Une règle d'avant n'a pas de tempo.
        let old: RandomRule = serde_json::from_str(r#"{"styles":["Pop"],"year_from":1980}"#).unwrap();
        assert!(!old.has_bpm() && old.rating_max == 10);
    }
}
