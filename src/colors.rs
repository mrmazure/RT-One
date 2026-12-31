//! Personnalisation : couleur de fond des chansons et des jingles dans les playlists, choisie par
//! des règles (style, catégorie, langue, année, famille, groupe).

use crate::app::App;
use crate::model::*;
use crate::theme::*;
use crate::widgets::{self, Cell};
use crate::windows::{all_languages, all_styles, combo_str, dedup_ci, year_edit};
use egui::{vec2, Color32, Sense, Stroke, Ui};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Target {
    #[default]
    Songs,
    Jingles,
    Ads,
    Streams,
    Events,
    /// Agendas et flashs d'informations.
    News,
}

/// Une couleur et ses conditions. Une condition vide (ou une année à zéro) ne filtre pas.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash, Default)]
#[serde(default)]
pub struct ColorRule {
    pub target: Target,
    pub color: [u8; 3],
    /// L'un des trois styles de la chanson.
    pub style: String,
    pub language: String,
    pub year_from: i32,
    pub year_to: i32,
    pub hits: bool,
    pub family: String,
    pub group: String,
}

/// Couleurs proposées ; le sélecteur donne toutes les autres.
const PALETTE: [[u8; 3]; 12] = [
    [0x8a, 0x2f, 0x36],
    [0x96, 0x50, 0x1e],
    [0x80, 0x6c, 0x1a],
    [0x2f, 0x70, 0x40],
    [0x1d, 0x6e, 0x68],
    [0x20, 0x5c, 0x88],
    [0x44, 0x47, 0x9c],
    [0x68, 0x3e, 0x94],
    [0x92, 0x36, 0x6c],
    [0x62, 0x4c, 0x3a],
    [0x50, 0x59, 0x64],
    [0xe2, 0xc8, 0x62],
];

/// Même libellé, sans tenir compte de la casse ni des espaces autour.
fn same(a: &str, b: &str) -> bool {
    a.trim().chars().flat_map(char::to_lowercase).eq(b.trim().chars().flat_map(char::to_lowercase))
}

/// Condition remplie : vide, ou égale à la valeur.
fn ok(want: &str, have: &str) -> bool {
    want.trim().is_empty() || same(want, have)
}

impl ColorRule {
    pub fn fill(&self) -> Color32 {
        Color32::from_rgb(self.color[0], self.color[1], self.color[2])
    }

    fn song(&self, s: &Song) -> bool {
        self.target == Target::Songs
            && (!self.hits || s.hitlist)
            && (self.year_from == 0 || s.year >= self.year_from)
            // Année inconnue : la chanson n'est pas « d'avant » une date.
            && (self.year_to == 0 || (s.year > 0 && s.year <= self.year_to))
            && ok(&self.language, &s.language)
            && (self.style.trim().is_empty() || [&s.genre, &s.style, &s.genre3].into_iter().any(|x| same(&self.style, x)))
    }

    fn jingle(&self, family: &str, group: &str) -> bool {
        self.target == Target::Jingles && ok(&self.family, family) && ok(&self.group, group)
    }

    /// Ligne aléatoire pas encore tirée : colorée si tout ce qu'elle peut donner remplit la règle.
    fn slot(&self, kind: ItemKind, r: &RandomRule) -> bool {
        let all = |want: &str, list: &[String]| want.trim().is_empty() || (!list.is_empty() && list.iter().all(|x| same(want, x)));
        if kind == ItemKind::Jingle {
            return self.target == Target::Jingles && all(&self.family, &r.jingle_families) && all(&self.group, &r.groups());
        }
        self.target == Target::Songs
            && (!self.hits || r.hits_only)
            && r.ages().all(|(a, b)| (self.year_from == 0 || a >= self.year_from) && (self.year_to == 0 || (b > 0 && b <= self.year_to)))
            && all(&self.style, &r.styles)
            && all(&self.language, &r.languages)
    }
}

/// Couleur de fond de chaque ligne ; la première règle remplie l'emporte.
pub fn row_colors(db: &Database, items: &[PlaylistItem]) -> Vec<Option<Color32>> {
    let rules = &db.settings.color_rules;
    let mut out = vec![None; items.len()];
    if rules.is_empty() {
        return out;
    }
    // Un seul passage sur la base, qui compte des milliers de chansons.
    let ids: HashSet<u64> = items.iter().filter_map(|i| i.song_id).collect();
    let songs: HashMap<u64, &Song> = db.songs.iter().filter(|s| ids.contains(&s.id)).map(|s| (s.id, s)).collect();
    for (it, c) in items.iter().zip(&mut out) {
        // La ligne qui appelle un agenda, puis tout ce qu'il a mis à l'antenne, habillage compris.
        let news = it.news.is_some() || crate::news::calls_news(it);
        let find = |test: &dyn Fn(&ColorRule) -> bool| rules.iter().find(|x| (news && x.target == Target::News) || test(x));
        let hit = if it.event {
            find(&|x| x.target == Target::Events)
        } else {
            match (it.kind, &it.rule) {
                (ItemKind::Song | ItemKind::Jingle, Some(r)) if it.undecided() => find(&|x| x.slot(it.kind, r)),
                (ItemKind::Song, _) => find(&|x| it.song_id.and_then(|id| songs.get(&id)).is_some_and(|s| x.song(s))),
                (ItemKind::Jingle, _) => {
                    let j = db.jingles.iter().find(|j| !it.path.is_empty() && j.path.eq_ignore_ascii_case(&it.path));
                    // Sorti de la bibliothèque, un jingle garde son groupe dans la note.
                    let (family, group) = j.map_or(("", it.note.as_str()), |j| (&j.family, &j.group));
                    find(&|x| x.jingle(family, group))
                }
                (ItemKind::Spot | ItemKind::SequenceMarker, _) => find(&|x| x.target == Target::Ads),
                (ItemKind::Stream, _) => find(&|x| x.target == Target::Streams),
                _ => find(&|_| false),
            }
        };
        *c = hit.map(ColorRule::fill);
    }
    out
}

/// Ce que montre la page, recalculé de temps en temps : la base est trop grande pour chaque image.
struct Facts {
    key: u64,
    at: std::time::Instant,
    styles: Vec<String>,
    languages: Vec<String>,
    families: Vec<String>,
    groups: Vec<String>,
    /// Fichiers colorés par chaque règle.
    counts: Vec<usize>,
}

fn facts(db: &Database, key: u64) -> Facts {
    let any = |v: Vec<String>| std::iter::once(String::new()).chain(v).collect::<Vec<_>>();
    let rules = &db.settings.color_rules;
    let mut counts = vec![0; rules.len()];
    let songs = db.songs.iter().filter_map(|s| rules.iter().position(|r| r.song(s)));
    let jingles = db.jingles.iter().filter_map(|j| rules.iter().position(|r| r.jingle(&j.family, &j.group)));
    for i in songs.chain(jingles) {
        counts[i] += 1;
    }
    for (i, r) in rules.iter().enumerate() {
        match r.target {
            Target::Ads => counts[i] = db.spots.len() + db.sequences.len(),
            Target::Streams => counts[i] = db.ext_streams.len(),
            Target::Events => counts[i] = db.events.len(),
            Target::News => counts[i] = db.bulletins.len(),
            _ => {}
        }
    }
    Facts {
        key,
        at: std::time::Instant::now(),
        styles: any(all_styles(db)),
        languages: any(all_languages(db)),
        families: any(dedup_ci(db.jingles.iter().map(|j| j.family.clone()))),
        groups: any(dedup_ci(db.jingles.iter().map(|j| j.group.clone()))),
        counts,
    }
}

fn color_choice(ui: &mut Ui, color: &mut [u8; 3]) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for c in PALETTE {
            let (r, resp) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
            ui.painter().rect_filled(r.shrink(2.0), 5.0, Color32::from_rgb(c[0], c[1], c[2]));
            if *color == c || resp.hovered() {
                ui.painter().rect_stroke(r.shrink(0.75), 7.0, Stroke::new(1.5_f32, if *color == c { TEXT() } else { MUTED() }));
            }
            if resp.clicked() {
                *color = c;
            }
        }
        ui.add_space(8.0);
        small_label(ui, t!("Autre"));
        ui.color_edit_button_srgb(color).on_hover_text(t!("Choisir une autre couleur"));
    });
}

impl App {
    pub(crate) fn colors_page(&mut self, ui: &mut Ui, w: f32) {
        heading(ui, t!("Couleurs dans les playlists"));
        hint(ui, t!("Couleur de fond des chansons, jingles, publicités, streams externes, événements et agendas / news dans la playlist à l'antenne, et dans l'éditeur de playlists et de modèles."));
        hint(ui, t!("Si plusieurs règles conviennent à un élément, la première de la liste l'emporte. Les fichiers introuvables restent en rouge."));

        let mut h = std::hash::DefaultHasher::new();
        (
            &self.db.settings.color_rules,
            self.db.songs.len(),
            self.db.jingles.len(),
            self.db.spots.len(),
            self.db.sequences.len(),
            self.db.ext_streams.len(),
            self.db.events.len(),
            self.db.bulletins.len(),
        )
            .hash(&mut h);
        let key = h.finish();
        let cache = egui::Id::new("color_facts");
        let old = ui.data(|d| d.get_temp::<Arc<Facts>>(cache));
        let f = old.filter(|f| f.key == key && f.at.elapsed().as_secs() < 5).unwrap_or_else(|| {
            let f = Arc::new(facts(&self.db, key));
            ui.data_mut(|d| d.insert_temp(cache, f.clone()));
            f
        });

        let rules = &mut self.db.settings.color_rules;
        let n = rules.len();
        let (mut remove, mut swap) = (None, None);
        for (i, r) in rules.iter_mut().enumerate() {
            ui.push_id(("color_rule", i), |ui| {
                ui.separator();
                ui.horizontal(|ui| {
                    segmented(
                        ui,
                        &[
                            (Target::Songs, t!("Chansons")),
                            (Target::Jingles, t!("Jingles")),
                            (Target::Ads, t!("Publicités")),
                            (Target::Streams, t!("Streams")),
                            (Target::Events, t!("Événements")),
                            (Target::News, t!("Agenda / News")),
                        ],
                        &mut r.target,
                        (w - 110.0).clamp(380.0, 640.0),
                        6,
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if mini(ui, G_TRASH, t!("Supprimer cette règle")) {
                            remove = Some(i);
                        }
                        if i + 1 < n && mini(ui, G_DOWN, t!("Descendre : moins prioritaire")) {
                            swap = Some((i, i + 1));
                        }
                        if i > 0 && mini(ui, G_UP, t!("Monter : plus prioritaire")) {
                            swap = Some((i, i - 1));
                        }
                    });
                });
                let third = (w - 24.0) / 3.0;
                if matches!(r.target, Target::Songs | Target::Jingles) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        if r.target == Target::Songs {
                            form(ui, t!("Style / genre"), |ui| combo_str(ui, "cr_style", &mut r.style, &f.styles, third));
                            form(ui, t!("Langue"), |ui| combo_str(ui, "cr_lang", &mut r.language, &f.languages, third));
                        } else {
                            form(ui, t!("Famille"), |ui| combo_str(ui, "cr_fam", &mut r.family, &f.families, third));
                            form(ui, t!("Groupe"), |ui| combo_str(ui, "cr_grp", &mut r.group, &f.groups, third));
                        }
                    });
                }
                if r.target == Target::Songs {
                    ui.horizontal(|ui| {
                        small_label(ui, t!("Année de"));
                        year_edit(ui, &mut r.year_from, 70.0);
                        small_label(ui, t!("plage|à"));
                        year_edit(ui, &mut r.year_to, 70.0);
                        small_label(ui, t!("(vide = sans limite)"));
                        ui.add_space(14.0);
                        check(ui, &mut r.hits, t!("Hits seulement"));
                    });
                }
                color_choice(ui, &mut r.color);
                // Aperçu : une ligne telle qu'elle sera dans la playlist.
                let count = f.counts.get(i).copied().unwrap_or(0);
                let (kind, lead, text, what) = match r.target {
                    Target::Songs => (ItemKind::Song, t!("INTERPRÈTE"), t!("Titre de la chanson"), if count > 1 { t!("chansons") } else { t!("chanson") }),
                    Target::Jingles => (ItemKind::Jingle, "", t!("Titre du jingle"), if count > 1 { t!("jingles") } else { t!("jingle") }),
                    Target::Ads => (ItemKind::Spot, "", t!("Séquence / spot publicitaire"), if count > 1 { t!("éléments pub") } else { t!("élément pub") }),
                    Target::Streams => (ItemKind::Stream, "", t!("Stream externe"), if count > 1 { t!("streams") } else { t!("stream") }),
                    Target::Events => (ItemKind::Command, "", t!("Événement à horaire précis"), if count > 1 { t!("événements") } else { t!("événement") }),
                    Target::News => (ItemKind::Command, "", t!("Agenda ou flash info"), if count > 1 { t!("agendas / flashs") } else { t!("agenda / flash") }),
                };
                let icon = if r.target == Target::News { widgets::tinted(widgets::Icon::News) } else { widgets::kind_icon(kind) };
                let cells = [Cell::icon(icon), Cell::num("12:00:00"), Cell::song(lead, text), Cell::new(format!("{count} {what}")).right()];
                widgets::grid_row_on(ui, &cells, &[34.0, 74.0, w - 268.0, 160.0], false, ui.id().with("sample"), Some(r.fill()));
                match r.target {
                    Target::Songs if *r == (ColorRule { color: r.color, ..Default::default() }) => {
                        note(ui, t!("Aucune condition : toutes les chansons prennent cette couleur."));
                    }
                    Target::Jingles if r.family.trim().is_empty() && r.group.trim().is_empty() => {
                        note(ui, t!("Aucune condition : tous les jingles prennent cette couleur."));
                    }
                    Target::Ads => hint(ui, t!("S'applique à l'ensemble des publicités et séquences publicitaires.")),
                    Target::Streams => hint(ui, t!("S'applique à tous les streams externes.")),
                    Target::Events => hint(ui, t!("S'applique à tous les événements programmés.")),
                    Target::News => hint(ui, t!("S'applique à tous les agendas et flashs infos, avec leur intro, leurs virgules et leur outro.")),
                    _ => {}
                }
            });
        }
        if let Some((a, b)) = swap {
            rules.swap(a, b);
        }
        if let Some(i) = remove {
            rules.remove(i);
        }
        ui.separator();
        if push(ui, &tf!("{G_PLUS}  Ajouter une couleur")) {
            let free = PALETTE.into_iter().find(|c| rules.iter().all(|r| r.color != *c));
            rules.push(ColorRule { color: free.unwrap_or(PALETTE[0]), ..Default::default() });
        }
    }

    /// Règles d'exemple pour les captures d'écran.
    pub fn sample_colors(&mut self) {
        let style = |s: &str, c: usize| ColorRule { style: s.into(), color: PALETTE[c], ..Default::default() };
        self.db.settings.color_rules = vec![
            ColorRule { target: Target::Jingles, color: PALETTE[11], ..Default::default() },
            ColorRule { target: Target::News, color: PALETTE[2], ..Default::default() },
            style("Groove/RnB", 7),
            style("Rock", 0),
            ColorRule { year_to: 1989, color: PALETTE[4], ..Default::default() },
            style("Club", 5),
        ];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn la_premiere_regle_remplie_colore_la_ligne() {
        let mut db = Database::default();
        db.songs = vec![
            Song { id: 1, genre: "Pop".into(), genre3: "ROCK ".into(), year: 1985, ..Default::default() },
            Song { id: 2, genre: "Pop".into(), year: 1985, ..Default::default() },
            Song { id: 3, genre: "Pop".into(), year: 0, ..Default::default() },
        ];
        db.jingles = vec![Jingle { id: 9, path: "C:/a.mp3".into(), group: "Matin".into(), ..Default::default() }];
        let (rock, old, matin) = ([1, 0, 0], [2, 0, 0], [3, 0, 0]);
        db.settings.color_rules = vec![
            ColorRule { style: "Rock".into(), color: rock, ..Default::default() },
            ColorRule { year_to: 1989, color: old, ..Default::default() },
            ColorRule { target: Target::Jingles, group: "matin".into(), color: matin, ..Default::default() },
        ];
        // Plusieurs époques : toutes doivent remplir la règle.
        let old_ones = ColorRule { year_to: 1989, ..Default::default() };
        let both = |to| RandomRule { year_from: 1970, year_to: 1979, years: vec![(1980, to)], ..Default::default() };
        assert!(old_ones.slot(ItemKind::Song, &both(1989)) && !old_ones.slot(ItemKind::Song, &both(1999)));
        let slot = |styles: &[&str], year_to| PlaylistItem {
            rule: Some(RandomRule { styles: styles.iter().map(|s| s.to_string()).collect(), year_to, ..Default::default() }),
            ..Default::default()
        };
        let mut items: Vec<PlaylistItem> = db.songs.iter().map(|s| PlaylistItem::from_song(s, s.id)).collect();
        items.push(PlaylistItem { kind: ItemKind::Jingle, path: "c:/A.mp3".into(), ..Default::default() });
        // Une publicité n'est pas concernée.
        items.push(PlaylistItem { kind: ItemKind::Spot, path: "c:/A.mp3".into(), ..Default::default() });
        // Lignes aléatoires d'un modèle : seulement si la règle est sûre d'être remplie.
        items.extend([slot(&["rock"], 0), slot(&["Rock", "Pop"], 0), slot(&["Pop"], 1980)]);
        // Une fois tirée, la ligne prend la couleur de la chanson choisie, pas celle de sa règle.
        items.push(PlaylistItem { rule: slot(&["rock"], 0).rule, ..PlaylistItem::from_song(&db.songs[1], 8) });
        items.push(PlaylistItem { kind: ItemKind::Jingle, rule: Some(RandomRule { jingle_group: "Matin".into(), ..Default::default() }), ..Default::default() });
        let c = |c: [u8; 3]| Some(Color32::from_rgb(c[0], c[1], c[2]));
        assert_eq!(row_colors(&db, &items), [c(rock), c(old), None, c(matin), None, c(rock), None, c(old), c(old), c(matin)]);
        // Agenda : la ligne qui l'appelle, puis ses infos et son habillage ; la première règle remplie l'emporte toujours.
        let agenda = [4, 0, 0];
        db.settings.color_rules.push(ColorRule { target: Target::News, color: agenda, ..Default::default() });
        let id = db.add_bulletin("Agenda");
        let news = Some(crate::news::NewsRef { news: id, block: 1, story: 0, gap: false });
        let rows = [
            db.news_row(id).unwrap(),
            PlaylistItem { kind: ItemKind::VoiceTrack, news, ..Default::default() },
            PlaylistItem { kind: ItemKind::Jingle, news, ..Default::default() },
            PlaylistItem { kind: ItemKind::Jingle, path: "c:/A.mp3".into(), news, ..Default::default() },
            PlaylistItem { event: true, ..db.news_row(id).unwrap() },
            PlaylistItem { kind: ItemKind::VoiceTrack, ..Default::default() },
        ];
        assert_eq!(row_colors(&db, &rows), [c(agenda), c(agenda), c(agenda), c(matin), c(agenda), None]);
        // Conservées dans les réglages, et absentes d'une ancienne base.
        let lu: Settings = serde_json::from_str(&serde_json::to_string(&db.settings).unwrap()).unwrap();
        assert_eq!(lu.color_rules, db.settings.color_rules);
        assert!(serde_json::from_str::<Settings>("{}").unwrap().color_rules.is_empty());
        // Une règle d'avant, avec une catégorie : elle est ignorée, le reste de la règle compte.
        let old: ColorRule = serde_json::from_str(r#"{"category":"Hits","hits":true}"#).unwrap();
        assert!(old.song(&Song { hitlist: true, ..Default::default() }) && !old.song(&Song::default()));
        assert_eq!(facts(&db, 0).counts, [1, 1, 1, 1]);
    }
}
