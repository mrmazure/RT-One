//! Vue « Stream externe » : la liste des flux à diffuser, présentée comme les Jingles / Habillage.

use crate::app::{App, View};
use crate::editors::{action, right};
use crate::live::{LiveStream, Status};
use crate::model::*;
use crate::send::{in_order, send_menu};
use crate::theme::*;
use crate::widgets::{self, col_widths, compact_menu, grid_row, header_row, menu_row, tinted, Cell, Icon};
use crate::windows::{combo_str, dedup_ci};
use egui::{vec2, Color32, Ui};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct ExtStream {
    pub id: u64,
    pub name: String,
    pub group: String,
    pub url: String,
    pub volume: u8,
    pub fade_out: f64,
    /// Durée maximale en minutes ; zéro : sans limite.
    pub max_min: u32,
    /// Un titre reçu qui contient l'un de ces textes met fin au flux.
    pub stop_on: Vec<String>,
    /// Séquence DTMF qui met fin au flux ; vide : aucune.
    pub dtmf_stop: String,
    /// Secondes sans son avant de passer à la suite.
    pub patience: u32,
    pub comment: String,
}

impl Default for ExtStream {
    fn default() -> Self {
        ExtStream {
            id: 0,
            name: String::new(),
            group: String::new(),
            url: String::new(),
            volume: 100,
            fade_out: 1.0,
            max_min: 0,
            stop_on: vec![],
            dtmf_stop: String::new(),
            patience: 10,
            comment: String::new(),
        }
    }
}

impl ExtStream {
    pub fn item(&self, uid: u64) -> PlaylistItem {
        PlaylistItem {
            uid,
            kind: ItemKind::Stream,
            title: if self.name.trim().is_empty() { self.url.clone() } else { self.name.clone() },
            path: self.url.trim().to_string(),
            marks: Marks { end: self.max_min as f64 * 60.0, ..Default::default() },
            fade_out: self.fade_out,
            volume: self.volume,
            stream_id: Some(self.id),
            ..Default::default()
        }
    }

    fn url_ok(&self) -> bool {
        let u = self.url.trim();
        ["http://", "https://"].iter().any(|p| u.len() > p.len() && u.starts_with(p))
    }
}

impl Database {
    /// Fiche du flux d'un objet de playlist, si elle existe encore.
    pub fn stream_of(&self, it: &PlaylistItem) -> Option<&ExtStream> {
        self.ext_streams.iter().find(|s| Some(s.id) == it.stream_id)
    }
}

/// Flux en pré-écoute.
pub struct Preview {
    id: u64,
    live: LiveStream,
    _sink: Option<rodio::Sink>,
}

/// Titre reçu ou état de la connexion, en une ligne.
pub fn live_line(live: Option<&(String, Status)>) -> (String, Color32) {
    match live {
        Some((_, Status::Lost(e))) => (tf!("Reconnexion : {e}"), BAD()),
        Some((_, Status::Connecting)) | None => (t!("Connexion au flux...").into(), CAUTION()),
        Some((t, _)) if t.is_empty() => (t!("En direct, sans titre reçu").into(), SOFT()),
        Some((t, _)) => (t.clone(), TEXT()),
    }
}

impl App {
    /// Ouvre la vue sur un flux, et le fait entendre si demandé.
    pub fn open_stream(&mut self, id: Option<u64>, play: bool) {
        self.show(View::Streams);
        self.w.stream.search.clear();
        self.w.stream.group_filter.clear();
        let Some(id) = id.filter(|id| self.db.ext_streams.iter().any(|s| s.id == *id)) else {
            self.status = t!("Ce flux n'est plus dans la liste").into();
            return;
        };
        self.w.stream.select_only(id);
        if play {
            self.listen_stream(id);
        }
    }

    fn listen_stream(&mut self, id: u64) {
        // Une seule écoute à la fois.
        self.w.stream_live = None;
        let Some(s) = self.db.ext_streams.iter().find(|s| s.id == id) else { return };
        if !self.monitor.available() {
            self.status = self.monitor.error.clone().unwrap_or_else(|| t!("Pré-écoute indisponible").into());
            return;
        }
        let live = LiveStream::open(&s.url, &self.db.webcast.ffmpeg);
        let sink = self.monitor.play_live(live.source());
        if let Some(k) = &sink {
            k.set_volume(s.volume as f32 / 100.0);
        }
        self.w.stream_live = Some(Preview { id, live, _sink: sink });
    }

    fn stream_items(&mut self, ids: &[u64]) -> Vec<PlaylistItem> {
        let mut out = vec![];
        for id in ids {
            let uid = self.db.new_id();
            out.extend(self.db.ext_streams.iter().find(|s| s.id == *id && s.url_ok()).map(|s| s.item(uid)));
        }
        if out.is_empty() {
            self.status = t!("Ce flux n'a pas d'adresse valable : elle doit commencer par http:// ou https://").into();
        }
        out
    }

    pub fn streams_view(&mut self, ui: &mut Ui) {
        let (mut add, mut delete, mut duplicate, mut listen, mut stop) = (false, false, false, None, false);
        let (mut send, mut double) = (None, None);
        let mut export = None;
        let groups = dedup_ci(self.db.ext_streams.iter().map(|s| s.group.clone()));

        ui.horizontal(|ui| {
            title(ui, t!("Stream externe"));
            small_label(ui, &tf!("{} flux", self.db.ext_streams.len()));
            right(ui, |ui| {
                if Self::close_controls(ui, &mut self.w.stream.close_after) {
                    self.close_view();
                }
            });
        });
        hint(ui, t!("Gérez vos flux audio distants (reprises direct, flux externes) et envoyez-les à l'antenne ou dans vos playlists."));
        ui.add_space(4.0);
        let nsel = self.w.stream.targets().len();
        let can = self.can_on_all(self.w.stream.targets(), |l| l.streams);
        let send_key = self.send_key();
        ui.horizontal(|ui| {
            add = action(ui, Look::Primary, G_PLUS, t!("Ajouter un flux"), can.add);
            send = self.send_buttons(ui, nsel);
            let dup_lbl = if nsel > 1 { tf!("Dupliquer ({nsel})") } else { t!("Dupliquer").into() };
            duplicate = action(ui, Look::Neutral, G_COPY, &dup_lbl, can.add.when(nsel > 0));
            let del_lbl = if nsel > 1 { tf!("Supprimer ({nsel})") } else { t!("Supprimer").into() };
            delete = action(ui, Look::Danger, G_TRASH, &del_lbl, can.delete.when(nsel > 0));
            if nsel > 0 {
                small_label(ui, &tf!("{nsel} sélectionné(s)"));
            }
            right(ui, |ui| {
                let opts: Vec<String> = std::iter::once(String::new()).chain(groups).collect();
                combo_str(ui, "st_grp", &mut self.w.stream.group_filter, &opts, 160.0);
                field(ui, &mut self.w.stream.search, 220.0, t!("Rechercher..."), false);
            });
        });
        ui.add_space(6.0);

        let area = ui.available_rect_before_wrap();
        let rw = if area.width() > 1200.0 { 340.0 } else { 290.0 };
        let list = area.with_max_x(area.right() - rw - 14.0);
        let insp = area.with_min_x(area.right() - rw);
        let q = crate::width::fold(&self.w.stream.search);
        let gf = self.w.stream.group_filter.to_lowercase();
        let rows: Vec<usize> = (0..self.db.ext_streams.len())
            .filter(|i| {
                let s = &self.db.ext_streams[*i];
                (gf.is_empty() || s.group.trim().to_lowercase() == gf) && (q.is_empty() || [&s.name, &s.group, &s.url].iter().any(|t| crate::width::fold(t).contains(&q)))
            })
            .collect();
        let row_ids: Vec<u64> = rows.iter().map(|i| self.db.ext_streams[*i].id).collect();
        let st = &mut self.w.stream;
        // Autre recherche : ce qu'elle cache n'est plus sélectionné.
        if (&st.seen.0, &st.seen.1) != (&q, &gf) {
            st.seen = (q.clone(), gf.clone());
            st.selected_ids.retain(|id| row_ids.contains(id));
            st.selected = st.selected.filter(|id| row_ids.contains(id)).or(st.selected_ids.first().copied());
        }

        ui.allocate_new_ui(egui::UiBuilder::new().id_salt("stream_list").max_rect(list), |ui| {
            let widths = col_widths(&[30.0, -1.0, 110.0, 70.0, -0.8, -1.2], list.width() - 14.0);
            header_row(ui, &["", t!("Nom"), t!("Groupe"), t!("^Durée"), t!("Arrêt sur le titre"), t!("Adresse")], &widths, None);
            let h = ui.available_height() - 12.0;
            egui::ScrollArea::vertical().id_salt("stream_grid").max_height(h).auto_shrink([false, false]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                if rows.is_empty() {
                    ui.add_space(12.0);
                    note(ui, t!("Aucun flux. Cliquez sur « Ajouter un flux » puis collez l'adresse de la webradio (http://... ou https://...)."));
                }
                for (k, i) in rows.iter().enumerate() {
                    let s = &self.db.ext_streams[*i];
                    let id = s.id;
                    let playing = self.w.stream_live.as_ref().is_some_and(|p| p.id == id);
                    let cells = [
                        Cell::icon((widgets::glyph(Icon::Stream), if playing { OK() } else { K_AUDIO() })),
                        Cell::new(if s.name.trim().is_empty() { t!("(sans nom)") } else { &s.name }).bold(),
                        Cell::new(s.group.clone()),
                        Cell::num(if s.max_min == 0 { t!("LIVE").into() } else { dur(s.max_min as f64 * 60.0) }).fg(TEXT()).center(),
                        Cell::new(s.stop_on.iter().filter(|t| !t.trim().is_empty()).cloned().collect::<Vec<_>>().join(", ")),
                        Cell::new(s.url.clone()).fg(if s.url_ok() { MUTED() } else { BAD() }),
                    ];
                    let st = &mut self.w.stream;
                    let sel = st.selected_ids.contains(&id) || st.selected == Some(id);
                    let resp = grid_row(ui, &cells, &widths, sel, ui.id().with(("stream", id)));
                    if resp.clicked() {
                        let (ctrl, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
                        let last = st.last_clicked.and_then(|l| row_ids.iter().position(|x| *x == l));
                        if let (true, Some(l)) = (shift, last) {
                            st.selected_ids.extend(&row_ids[l.min(k)..=l.max(k)]);
                            st.selected = Some(id);
                        } else if ctrl {
                            if !st.selected_ids.remove(&id) {
                                st.selected_ids.insert(id);
                            }
                            st.selected = if st.selected_ids.contains(&id) { Some(id) } else { st.selected_ids.first().copied() };
                            st.last_clicked = Some(id);
                        } else {
                            st.select_only(id);
                        }
                    }
                    if widgets::double_click(ui, &resp) {
                        double = Some(id);
                    }
                    resp.context_menu(|ui| {
                        compact_menu(ui, 230.0);
                        if !st.targets().contains(&id) {
                            st.select_only(id);
                        }
                        if let Some(how) = send_menu(ui, st.targets().len(), send_key) {
                            send = Some(how);
                        }
                        ui.separator();
                        if menu_row(ui, tinted(Icon::Headphones), if playing { t!("Arrêter la pré-écoute") } else { t!("Pré-écouter") }, true) {
                            if playing {
                                stop = true;
                            } else {
                                listen = Some(id);
                            }
                            ui.close_menu();
                        }
                        ui.separator();
                        if menu_row(ui, (G_COPY, SOFT()), t!("Dupliquer"), can.add) {
                            duplicate = true;
                            ui.close_menu();
                        }
                        if menu_row(ui, (G_TRASH, BAD()), t!("Supprimer"), can.delete) {
                            delete = true;
                            ui.close_menu();
                        }
                    });
                }
            });
        });

        ui.painter().rect_filled(insp, 10.0, PANEL());
        ui.allocate_new_ui(egui::UiBuilder::new().id_salt("stream_insp").max_rect(insp.shrink(14.0)), |ui| {
            let sel = self.w.stream.selected;
            let Some(s) = self.db.ext_streams.iter_mut().find(|s| Some(s.id) == sel) else {
                note(ui, t!("Sélectionnez un flux à gauche, ou ajoutez-en un."));
                return;
            };
            egui::ScrollArea::vertical().id_salt("stream_insp_scroll").auto_shrink([false, false]).show(ui, |ui| {
                let iw = ui.available_width() - 10.0;
                ui.set_width(iw);
                heading(ui, t!("Propriétés"));
                crate::lock::sheet(ui, can.edit, |ui| {
                form(ui, t!("Nom"), |ui| field(ui, &mut s.name, iw, t!("Ex : Studio extérieur"), false));
                form(ui, t!("Adresse du flux"), |ui| field(ui, &mut s.url, iw, "https://serveur:8000/flux.mp3", false));
                if !s.url.trim().is_empty() && !s.url_ok() {
                    ui.label(egui::RichText::new(t!("L'adresse doit commencer par http:// ou https://")).font(reg(11.5)).color(WARN()));
                }
                form(ui, t!("Groupe"), |ui| field(ui, &mut s.group, iw, t!("Ex : Directs, Partenaires..."), false));
                });

                // Écoute, avec les titres que le serveur envoie.
                let pre = self.w.stream_live.as_ref().filter(|p| p.id == s.id);
                let (look, label) = if pre.is_some() { (Look::Danger, t!("Arrêter")) } else { (Look::Primary, t!("Écouter")) };
                ui.add_space(4.0);
                if btn(ui, look, label, vec2(100.0, 32.0), pre.is_some() || s.url_ok()).clicked() {
                    if pre.is_some() {
                        stop = true;
                    } else {
                        listen = Some(s.id);
                    }
                }
                if let Some(p) = pre {
                    let (t, c) = live_line(Some(&(p.live.title(), p.live.status())));
                    ui.add(egui::Label::new(egui::RichText::new(t).font(bold(12.5)).color(c)).wrap());
                }

                ui.add_space(6.0);
                heading(ui, t!("Fin automatique"));
                crate::lock::gate(ui, can.edit, |ui| {
                note(ui, t!("Le flux s'arrête et la playlist continue quand un nouveau titre reçu contient l'un de ces textes (majuscules ou minuscules) :"));
                let mut remove = None;
                for (i, t) in s.stop_on.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        field(ui, t, iw - 34.0, t!("Ex : FIN DU DIRECT"), false);
                        if mini(ui, G_X, t!("Retirer")) {
                            remove = Some(i);
                        }
                    });
                }
                if let Some(i) = remove {
                    s.stop_on.remove(i);
                }
                if push(ui, &tf!("{G_PLUS}  Ajouter un texte")) {
                    s.stop_on.push(String::new());
                }
                let heard = pre.map(|p| p.live.recent()).unwrap_or_default();
                if !heard.is_empty() {
                    small_label(ui, t!("Titres reçus, cliquer pour en faire un titre d'arrêt :"));
                    for t in heard.iter().rev().take(8) {
                        if ui.add(egui::Label::new(egui::RichText::new(t).font(reg(12.0)).color(ACCENT_TEXT())).truncate().sense(egui::Sense::click())).on_hover_text(t).clicked() && !s.stop_on.contains(t) {
                            s.stop_on.retain(|x| !x.trim().is_empty());
                            s.stop_on.push(t.clone());
                        }
                    }
                }
                ui.add_space(6.0);
                small_label(ui, t!("Séquence DTMF de coupure"));
                ui.horizontal(|ui| {
                    let empty = s.dtmf_stop.is_empty();
                    let w = if empty { iw - 74.0 } else { iw };
                    if field(ui, &mut s.dtmf_stop, w, t!("Ex. A9# — vide = désactivé"), false).changed() {
                        s.dtmf_stop = crate::dtmf::clean(&s.dtmf_stop);
                    }
                    if empty && push(ui, crate::dtmf::ADVISED) {
                        s.dtmf_stop = crate::dtmf::ADVISED.into();
                    }
                });
                });
                let usable = crate::dtmf::usable(&s.dtmf_stop);
                if !s.dtmf_stop.is_empty() && !usable {
                    ui.label(egui::RichText::new(t!("Il faut au moins 2 touches : la coupure est désactivée.")).font(reg(11.5)).color(WARN()));
                }
                if btn(ui, Look::Neutral, t!("Exporter le fichier WAV..."), vec2(0.0, 30.0), usable).clicked() {
                    export = Some(s.dtmf_stop.clone());
                }
                hint(ui, t!("Le studio distant joue ce fichier WAV à la fin de son direct : le flux s'arrête juste avant, les bips ne passent jamais à l'antenne. Conseillé : 3 touches dont une lettre (A à D), absente des téléphones."));
                ui.add_space(4.0);
                crate::lock::gate(ui, can.edit, |ui| {
                ui.vertical(|ui| {
                    form(ui, t!("Durée maximale (0 = sans limite)"), |ui| ui.add(egui::DragValue::new(&mut s.max_min).range(0..=1440).suffix(t!(" min"))));
                    form(ui, t!("Sans son, passer à la suite après"), |ui| ui.add(egui::DragValue::new(&mut s.patience).range(2..=300).suffix(" s")));
                });

                ui.add_space(6.0);
                heading(ui, t!("Diffusion"));
                form(ui, t!("Fade out"), |ui| ui.add(egui::Slider::new(&mut s.fade_out, 0.0..=10.0).step_by(0.1).suffix(" s")));
                form(ui, t!("Volume"), |ui| ui.add(egui::Slider::new(&mut s.volume, 0..=100).suffix(" %")));
                form(ui, t!("Commentaire"), |ui| field(ui, &mut s.comment, iw, "", false));
                });
                ui.add_space(4.0);
                hint(ui, t!("L'adresse, les titres d'arrêt, la séquence DTMF et le délai sans son valent aussi pour les objets déjà placés dans une playlist. La durée, le fondu et le volume valent pour les prochains."));
            });
        });

        if stop {
            self.w.stream_live = None;
        }
        if let Some(seq) = export {
            crate::pick::new("dtmf").add_filter("WAV", &["wav"]).set_file_name(crate::dtmf::file_name(&seq)).write(move |p| match crate::dtmf::write_wav(p, &seq) {
                Ok(()) => tf!("Fichier de coupure exporté : {}", p.display()),
                Err(e) => tf!("Fichier de coupure non exporté : {e}"),
            });
        }
        if let Some(id) = listen {
            self.listen_stream(id);
        }
        if add {
            let s = ExtStream { id: self.db.new_id(), name: t!("Nouveau flux").into(), group: self.w.stream.group_filter.clone(), ..Default::default() };
            self.w.stream.search.clear();
            self.w.stream.select_only(s.id);
            self.note_made(s.id);
            self.db.ext_streams.push(s);
        }
        if duplicate {
            let ids: Vec<u64> = self.w.stream.targets().into_iter().collect();
            let mut new_ids = Vec::new();
            for id in ids {
                if let Some(orig) = self.db.ext_streams.iter().find(|s| s.id == id).cloned() {
                    let mut copy = orig;
                    copy.id = self.db.new_id();
                    copy.name = if copy.name.trim().is_empty() {
                        t!("(copie)").into()
                    } else {
                        tf!("{} (copie)", copy.name)
                    };
                    new_ids.push(copy.id);
                    self.note_made(copy.id);
                    self.db.ext_streams.push(copy);
                }
            }
            if !new_ids.is_empty() {
                self.w.stream.selected_ids = new_ids.iter().copied().collect();
                self.w.stream.selected = new_ids.first().copied();
                self.w.stream.last_clicked = new_ids.first().copied();
                self.save();
            }
        }
        if delete {
            let ids: Vec<u64> = self.w.stream.targets().into_iter().collect();
            if !ids.is_empty() {
                let n = ids.len();
                let msg = if n == 1 {
                    let name = self.db.ext_streams.iter().find(|s| s.id == ids[0]).map(|s| s.name.clone()).unwrap_or_default();
                    tf!("Voulez-vous vraiment supprimer le stream externe « {name} » ?")
                } else {
                    tf!("Voulez-vous vraiment supprimer {n} streams externes ?")
                };
                self.ask_delete(crate::windows::DeleteTarget::Streams(ids), t!("Supprimer le stream externe"), msg);
            }
        }
        let close_after = self.w.stream.close_after;
        if let Some(how) = send {
            let sel = self.w.stream.targets();
            let ids = in_order(&row_ids, self.db.ext_streams.iter().map(|s| s.id), |id| sel.contains(&id));
            let items = self.stream_items(&ids);
            self.send_items(items, how, close_after);
        } else if let Some(id) = double {
            let items = self.stream_items(&[id]);
            self.send_items(items, self.double_click_send(), close_after);
        }
    }

    /// Flux d'exemple pour les captures d'écran.
    pub fn sample_streams(&mut self) {
        let s = |id, name: &str, group: &str, url: &str, max_min, stop: &[&str]| ExtStream {
            id,
            name: name.into(),
            group: group.into(),
            url: url.into(),
            max_min,
            stop_on: stop.iter().map(|x| x.to_string()).collect(),
            ..Default::default()
        };
        self.db.ext_streams = vec![
            s(1, "Studio extérieur", "Directs", "https://exemple.fr:8000/studio.mp3", 0, &["FIN DU DIRECT"]),
            s(2, "Journal partenaire", "Partenaires", "http://exemple.fr/journal", 10, &[]),
        ];
        let items = self.stream_items(&[1, 2]);
        for (k, it) in items.into_iter().enumerate() {
            self.db.queue.insert(1 + k, it);
        }
        self.db.ext_streams[0].dtmf_stop = crate::dtmf::ADVISED.into();
        self.show(View::Streams);
        self.w.stream.select_only(1);
    }
}
