//! Modèles intégrés dans une playlist ou dans un autre modèle : la ligne n'est qu'une référence.
//! Son contenu n'est généré qu'au passage à l'antenne de la playlist qui la contient.

use crate::app::{advance, App};
use crate::dialog::dialog;
use crate::engine::{self, Engine, Request};
use crate::model::*;
use crate::theme::*;
use crate::widgets;
use crate::windows::right;
use egui::vec2;

/// Temps d'antenne d'une liste, en secondes.
fn total(items: &[PlaylistItem]) -> f64 {
    items.iter().enumerate().map(|(i, it)| advance(it, &items[i + 1..])).sum()
}

/// Durée approximative, lisible d'un coup d'œil : « ≈ 1 h 32 ».
pub fn about(secs: f64) -> String {
    let min = (secs / 60.0).round() as i64;
    match (min / 60, min % 60) {
        _ if secs < 1.0 => t!("durée inconnue").into(),
        (0, 0) => t!("≈ 1 min").into(),
        (0, m) => tf!("≈ {m} min"),
        (h, m) => format!("≈ {h} h {m:02}"),
    }
}

/// Identifiant unique et croissant pour chaque instance de modèle ouverte à l'antenne.
pub(crate) fn next_template_group() -> u64 {
    use std::sync::{atomic::{AtomicU64, Ordering}, OnceLock};
    static NEXT: OnceLock<AtomicU64> = OnceLock::new();
    let counter = NEXT.get_or_init(|| {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| (d.as_secs() & 0xffff_ffff) << 16)
            .unwrap_or(1);
        AtomicU64::new(seed.max(1))
    });
    counter.fetch_add(1, Ordering::Relaxed)
}

/// Lignes ouvertes au plus par les modèles d'une liste : des semaines d'antenne.
const MAX_ITEMS: usize = 20_000;

impl Database {
    fn playlist(&self, id: Option<u64>) -> Option<&SavedPlaylist> {
        self.playlists.iter().find(|p| Some(p.id) == id)
    }

    /// Faux si la ligne vise un modèle supprimé depuis.
    pub fn has_template(&self, it: &PlaylistItem) -> bool {
        self.playlist(it.template_id).is_some()
    }

    /// Remplace chaque modèle par ses lignes, à tous les niveaux. `trail` : les listes déjà ouvertes,
    /// pour qu'un modèle ne se contienne jamais lui-même. `lost` : ce qui n'a pas pu l'être.
    /// Avec `tag`, chaque instance de modèle ouverte reçoit un identifiant `from_template` unique.
    fn open_templates(&self, items: &[PlaylistItem], trail: &mut Vec<u64>, lost: &mut Vec<String>, tag: bool) -> Vec<PlaylistItem> {
        self.open_some(items, trail, lost, tag, &mut MAX_ITEMS.clone())
    }

    /// `left` : lignes encore permises. Des modèles qui s'appellent plusieurs fois l'un l'autre se multiplient sans fin.
    fn open_some(&self, items: &[PlaylistItem], trail: &mut Vec<u64>, lost: &mut Vec<String>, tag: bool, left: &mut usize) -> Vec<PlaylistItem> {
        let mut out = Vec::with_capacity(items.len());
        for it in items {
            if trail.len() > 1 {
                if *left == 0 {
                    break;
                }
                *left -= 1;
                if *left == 0 {
                    lost.push(tf!("Modèles intégrés : plus de {MAX_ITEMS} lignes, la suite est laissée de côté"));
                    break;
                }
            }
            if it.kind != ItemKind::Template {
                out.push(it.clone());
                continue;
            }
            match self.playlist(it.template_id) {
                None => lost.push(tf!("Modèle « {} » ignoré : il a été supprimé", it.title)),
                Some(p) if trail.contains(&p.id) => lost.push(tf!("Modèle « {} » ignoré : il se contient lui-même", p.title)),
                Some(p) => {
                    let is_root = tag && trail.len() == 1;
                    trail.push(p.id);
                    let mut expanded = self.open_some(&p.items, trail, lost, tag, left);
                    if is_root {
                        let gid = next_template_group();
                        for x in &mut expanded {
                            x.from_template = Some(gid);
                        }
                    }
                    out.extend(expanded);
                    trail.pop();
                }
            }
        }
        out
    }

    /// Le modèle `from` est-il `target`, ou le contient-il ?
    fn reaches(&self, from: u64, target: u64, seen: &mut Vec<u64>) -> bool {
        if from == target {
            return true;
        }
        if seen.contains(&from) {
            return false;
        }
        seen.push(from);
        let inner = self.playlist(Some(from)).map_or(&[][..], |p| &p.items);
        inner.iter().filter_map(|i| i.template_id).any(|id| self.reaches(id, target, seen))
    }

    /// Ce qui entoure les créneaux de chansons `mine` de la playlist `p`, modèles intégrés compris.
    pub fn around(&self, p: &SavedPlaylist, mine: &[usize]) -> crate::random_rule::Around {
        let rest: Vec<PlaylistItem> = p.items.iter().enumerate().filter(|(i, _)| !mine.contains(i)).map(|(_, it)| it.clone()).collect();
        let rest = self.open_templates(&rest, &mut vec![p.id], &mut vec![], false);
        let mut a = crate::random_rule::Around { mine: mine.len().max(1), ..Default::default() };
        for (i, it) in rest.iter().enumerate() {
            match &it.rule {
                Some(r) if it.kind == ItemKind::Song => a.slot(r.clone()),
                _ => a.air += advance(it, &rest[i + 1..]),
            }
        }
        a
    }

    /// Durée estimée d'une playlist ou d'un modèle, en secondes, modèles intégrés compris.
    pub fn estimated_length(&self, p: &SavedPlaylist) -> f64 {
        total(&self.open_templates(&p.items, &mut vec![p.id], &mut vec![], false))
    }

    /// Ligne de playlist qui vise le modèle `p`, avec sa durée estimée.
    pub fn template_item(&self, p: &SavedPlaylist) -> PlaylistItem {
        let end = self.estimated_length(p);
        PlaylistItem {
            kind: ItemKind::Template,
            title: p.title.clone(),
            marks: Marks { end, ..Default::default() },
            template_id: Some(p.id),
            ..Default::default()
        }
    }

    /// Remet à jour le nom et la durée des modèles intégrés, modifiés depuis leur insertion.
    pub fn refresh_templates(&self, items: &mut [PlaylistItem]) {
        for it in items.iter_mut().filter(|i| i.kind == ItemKind::Template) {
            if let Some(p) = self.playlist(it.template_id) {
                let now = self.template_item(p);
                it.title = now.title;
                it.marks = now.marks;
            }
        }
    }

    /// Nombre de playlists et de modèles où le modèle `id` est intégré.
    pub fn template_uses(&self, id: u64) -> usize {
        self.playlists.iter().filter(|p| p.kind != PlaylistKind::Trashed && p.items.iter().chain(&p.template_items).any(|i| i.template_id == Some(id))).count()
    }
}

impl Engine {
    /// Ouvre les modèles intégrés de la liste `id`, qui passe à l'antenne. Leurs créneaux restent à
    /// tirer au sort. `None` : il ne reste rien à diffuser.
    pub(crate) fn open_templates(&mut self, db: &Database, id: u64, items: Vec<PlaylistItem>) -> Option<Vec<PlaylistItem>> {
        if !items.iter().any(|i| i.kind == ItemKind::Template) {
            return Some(items);
        }
        let mut lost = vec![];
        let out = db.open_templates(&items, &mut vec![id], &mut lost, true);
        for t in lost {
            crate::logger::log("ERROR", &t);
            self.requests.push(Request::Message(t));
        }
        (!out.is_empty()).then_some(out)
    }

    /// Génère un modèle directement dans la playlist à l'antenne, à la position `at`.
    pub fn insert_template(&mut self, db: &mut Database, at: usize, row: &PlaylistItem) {
        let Some(mut items) = self.open_templates(db, 0, vec![row.clone()]) else { return };
        for it in &mut items {
            it.uid = db.new_id();
        }
        let now = crate::ntp::now().timestamp() + self.time_to_next() as i64;
        let (queued, times) = engine::planned_plays(db, &db.queue, now);
        let at = at.min(db.queue.len());
        let mut played = engine::plays_on_air(db, times[at] + engine::air_length(&items));
        played.extend(queued);
        let items = engine::resolve_items(db, &mut self.rng, items, times[at], played, false);
        db.queue.splice(at..at, items);
    }
}

impl App {
    /// Fenêtre « Insérer un modèle ».
    pub(crate) fn pick_template_window(&mut self, ctx: &egui::Context) {
        let Some((at, to_editor)) = self.w.pick_template else { return };
        let edited = self.w.ple.editing_id.filter(|_| to_editor);
        let all = || self.db.playlists.iter().filter(|p| p.kind == PlaylistKind::Template);
        // Un modèle qui contient déjà la liste modifiée tournerait en rond.
        let shown: Vec<&SavedPlaylist> = all().filter(|p| !edited.is_some_and(|id| self.db.reaches(p.id, id, &mut vec![]))).collect();
        let hidden = all().count() - shown.len();
        let (mut open, mut cancel, mut chosen) = (true, false, None);
        dialog(self.put_title(t!("Insérer un modèle")), vec2(480.0, 440.0)).id(egui::Id::new("pick_template_dlg")).open(&mut open).show(ctx, |ui| {
            ui.set_width(448.0);
            hint(
                ui,
                if to_editor {
                    t!("Le modèle est inséré sur une seule ligne. Ses titres ne sont choisis qu'au passage à l'antenne de la playlist.")
                } else {
                    t!("Cette playlist est déjà à l'antenne : le contenu du modèle est généré tout de suite.")
                },
            );
            ui.add_space(6.0);
            egui::ScrollArea::vertical().id_salt("pick_template_scroll").max_height(300.0).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 3.0;
                if shown.is_empty() {
                    note(ui, t!("Aucun modèle à insérer. Créez-en un dans l'onglet « Modèles » de l'éditeur de playlists."));
                }
                for p in &shown {
                    // La durée d'un modèle demande de parcourir ceux qu'il contient.
                    if widgets::far_row(ui, 46.0) {
                        continue;
                    }
                    let row = ui.id().with(("ptpl", p.id));
                    let sub = tf!("{} objets", p.items.len());
                    let len = fmt_hms(self.db.template_item(p).length() as i64);
                    if widgets::list_row(ui, row, false, Some(widgets::kind_icon(ItemKind::Template)), ("", &p.title), &sub, &len).clicked() {
                        chosen = Some(p.id);
                    }
                }
            });
            if hidden > 0 {
                small_label(ui, t!("Le modèle ouvert, et ceux qui le contiennent, ne sont pas proposés."));
            }
            ui.add_space(6.0);
            // Une rangée fixe la hauteur : seule, `right` prendrait toute celle que `dialog` met à disposition.
            ui.horizontal(|ui| right(ui, |ui| cancel = btn(ui, Look::Neutral, t!("Annuler"), vec2(100.0, 32.0), true).clicked()));
        });
        if let Some(it) = chosen.and_then(|id| self.db.playlist(Some(id))).map(|p| self.db.template_item(p)) {
            self.status = tf!("Modèle « {} » {}", it.title, if to_editor { t!("inséré") } else { t!("généré dans la playlist à l'antenne") });
            self.put_item(at, to_editor, it);
        }
        if cancel || !open || chosen.is_some() {
            self.w.pick_template = None;
        }
    }

    /// Exemple pour `--open nested` et `--open picktemplate`.
    pub fn sample_nested(&mut self) {
        let slot = |k: u64| PlaylistItem { uid: 900 + k, title: t!("Chanson aléatoire").into(), marks: Marks { end: 200.0, ..Default::default() }, rule: Some(Default::default()), ..Default::default() };
        let model = |id, title: &str, n| SavedPlaylist { id, title: title.into(), kind: PlaylistKind::Template, items: (0..n).map(slot).collect(), ..Default::default() };
        self.db.playlists.extend([model(9_000_001, "Heure des années 80", 14), model(9_000_002, t!("Matinale"), 9)]);
        let rows: Vec<PlaylistItem> = self.db.playlists.iter().filter(|p| p.id > 9_000_000).map(|p| self.db.template_item(p)).collect();
        let gone = PlaylistItem { template_id: Some(1), title: "Ancien modèle".into(), ..rows[0].clone() };
        self.w.ple.edit = SavedPlaylist { title: "Journée".into(), items: vec![slot(1), rows[0].clone(), slot(2), rows[1].clone(), gone], ..Default::default() };
        self.w.ple.editing_id = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: u64) -> PlaylistItem {
        PlaylistItem { kind: ItemKind::Template, title: format!("M{id}"), template_id: Some(id), ..Default::default() }
    }
    fn song(t: &str) -> PlaylistItem {
        PlaylistItem { title: t.into(), marks: Marks { end: 100.0, ..Default::default() }, ..Default::default() }
    }
    fn slot() -> PlaylistItem {
        PlaylistItem { rule: Some(Default::default()), ..song("?") }
    }
    fn list(id: u64, items: Vec<PlaylistItem>) -> SavedPlaylist {
        SavedPlaylist { id, title: format!("M{id}"), kind: PlaylistKind::Template, items, ..Default::default() }
    }
    fn base() -> Database {
        let songs = (100..140).map(|id| Song { id, artist: format!("A{id}"), title: format!("T{id}"), marks: Marks { end: 100.0, ..Default::default() }, ..Default::default() }).collect();
        Database { songs, playlists: vec![list(1, vec![slot(), row(2), slot()]), list(2, vec![song("fixe"), slot()])], ..Default::default() }
    }
    fn titles(q: &[PlaylistItem]) -> Vec<&str> {
        q.iter().map(|i| i.title.as_str()).collect()
    }

    /// Chaque modèle appelle dix fois le suivant : sans limite, un milliard de lignes.
    #[test]
    fn modeles_en_cascade() {
        let mut playlists: Vec<_> = (1..10).map(|id| list(id, (0..10).map(|_| row(id + 1)).collect())).collect();
        playlists.push(list(10, vec![song("x")]));
        let db = Database { playlists, ..Default::default() };
        let mut lost = vec![];
        let out = db.open_templates(&[row(1)], &mut vec![0], &mut lost, true);
        assert!(!out.is_empty() && out.len() <= MAX_ITEMS && lost.len() == 1, "{} {lost:?}", out.len());
        assert!(db.estimated_length(&db.playlists[0]) > 0.0);
    }

    #[test]
    fn duree_estimee_d_une_playlist() {
        let db = base();
        // Les modèles intégrés comptent : slot + (fixe + slot) + slot.
        assert_eq!(db.estimated_length(&db.playlists[0]), 400.0);
        assert_eq!(db.estimated_length(&list(9, vec![song("a"), row(1)])), 500.0);
        let shown = [0.0, 20.0, 400.0, 3599.0, 5520.0, 90_000.0].map(about);
        assert_eq!(shown, ["durée inconnue", "≈ 1 min", "≈ 7 min", "≈ 1 h 00", "≈ 1 h 32", "≈ 25 h 00"]);
    }

    /// Les créneaux et les chansons fixes d'un modèle intégré comptent dans l'estimation des répétitions.
    #[test]
    fn repetition_avec_un_modele_integre() {
        let db = base();
        let songs = || db.songs.iter().map(|s| s.traits());
        // Le créneau réglé, un autre dans le modèle 2, et sa chanson fixe de 100 s : 40 chansons, 2 par tour de 300 s.
        let a = db.around(&list(9, vec![slot(), row(2)]), &[0]);
        assert_eq!((a.mine, a.air), (1, 100.0));
        let e = crate::random_rule::every(&Default::default(), &a, songs()).unwrap();
        assert_eq!((e.alone, e.here), (4000.0, Some(6000.0)));
    }

    /// « Élaborer » laisse le modèle tel quel ; le chargement à l'antenne le génère, à tous les niveaux.
    #[test]
    fn modele_genere_seulement_a_l_antenne() {
        let mut db = base();
        let mut e = Engine::new();
        let p = list(3, vec![slot(), row(1), song("fin")]);
        let made = engine::resolve_items(&db, &mut e.rng, p.items.clone(), 0, vec![], false);
        assert!(made[0].song_id.is_some());
        assert_eq!((made[1].kind, made[1].template_id), (ItemKind::Template, Some(1)));

        e.load_playlist(&mut db, &p, true);
        assert_eq!(db.queue.len(), 6);
        assert_eq!((db.queue[2].title.as_str(), db.queue[5].title.as_str()), ("fixe", "fin"));
        assert!([0, 1, 3, 4].iter().all(|i| db.queue[*i].song_id.is_some()));
        // Un seul tirage pour l'ensemble : pas de doublon entre la playlist et ses modèles.
        let ids: std::collections::HashSet<_> = db.queue.iter().filter_map(|i| i.song_id).collect();
        assert_eq!(ids.len(), 4);
        let uids: std::collections::HashSet<_> = db.queue.iter().map(|i| i.uid).collect();
        assert_eq!(uids.len(), 6);
        // Les modèles enregistrés n'ont pas bougé.
        assert!(db.playlists[0].items[0].song_id.is_none() && db.playlists[0].items[1].kind == ItemKind::Template);
    }

    /// En boucle, le modèle est tiré de nouveau à chaque tour.
    #[test]
    fn boucle_regenere_le_modele() {
        let mut db = base();
        let mut e = Engine::new();
        let p = SavedPlaylist { nonstop: true, ..list(3, vec![row(2)]) };
        e.load_playlist(&mut db, &p, true);
        e.append_nonstop_rotation(&mut db, &p);
        assert_eq!(db.queue.len(), 4);
        assert!(db.queue[1].song_id.is_some() && db.queue[3].song_id.is_some() && db.queue[1].song_id != db.queue[3].song_id);
        db.playlists.clear();
        e.append_nonstop_rotation(&mut db, &p);
        assert!(!e.has_nonstop() && db.queue.len() == 4);
    }

    #[test]
    fn modele_supprime_ou_en_rond() {
        let mut db = base();
        let mut e = Engine::new();
        db.playlists[1].items.push(row(1));
        e.load_playlist(&mut db, &list(3, vec![row(1), row(99), song("fin")]), true);
        assert_eq!(db.queue.len(), 5);
        assert_eq!(e.requests.len(), 2);
        assert!(db.reaches(1, 2, &mut vec![]) && db.reaches(2, 1, &mut vec![]) && !db.reaches(1, 3, &mut vec![]));
        // Plus rien à diffuser : la playlist à l'antenne reste en place.
        e.load_playlist(&mut db, &list(4, vec![row(99)]), true);
        assert_eq!(db.queue.len(), 5);
    }

    #[test]
    fn insertion_directe_a_l_antenne() {
        let mut db = base();
        let mut e = Engine::new();
        db.queue = vec![song("a"), song("b")];
        e.insert_template(&mut db, 1, &row(2));
        assert_eq!(titles(&db.queue)[..2], ["a", "fixe"]);
        assert!(db.queue[2].song_id.is_some() && db.queue[3].title == "b");
    }

    #[test]
    fn duree_nom_et_csv_suivent_le_modele() {
        let mut db = base();
        let mut items = vec![db.template_item(&db.playlists[0])];
        assert_eq!(items[0].length(), 400.0);
        db.playlists[1].items.push(song("de plus"));
        db.playlists[0].title = "Nouveau nom".into();
        db.refresh_templates(&mut items);
        assert_eq!((items[0].length(), items[0].title.as_str()), (500.0, "Nouveau nom"));
        let csv = crate::csv_io::export_playlist_csv(&items);
        let back = crate::csv_io::parse_playlist_csv(&mut db, csv.as_bytes()).unwrap().items;
        assert_eq!((back[0].kind, back[0].template_id), (ItemKind::Template, Some(1)));
        // Relue depuis le disque, la ligne vise toujours le même modèle.
        let same: PlaylistItem = serde_json::from_str(&serde_json::to_string(&items[0]).unwrap()).unwrap();
        assert_eq!(same.template_id, Some(1));
    }
}
