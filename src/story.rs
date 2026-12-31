//! Une info d'agenda ou de flash : son son, ses dates et ses jours.
//! Même fichier dans RT One (`app/src`) et RT Link (`one/src`) : à garder identique.

use crate::automix::Points;
use crate::model::{ItemKind, Marks, PlaylistItem};
use crate::theme::*;
use crate::windows::{date_edit, days_edit, time_edit};
use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime};
use egui::{RichText, Ui};
use serde::{Deserialize, Serialize};

/// Une info ou un événement d'agenda.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Story {
    pub id: u64,
    pub title: String,
    pub path: String,
    pub duration: f64,
    pub marks: Marks,
    pub fade_out: f64,
    pub points: Points,
    pub enabled: bool,
    /// AAAA-MM-JJ, ou vide : sans limite.
    pub from_date: String,
    pub from_time: u32,
    pub to_date: String,
    pub to_time: u32,
    /// Jours de diffusion, à partir du lundi.
    pub days: Vec<bool>,
    /// Sa place change au hasard à chaque passage, parmi celles des infos qui ont cette case.
    pub shuffle: bool,
}

impl Default for Story {
    fn default() -> Self {
        Story {
            id: 0,
            title: String::new(),
            path: String::new(),
            duration: 0.0,
            marks: Marks::default(),
            fade_out: 0.0,
            points: Points::Todo,
            enabled: true,
            from_date: String::new(),
            from_time: 0,
            to_date: String::new(),
            to_time: 86_340,
            days: vec![true; 7],
            shuffle: false,
        }
    }
}

pub fn moment(date: &str, secs: u32) -> Option<NaiveDateTime> {
    let d = NaiveDate::parse_from_str(date.trim(), "%Y-%m-%d").ok()?;
    Some(d.and_time(chrono::NaiveTime::MIN) + Duration::seconds(secs as i64))
}

impl Story {
    fn begin(&self) -> Option<NaiveDateTime> {
        moment(&self.from_date, self.from_time)
    }
    /// Fin, non comprise ; 23:59 vaut jusqu'à minuit.
    fn end(&self) -> Option<NaiveDateTime> {
        moment(&self.to_date, if self.to_time >= 86_340 { 86_400 } else { self.to_time })
    }
    pub fn over(&self, at: NaiveDateTime) -> bool {
        self.end().is_some_and(|e| at >= e)
    }
    /// Ce jour de la semaine est-il coché ?
    fn day(&self, at: NaiveDateTime) -> bool {
        self.days.get(at.weekday().num_days_from_monday() as usize).copied().unwrap_or(true)
    }
    pub fn every_day(&self) -> bool {
        self.days.iter().all(|d| *d)
    }
    pub fn open(&self, at: NaiveDateTime) -> bool {
        self.enabled && !self.path.trim().is_empty() && !self.over(at) && self.begin().is_none_or(|b| at >= b) && self.day(at)
    }
    /// Aucun jour coché entre ses deux dates.
    fn no_day(&self) -> bool {
        let Some((mut at, end)) = self.begin().zip(self.end()) else { return self.days.len() == 7 && !self.days.contains(&true) };
        for _ in 0..8 {
            if at >= end {
                break;
            }
            if self.day(at) {
                return false;
            }
            at = at.date().and_time(chrono::NaiveTime::MIN) + Duration::days(1);
        }
        true
    }
    pub fn length(&self) -> f64 {
        if self.marks.end > 0.0 { (self.marks.end - self.marks.start).max(0.0) } else { self.duration }
    }
    /// Ses points, prêts à régler.
    pub fn full_marks(&self) -> Marks {
        if self.marks.end > 0.0 { self.marks.clone() } else { Marks { end: self.duration, ..self.marks.clone() } }
    }
    /// Autre son : ses points sont à refaire.
    pub fn set_file(&mut self, path: String) {
        self.duration = crate::audio::quick_duration(&path).unwrap_or(0.0);
        (self.marks, self.fade_out, self.points) = (Marks::default(), 0.0, Points::Todo);
        self.path = path;
    }
    pub fn item(&self, note: &str) -> PlaylistItem {
        PlaylistItem { kind: ItemKind::VoiceTrack, title: self.title.clone(), path: self.path.clone(), marks: self.full_marks(), fade_out: self.fade_out, points: self.points, note: note.into(), ..Default::default() }
    }
}

/// Mélange entre elles les infos qui l'autorisent ; les autres gardent leur place. `pick(n)` : un nombre au hasard sous `n`.
pub fn shuffle(open: &mut [&Story], mut pick: impl FnMut(usize) -> usize) {
    let free: Vec<usize> = (0..open.len()).filter(|i| open[*i].shuffle).collect();
    for k in (1..free.len()).rev() {
        open.swap(free[k], free[pick(k + 1)]);
    }
}

/// Texte tapé dans un champ de recherche, prêt à comparer.
pub fn query(typed: &str) -> String {
    crate::width::fold(typed.trim())
}

/// Infos à montrer d'un agenda pour cette recherche, par leur rang : celles dont le nom ou le fichier convient, ou toutes
/// si c'est le nom de l'agenda. `None` : rien ne convient.
pub fn search<'a>(q: &str, name: &str, stories: impl Iterator<Item = &'a Story>) -> Option<Vec<usize>> {
    let mut n = 0;
    let hits: Vec<usize> = stories
        .enumerate()
        .inspect(|_| n += 1)
        .filter(|(_, s)| crate::width::fold(&s.title).contains(q) || crate::width::fold(s.path.rsplit(['/', '\\']).next().unwrap_or("")).contains(q))
        .map(|x| x.0)
        .collect();
    if crate::width::fold(name).contains(q) && (hits.is_empty() || q.is_empty()) {
        return Some((0..n).collect());
    }
    (!hits.is_empty()).then_some(hits)
}

pub fn state(s: &Story, now: NaiveDateTime, missing: bool) -> (&'static str, egui::Color32) {
    if s.path.is_empty() {
        (t!("Sans son"), BAD())
    } else if missing {
        (t!("Fichier introuvable"), BAD())
    } else if s.over(now) {
        (t!("Terminé"), FAINT())
    } else if !s.enabled {
        (t!("Désactivée"), FAINT())
    } else if s.open(now) {
        (t!("En cours"), OK())
    } else if s.no_day() {
        (t!("Ne passe jamais"), CAUTION())
    } else if s.begin().is_none_or(|b| now >= b) {
        (t!("Pas aujourd'hui"), CAUTION())
    } else {
        (t!("À venir"), CAUTION())
    }
}

/// Date d'une info dans la liste ; `whole` : l'heure qui ne se montre pas.
pub fn when(date: &str, time: u32, whole: u32) -> String {
    let d = date.trim();
    let day = moment(d, 0).map_or(d.to_string(), |d| d.format("%d-%m-%y").to_string());
    match d {
        "" => "—".into(),
        _ if time == whole => day,
        _ => format!("{day} {}", crate::command::hm(time)),
    }
}

pub fn shuffle_edit(ui: &mut Ui, s: &mut Story) {
    check(ui, &mut s.shuffle, t!("Ordre aléatoire autorisé dans l'agenda"))
        .on_hover_text(t!("À chaque passage, les infos qui ont cette case échangent leurs places au hasard. Les autres ne bougent pas."));
}

/// Dates et jours d'une info. `gone` : ce qui arrive à celle dont la date est passée. Vrai si une date a changé.
pub fn dates_form(ui: &mut Ui, s: &mut Story, now: NaiveDateTime, gone: &str) -> bool {
    let old = (s.from_date.clone(), s.to_date.clone(), s.from_time, s.to_time);
    for (label, salt, date, time, first) in [
        (t!("Diffusée à partir du"), "from", &mut s.from_date, &mut s.from_time, 0),
        (t!("Jusqu'au"), "to", &mut s.to_date, &mut s.to_time, 86_340),
    ] {
        form(ui, label, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                date_edit(ui, salt, date, 146.0, t!("Sans limite"));
                if date.trim().is_empty() {
                    *time = first;
                } else {
                    small_label(ui, t!("heure|à"));
                    ui.push_id(salt, |ui| time_edit(ui, time, false));
                }
            });
        });
    }
    form(ui, t!("Jours de diffusion"), |ui| days_edit(ui, &mut s.days));
    let warn = |ui: &mut Ui, t: &str| {
        ui.add(egui::Label::new(RichText::new(t).font(reg(11.5)).color(CAUTION())).wrap());
    };
    if [&s.from_date, &s.to_date].iter().any(|d| !d.trim().is_empty() && moment(d, 0).is_none()) {
        warn(ui, t!("Date incomplète ou incorrecte : elle est ignorée (format AAAA-MM-JJ)."));
    } else if s.over(now) {
        warn(ui, gone);
    } else if s.begin().zip(s.end()).is_some_and(|(a, b)| a >= b) {
        warn(ui, t!("La fin est avant le début : cette info ne passera jamais."));
    } else if s.no_day() {
        warn(ui, t!("Aucun jour coché pendant cette période : cette info ne passera jamais."));
    } else if s.end().is_some() {
        hint(ui, t!("Une fois la fin passée, l'info est retirée toute seule. Le fichier audio, lui, reste sur le disque."));
    } else {
        hint(ui, t!("Sans date de fin, l'info reste jusqu'à ce que vous la retiriez."));
    }
    old != (s.from_date.clone(), s.to_date.clone(), s.from_time, s.to_time)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seules_les_infos_autorisees_changent_de_place() {
        let all: Vec<Story> = (0..6).map(|id| Story { id, shuffle: ![0, 3].contains(&id), ..Default::default() }).collect();
        let mut seen = std::collections::HashSet::new();
        for seed in 0..500usize {
            let (mut l, mut x) = (all.iter().collect::<Vec<_>>(), seed);
            shuffle(&mut l, |n| {
                let r = x % n;
                x /= n;
                r
            });
            let ids: Vec<u64> = l.iter().map(|s| s.id).collect();
            assert_eq!((ids[0], ids[3]), (0, 3));
            seen.insert(ids);
        }
        // Les 24 ordres possibles des quatre autres.
        assert_eq!(seen.len(), 24);
        let mut l: Vec<&Story> = all[..2].iter().collect();
        shuffle(&mut l, |_| unreachable!());
    }
}
