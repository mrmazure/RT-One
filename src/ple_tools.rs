//! Éditeur de playlist : recherche dans la liste éditée et confirmation avant l'envoi à l'antenne.

use crate::app::App;
use crate::dialog::dialog;
use crate::model::*;
use crate::theme::*;
use chrono::{Datelike, NaiveDate};
use egui::{vec2, Color32, RichText, Ui};

/// Minuscules sans accents, pour que « ete » trouve « Été ».
fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in crate::width::fold(s).chars() {
        match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => out.push('a'),
            'ç' => out.push('c'),
            'è' | 'é' | 'ê' | 'ë' => out.push('e'),
            'ì' | 'í' | 'î' | 'ï' => out.push('i'),
            'ñ' => out.push('n'),
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' => out.push('o'),
            'ù' | 'ú' | 'û' | 'ü' => out.push('u'),
            'ÿ' | 'ý' => out.push('y'),
            'œ' => out.push_str("oe"),
            'æ' => out.push_str("ae"),
            '’' => out.push('\''),
            c => out.push(c),
        }
    }
    out
}

/// Lignes dont le titre, l'artiste ou les propriétés contiennent tous les mots cherchés.
pub fn find(items: &[PlaylistItem], query: &str) -> Vec<usize> {
    let q = fold(query);
    let words: Vec<&str> = q.split_whitespace().collect();
    if words.is_empty() {
        return vec![];
    }
    let hit = |it: &PlaylistItem| {
        let text = fold(&format!("{} {}", it.title, it.properties()));
        words.iter().all(|w| text.contains(w))
    };
    items.iter().enumerate().filter(|(_, it)| hit(it)).map(|(i, _)| i).collect()
}

/// Résultat suivant (ou précédent) après la ligne `from`, en repartant de l'autre bout à la fin.
fn step(hits: &[usize], from: Option<usize>, back: bool) -> Option<usize> {
    match (from, back) {
        (None, false) => hits.first(),
        (None, true) => hits.last(),
        (Some(f), false) => hits.iter().find(|&&i| i > f).or(hits.first()),
        (Some(f), true) => hits.iter().rev().find(|&&i| i < f).or(hits.last()),
    }
    .copied()
}

impl App {
    /// Champ de recherche de l'éditeur. Renvoie les lignes trouvées et celle à faire défiler à l'écran.
    pub(crate) fn ple_search_bar(&mut self, ui: &mut Ui) -> (Vec<usize>, Option<usize>) {
        let st = &mut self.w.ple;
        let resp = field(ui, &mut st.search, 230.0, t!("Rechercher dans la playlist"), false);
        let hits = find(&st.edit.items, &st.search);
        let mut go = None;
        if resp.changed() {
            go = step(&hits, None, false);
        } else if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            go = step(&hits, st.sel, ui.input(|i| i.modifiers.shift));
            resp.request_focus();
        }
        let some = !hits.is_empty();
        if btn(ui, Look::Ghost, G_UP, vec2(30.0, 30.0), some).on_hover_text(t!("Résultat précédent (Maj+Entrée)")).clicked() {
            go = step(&hits, st.sel, true);
        }
        if btn(ui, Look::Ghost, G_DOWN, vec2(30.0, 30.0), some).on_hover_text(t!("Résultat suivant (Entrée)")).clicked() {
            go = step(&hits, st.sel, false);
        }
        if !st.search.trim().is_empty() {
            let (text, color) = match st.sel.and_then(|s| hits.iter().position(|&i| i == s)) {
                _ if !some => (t!("Aucun résultat").to_string(), BAD()),
                // Un résultat vient d'être choisi : le compteur suit dès l'image suivante.
                Some(k) => (format!("{} / {}", k + 1, hits.len()), SOFT()),
                None => (tf!("{} trouvé(s)", hits.len()), SOFT()),
            };
            ui.label(RichText::new(text).font(reg(12.0)).color(color));
        }
        if let Some(i) = go {
            st.sel = Some(i);
            st.last_sel = Some(i);
            st.sel_set.clear();
            st.sel_set.insert(i);
            ui.ctx().request_repaint();
        }
        (hits, go)
    }

    /// Changer de playlist avec des changements pas encore sauvés.
    pub(crate) fn leave_window(&mut self, ctx: &egui::Context) {
        let Some(to) = self.w.ple.leaving else { return };
        let title = self.w.ple.edit.title.trim().to_string();
        let may = self.ple_key();
        let (mut open, mut answer) = (true, None);
        dialog(t!("Modifications non enregistrées"), vec2(480.0, 150.0)).id(egui::Id::new("ple_leave")).open(&mut open).show(ctx, |ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 10.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(G_WARNING).font(icons(22.0)).color(WARN()));
                ui.add(egui::Label::new(RichText::new(tf!("« {title} » a été modifiée. Enregistrer les changements ?")).font(bold(14.5)).color(TEXT())).wrap());
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if btn(ui, Look::Neutral, t!("Annuler"), vec2(110.0, 34.0), true).clicked() {
                    answer = Some(0);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if btn(ui, Look::Primary, t!("Enregistrer"), vec2(120.0, 34.0), may).clicked() {
                        answer = Some(2);
                    }
                    if btn(ui, Look::Danger, t!("Ne pas enregistrer"), vec2(160.0, 34.0), true).clicked() {
                        answer = Some(1);
                    }
                });
            });
        });
        if answer.is_none() && open {
            return;
        }
        self.w.ple.leaving = None;
        match answer {
            Some(2) => {
                // Elle est rangée dans sa propre rubrique, même si une autre est affichée.
                let tab = self.w.ple.list_tab;
                if let Some(k) = crate::bin::TABS.iter().position(|k| *k == self.w.ple.edit.kind) {
                    self.w.ple.list_tab = k;
                }
                self.ple_save();
                self.w.ple.list_tab = tab;
            }
            Some(1) => {}
            _ => return,
        }
        match to {
            Some(id) => self.open_playlist(id),
            None => self.w.ple.blank(),
        }
    }

    /// « Charger » de l'éditeur : rien ne part à l'antenne sans cette confirmation.
    pub(crate) fn confirm_air_window(&mut self, ctx: &egui::Context) {
        let Some(p) = &self.w.ple.confirm_air else { return };
        let mut body = vec![if p.append_previous {
            t!("Elle sera ajoutée à la suite de la playlist à l'antenne.")
        } else {
            t!("Elle remplacera les éléments en attente à l'antenne (les publicités restent).")
        }];
        if p.stop_current {
            body.push(t!("Le titre en cours de diffusion sera coupé."));
        }
        if p.nonstop {
            body.push(t!("Playlist en boucle : elle remplacera toute boucle précédente."));
        }
        let mut open = true;
        let mut answer = None;
        dialog(t!("Envoyer à l'antenne"), vec2(460.0, 180.0)).id(egui::Id::new("confirm_air")).open(&mut open).show(ctx, |ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 10.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(G_WARNING).font(icons(22.0)).color(WARN()));
                let name = if p.title.trim().is_empty() { t!("cette playlist").to_string() } else { format!("« {} »", p.title) };
                ui.add(egui::Label::new(RichText::new(tf!("Envoyer {name} à l'antenne ?")).font(bold(14.5)).color(TEXT())).wrap());
            });
            ui.label(RichText::new(body.join("\n")).font(reg(13.0)).color(SOFT()));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if btn(ui, Look::Primary, t!("Envoyer"), vec2(120.0, 34.0), true).clicked() {
                        answer = Some(true);
                    }
                    if btn(ui, Look::Neutral, t!("Annuler"), vec2(100.0, 34.0), true).clicked() {
                        answer = Some(false);
                    }
                });
            });
        });
        if answer.is_none() && open {
            return;
        }
        if let (Some(p), Some(true)) = (self.w.ple.confirm_air.take(), answer) {
            // Avant le chargement : un refus (fichier manquant...) affiche ensuite son propre message.
            self.status = tf!("« {} » envoyée à l'antenne", p.title);
            self.engine.load_playlist(&mut self.db, &p, false);
        }
    }
}

/// Conflit de programmation détecté avec une autre playlist à la même date et à la même heure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaylistConflict {
    pub id: u64,
    pub title: String,
    pub time_sec: u32,
    /// Résumé lisible du chevauchement (date précise, période ou jours communs).
    pub when: String,
}

fn parse_iso_date(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok()
}

/// Bornes de diffusion `(début, fin)` d'une playlist programmée, alignées sur `engine.rs`.
/// Renvoie `None` si une date est invalide ou si la plage est vide (`début > fin`).
fn date_bounds(p: &SavedPlaylist) -> Option<(Option<NaiveDate>, Option<NaiveDate>)> {
    let s_raw = p.start_date.trim();
    let e_raw = p.end_date.trim();
    let start = if s_raw.is_empty() { None } else { Some(parse_iso_date(s_raw)?) };
    if !s_raw.is_empty() && e_raw.is_empty() {
        return Some((start, start));
    }
    let end = if e_raw.is_empty() { None } else { Some(parse_iso_date(e_raw)?) };
    if let (Some(a), Some(b)) = (start, end) {
        if a > b {
            return None;
        }
    }
    Some((start, end))
}

fn fmt_iso(d: NaiveDate) -> String {
    crate::editors::fmt_date(&d.format("%Y-%m-%d").to_string())
}

/// Si deux playlists programmées peuvent se déclencher le même jour, décrit le chevauchement.
fn common_schedule_label(a: &SavedPlaylist, b: &SavedPlaylist) -> Option<String> {
    if a.kind != PlaylistKind::Scheduled || b.kind != PlaylistKind::Scheduled {
        return None;
    }
    let (a_lo, a_hi) = date_bounds(a)?;
    let (b_lo, b_hi) = date_bounds(b)?;
    let lo = match (a_lo, b_lo) {
        (Some(x), Some(y)) => Some(x.max(y)),
        (x, y) => x.or(y),
    };
    let hi = match (a_hi, b_hi) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, y) => x.or(y),
    };
    if let (Some(x), Some(y)) = (lo, hi) {
        if x > y {
            return None;
        }
    }
    let mut common = [false; 7];
    for (wd, slot) in common.iter_mut().enumerate() {
        let a_on = a.days.get(wd).copied().unwrap_or(true);
        let b_on = b.days.get(wd).copied().unwrap_or(true);
        *slot = a_on && b_on;
    }
    // Si la période commune dure moins de 7 jours, vérifie les vrais jours de semaine présents.
    let days_mask = match (lo, hi) {
        (Some(x), Some(y)) if (y - x).num_days() < 6 => {
            let mut seen = [false; 7];
            let mut d = x;
            while d <= y {
                let wd = d.weekday().num_days_from_monday() as usize;
                if common[wd] {
                    seen[wd] = true;
                }
                match d.succ_opt() {
                    Some(next) => d = next,
                    None => break,
                }
            }
            seen
        }
        _ => common,
    };
    if !days_mask.iter().any(|&v| v) {
        return None;
    }
    let label = match (lo, hi) {
        (Some(x), Some(y)) if x == y => fmt_iso(x),
        (Some(x), Some(y)) => format!("{} ({} → {})", crate::windows::days_label(&days_mask), fmt_iso(x), fmt_iso(y)),
        (Some(x), None) => tf!("{} (dès le {})", crate::windows::days_label(&days_mask), fmt_iso(x)),
        (None, Some(y)) => tf!("{} (jusqu'au {})", crate::windows::days_label(&days_mask), fmt_iso(y)),
        (None, None) => crate::windows::days_label(&days_mask),
    };
    Some(label)
}

/// Détecte toutes les playlists programmées entrant en conflit avec `target`
/// (même horaire HH:MM:SS et au moins une date / un jour de semaine en commun).
pub fn find_schedule_conflicts(target: &SavedPlaylist, exclude_id: Option<u64>, others: &[SavedPlaylist]) -> Vec<PlaylistConflict> {
    if target.kind != PlaylistKind::Scheduled || !target.scheduled {
        return vec![];
    }
    let target_sec = target.start_minute * 60 + target.start_second;
    others
        .iter()
        .filter(|p| Some(p.id) != exclude_id && p.kind == PlaylistKind::Scheduled && p.scheduled)
        .filter(|p| p.start_minute * 60 + p.start_second == target_sec)
        .filter_map(|p| {
            let when = common_schedule_label(target, p)?;
            Some(PlaylistConflict {
                id: p.id,
                title: p.title.clone(),
                time_sec: target_sec,
                when,
            })
        })
        .collect()
}

/// Bandeau d'avertissement bien visible affiché lorsque la playlist éditée chevauche une autre playlist.
pub fn schedule_conflict_banner(ui: &mut Ui, conflicts: &[PlaylistConflict], compact: bool) {
    if conflicts.is_empty() {
        return;
    }
    let bg = Color32::from_rgba_unmultiplied(REC().r(), REC().g(), REC().b(), 36);
    let border = egui::Stroke::new(1.5_f32, REC());
    egui::Frame::none()
        .fill(bg)
        .stroke(border)
        .rounding(8.0)
        .inner_margin(egui::Margin::symmetric(if compact { 10.0 } else { 12.0 }, if compact { 8.0 } else { 9.0 }))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let title = if conflicts.len() == 1 {
                t!("Attention : chevauchement de playlist détecté !").to_string()
            } else {
                tf!("Attention : {} chevauchements de playlists détectés !", conflicts.len())
            };
            ui.horizontal(|ui| {
                ui.label(RichText::new(G_WARNING).font(icons(if compact { 15.0 } else { 18.0 })).color(BAD()));
                ui.add(egui::Label::new(RichText::new(title).font(bold(if compact { 12.0 } else { 13.0 })).color(BAD())).wrap());
            });
            ui.add_space(3.0);
            for c in conflicts {
                let hm = fmt_hms(c.time_sec as i64);
                let line = format!("• « {} » — {}  ({})", c.title, hm, c.when);
                ui.add(egui::Label::new(RichText::new(line).font(reg(if compact { 11.5 } else { 12.0 })).color(TEXT())).wrap());
            }
            if !compact {
                ui.add_space(2.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(t!("Une seule playlist pourra être lancée à cet horaire exact (celle dont la date est la plus précise sera prioritaire)."))
                            .font(reg(11.0))
                            .color(SOFT()),
                    )
                    .wrap(),
                );
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sched(id: u64, title: &str, h: u32, m: u32, s: u32, start: &str, end: &str, days: [bool; 7]) -> SavedPlaylist {
        SavedPlaylist {
            id,
            title: title.into(),
            kind: PlaylistKind::Scheduled,
            start_minute: h * 60 + m,
            start_second: s,
            start_date: start.into(),
            end_date: end.into(),
            days: days.to_vec(),
            ..Default::default()
        }
    }

    #[test]
    fn detecte_chevauchements_playlists() {
        let all = [true; 7];
        let mon_fri = [true, true, true, true, true, false, false];
        let sat_sun = [false, false, false, false, false, true, true];

        let p1 = sched(1, "Matinale", 8, 0, 0, "", "", mon_fri);
        let p2 = sched(2, "Spéciale", 8, 0, 0, "2026-12-25", "", all); // vendredi 25/12/2026
        let p3 = sched(3, "Week-end", 8, 0, 0, "", "", sat_sun);
        let p4 = sched(4, "Midi", 12, 0, 0, "", "", all);
        let p5 = sched(5, "Spéciale samedi", 8, 0, 0, "2026-12-26", "", all); // samedi 26/12/2026
        let mut tpl = sched(6, "Modèle", 8, 0, 0, "", "", all);
        tpl.kind = PlaylistKind::Template;

        let all_pls = vec![p1.clone(), p2.clone(), p3.clone(), p4.clone(), p5.clone(), tpl];

        // p1 chevauche p2 (vendredi 25/12/2026 à 08:00:00), mais pas p3 (week-end), p4 (12:00), p5 (samedi), ni tpl (modèle).
        let c1 = find_schedule_conflicts(&p1, Some(1), &all_pls);
        assert_eq!(c1.len(), 1);
        assert_eq!(c1[0].id, 2);
        assert!(c1[0].when.contains("25-12-26"));

        // p3 chevauche p5 (samedi 26/12/2026 à 08:00:00).
        let c3 = find_schedule_conflicts(&p3, Some(3), &all_pls);
        assert_eq!(c3.len(), 1);
        assert_eq!(c3[0].id, 5);

        // Un horaire différent (seconde différente) ne crée pas de conflit.
        let p1_sec = sched(9, "Décalée", 8, 0, 5, "", "", all);
        assert!(find_schedule_conflicts(&p1_sec, Some(9), &all_pls).is_empty());

        // Une nouvelle playlist non enregistrée (exclude_id = None) est aussi vérifiée.
        let p_new = sched(0, "Nouvelle", 8, 0, 0, "2026-12-25", "", all);
        let cn = find_schedule_conflicts(&p_new, None, &all_pls);
        assert_eq!(cn.len(), 2); // chevauche p1 et p2

        // Plage courte qui ne tombe pas sur un jour commun.
        let p_range = sched(10, "Plage week-end", 8, 0, 0, "2026-12-26", "2026-12-27", all);
        let cr = find_schedule_conflicts(&p_range, Some(10), &[p1]);
        assert!(cr.is_empty());
    }

    #[test]
    fn recherche_dans_la_playlist_editee() {
        let row = |t: &str| PlaylistItem { title: t.into(), ..Default::default() };
        let items = [row("Indochine - L'aventurier"), row("Céline Dion - J'irai où tu iras"), row("Jingle été"), row("INDOCHINE - Trois nuits")];
        assert_eq!(find(&items, "indochine"), [0, 3]);
        assert_eq!(find(&items, "nuits indo"), [3]);
        assert_eq!(find(&items, "celine"), [1]);
        assert_eq!(find(&items, "ETE"), [2]);
        assert!(find(&items, "  ").is_empty() && find(&items, "absent").is_empty());
        // Suivant et précédent font le tour.
        assert_eq!(step(&[0, 3], Some(0), false), Some(3));
        assert_eq!(step(&[0, 3], Some(3), false), Some(0));
        assert_eq!(step(&[0, 3], Some(0), true), Some(3));
        assert_eq!(step(&[], Some(0), false), None);
    }
}
