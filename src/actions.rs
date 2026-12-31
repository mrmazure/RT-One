//! Fenêtre « Action » : ce qu'un objet commande à son démarrage et à sa fin, et quand l'éliminer.
//! Sert aussi à insérer une action autonome, qui s'exécute sans rien diffuser.

use crate::app::App;
use crate::dialog::dialog;
use crate::action_list::*;
use crate::command::auto_title;
use crate::ffmpeg::Codecs;
use crate::model::*;
use crate::theme::*;
use egui::{vec2, Ui};

/// Il manque un réglage à l'une de ces actions.
pub(crate) fn lacks(list: &[Command]) -> bool {
    list.iter().any(|c| c.lack().is_some())
}

pub struct ActState {
    at: usize,
    to_editor: bool,
    /// Objet modifié ; `None` : nouvelle action à insérer.
    uid: Option<u64>,
    /// L'action est remplacée : son ancien titre ne vaut plus.
    anew: bool,
    /// Action autonome : un seul moment, pas de condition.
    alone: bool,
    title: String,
    start: Vec<Command>,
    end: Vec<Command>,
    ls: ListState,
    le: ListState,
    skip: SkipIf,
    at_end: bool,
    /// Ce qui s'exécute avant cet objet : dit quel enregistreur tournera encore à ce moment.
    before: Vec<Command>,
    /// Enregistreurs démarrés sous un simple nom par une action, où qu'elle soit.
    named: Vec<String>,
}

impl ActState {
    /// Place dans la playlist, et vrai pour celle de l'éditeur.
    pub(crate) fn spot(&mut self) -> (&mut usize, bool) {
        (&mut self.at, self.to_editor)
    }
}

fn all_commands(it: &PlaylistItem) -> impl Iterator<Item = &Command> {
    it.command.iter().chain(&it.on_start).chain(&it.on_end)
}

fn skip_edit(ui: &mut Ui, s: &mut SkipIf, w: f32) {
    heading(ui, t!("Éliminer cet objet s'il est…"));
    ui.horizontal_top(|ui| {
        for (label, n) in [(t!("Précédé par"), &mut s.after), (t!("Suivi par"), &mut s.before)] {
            ui.allocate_ui(vec2((w - 10.0) / 2.0, 100.0), |ui| {
                ui.vertical(|ui| {
                    ui.set_width((w - 10.0) / 2.0);
                    small_label(ui, label);
                    check(ui, &mut n.ad, t!("une séquence publicitaire"));
                    check(ui, &mut n.event, t!("un événement"));
                    check(ui, &mut n.random, t!("un fichier aléatoire"));
                });
            });
        }
    });
    if *s != SkipIf::default() {
        hint(ui, t!("Un objet éliminé n'est pas diffusé et ses actions ne sont pas exécutées."));
    }
}

impl App {
    /// Ouvre les actions d'un objet de la playlist à l'antenne ou de l'éditeur.
    pub fn open_actions(&mut self, at: usize, to_editor: bool) {
        let list = if to_editor { &self.w.ple.edit.items } else { &self.db.queue };
        let Some(it) = list.get(at) else { return };
        let alone = it.kind == ItemKind::Command;
        let (artist, title) = names(&it.title);
        let (before, named) = self.rec_context(at, to_editor);
        self.w.actions = Some(ActState {
            at,
            to_editor,
            uid: Some(it.uid),
            anew: false,
            alone,
            title: if artist.is_empty() { title } else { format!("{artist} - {title}") },
            start: if alone { it.commands() } else { it.on_start.clone() },
            end: it.on_end.clone(),
            ls: ListState::default(),
            le: ListState::default(),
            skip: it.skip_if,
            at_end: it.on_start.is_empty() && !it.on_end.is_empty(),
            before,
            named,
        });
    }

    /// Repart d'une liste vide, pour remplacer l'action ouverte.
    pub(crate) fn actions_anew(&mut self) {
        if let Some(st) = &mut self.w.actions {
            st.start.clear();
            st.anew = true;
        }
    }

    /// Ouvre la fenêtre pour insérer une action autonome.
    pub fn new_action(&mut self, at: usize, to_editor: bool) {
        let (before, named) = self.rec_context(at, to_editor);
        self.w.actions = Some(ActState {
            at,
            to_editor,
            uid: None,
            anew: false,
            alone: true,
            title: String::new(),
            start: vec![],
            end: vec![],
            ls: ListState::default(),
            le: ListState::default(),
            skip: SkipIf::default(),
            at_end: false,
            before,
            named,
        });
    }

    /// Pour les captures d'écran : « À la fin » avec « Stopper un enregistreur » coché.
    pub fn tick_stop_rec(&mut self) {
        if let Some(st) = &mut self.w.actions {
            st.at_end = true;
            let r = still_running(st.before.iter().chain(&st.start)).unwrap_or_default();
            st.end.push(Command::StopRec(r));
            st.le.open = Some(st.end.len() - 1);
        }
    }

    /// Pour les captures d'écran : une action qui démarre un enregistreur réglé ici.
    pub fn sample_rec_action(&mut self) {
        self.new_action(1, false);
        if let Some(st) = &mut self.w.actions {
            st.start.push(Command::StartRec(RecRef { name: t!("Matinale").into(), format: Some(RecQuality::default()), folder: r"D:\Émissions".into(), ..Default::default() }));
            st.ls.open = Some(0);
        }
    }

    /// Pour les captures d'écran : une action déjà remplie, dont une sous condition.
    pub fn sample_actions(&mut self) {
        self.new_action(1, false);
        let Some(st) = &mut self.w.actions else { return };
        let soir = crate::command::When { days: vec![true, true, true, true, true, false, false], from: 18 * 3600, to: 22 * 3600, auto: None };
        st.start = vec![
            Command::StopAutomation,
            Command::Wait { hourly: false, at: 8 * 3600, max_min: 30, bed: String::new() },
            Command::If { when: soir, run: Box::new(Command::Message { text: "Reprise de l'antenne dans".into(), secs: 90 }) },
            Command::Load { id: 0, name: String::new(), at: crate::command::Place::Here },
        ];
        st.ls.open = Some(2);
    }

    /// Pour les captures d'écran : les actions qui choisissent un fichier, dans leur fenêtre (`open`) et à l'antenne.
    pub fn sample_files(&mut self, open: usize) {
        let dir = std::env::var("RTONE_SONS").unwrap_or_default();
        let sep = std::path::MAIN_SEPARATOR;
        let what = crate::tags::Dated { path: format!("{dir}{sep}tophoraire_{{HH}}h.wav"), days: if open == 1 { -1 } else { 0 }, ..Default::default() };
        let list = vec![Command::RandomFile { folder: dir, sub: true, file: String::new(), secs: 0, by: 0 }, Command::DatedFile { what, file: String::new(), want: String::new(), secs: 0, by: 0 }];
        for (k, c) in list.iter().enumerate() {
            let uid = self.db.new_id();
            self.db.queue.insert(1 + k, PlaylistItem { uid, kind: ItemKind::Command, title: auto_title(&[c.clone()]), command: Some(c.clone()), marks: Marks { end: 0.0, ..Default::default() }, ..Default::default() });
        }
        if open < 2 {
            self.new_action(1, false);
            if let Some(st) = &mut self.w.actions {
                (st.start, st.ls.open) = (list, Some(open));
            }
        }
    }

    /// Commandes exécutées avant la ligne `at`, et noms des enregistreurs démarrés par une action.
    pub(crate) fn rec_context(&self, at: usize, to_editor: bool) -> (Vec<Command>, Vec<String>) {
        let mut before = vec![];
        if !to_editor {
            // À l'antenne : ce qui tourne déjà, puis la fin des objets en cours de diffusion.
            for x in self.sched_recs.iter().filter(|x| self.sched_rec_manual.contains(&x.id)) {
                if let Some(r) = self.rec_sheet(x.id) {
                    let id = self.db.scheduled_recordings.iter().any(|s| s.id == x.id).then_some(x.id);
                    before.push(Command::StartRec(RecRef { id, name: r.name.clone(), ..Default::default() }));
                }
            }
            before.extend(self.engine.decks.iter().filter(|d| !d.ended()).flat_map(|d| d.item.on_end.iter().cloned()));
        }
        let list = if to_editor { &self.w.ple.edit.items } else { &self.db.queue };
        before.extend(list.iter().take(at).flat_map(all_commands).cloned());

        let mut named: Vec<String> = self.named_recs.iter().map(|r| r.name.clone()).collect();
        add_names(&mut named, &before);
        add_names(&mut named, self.db.settings.action_sets.iter().flat_map(|s| &s.list));
        let saved = self.db.playlists.iter().flat_map(|p| p.items.iter().chain(&p.template_items));
        add_names(&mut named, self.w.ple.edit.items.iter().chain(&self.db.queue).chain(saved).flat_map(all_commands));
        named.sort_by_key(|n| n.to_lowercase());
        (before, named)
    }

    pub fn actions_window(&mut self, ctx: &egui::Context) {
        let Some(mut st) = self.w.actions.take() else { return };
        let recs: Vec<(u64, String)> = self.db.scheduled_recordings.iter().map(|r| (r.id, r.name.clone())).collect();
        let place = self.rec_place();
        let (playlists, sheets) = self.playlist_choices();
        let lists = self.command_lists();
        let (mut open, mut ok, mut cancel) = (true, false, false);
        let key = self.target_key(st.to_editor);
        let title = if st.anew { t!("Remplacer") } else if st.uid.is_none() { t!("Insérer une action") } else { t!("Action") };
        // Les noms saisis dans cette fenêtre sont proposés aussi.
        let mut named = st.named.clone();
        add_names(&mut named, st.start.iter().chain(&st.end));
        let old = (st.start.clone(), st.end.clone());
        dialog(title, vec2(600.0, 640.0)).id(egui::Id::new("actions_dlg")).resizable(vec2(560.0, 420.0)).open(&mut open).show(ctx, |ui| {
            let foot = 62.0;
            let w = ui.available_width();
            if st.alone {
                hint(ui, t!("S'exécute dès que la playlist arrive dessus, sans rien diffuser."));
            } else {
                ui.add(egui::Label::new(egui::RichText::new(&st.title).font(bold(13.0)).color(ACCENT_TEXT())).truncate());
                let count = |l: &[Command]| if l.is_empty() { String::new() } else { format!(" ({})", l.len()) };
                let (a, b) = (tf!("Au démarrage{}", count(&st.start)), tf!("À la fin{}", count(&st.end)));
                segmented(ui, &[(false, a.as_str()), (true, b.as_str())], &mut st.at_end, w, 2);
            }
            ui.add_space(4.0);
            let room = (ui.available_height() - foot).max(120.0);
            egui::ScrollArea::vertical().id_salt(("actions_scroll", st.at_end)).auto_shrink([false, false]).max_height(room).show(ui, |ui| {
                // La barre de défilement ne passe pas sur les boutons.
                let w = w - 14.0;
                ui.set_width(w);
                let at_end = st.at_end && !st.alone;
                let before: Vec<Command> = st.before.iter().chain(st.start.iter().filter(|_| at_end)).cloned().collect();
                let cx = Around { recs: &recs, named: &named, before: &before, place: &place, playlists: &playlists, sheets: &sheets, lists: &lists };
                if at_end {
                    list_edit(ui, "e", &mut st.end, &mut st.le, &cx, w);
                } else {
                    list_edit(ui, "s", &mut st.start, &mut st.ls, &cx, w);
                }
                if !st.alone {
                    ui.add_space(6.0);
                    ui.separator();
                    skip_edit(ui, &mut st.skip, w);
                }
            });
            ui.add_space(6.0);
            let lack = lacks(&st.start) || lacks(&st.end);
            let ready = !lack && (!st.alone || !st.start.is_empty());
            ui.allocate_ui_with_layout(vec2(w, 34.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = if st.anew { t!("Remplacer") } else if st.uid.is_none() { t!("Insérer") } else { t!("Enregistrer") };
                ok |= btn(ui, Look::Primary, label, vec2(120.0, 32.0), key.when(ready)).clicked();
                cancel |= btn(ui, Look::Neutral, t!("Annuler"), vec2(100.0, 32.0), true).clicked();
                if lack {
                    ui.label(egui::RichText::new(t!("Une action est à compléter.")).font(reg(11.5)).color(WARN()));
                }
            });
        });
        // Un arrêt suit l'enregistreur du démarrage si on change son nom.
        let started = st.start.clone();
        follow_names(&old.0, &started, &mut st.start);
        follow_names(&old.0, &started, &mut st.end);
        let ended = st.end.clone();
        follow_names(&old.1, &ended, &mut st.end);
        if ok {
            self.save_actions(st);
        } else if open && !cancel {
            self.w.actions = Some(st);
        }
    }

    pub(crate) fn rec_place(&self) -> RecPlace {
        let lg = &self.db.webcast.logger;
        RecPlace {
            like: tf!("Comme la Pige ({})", lg.quality().label()),
            codecs: Codecs::of(&self.db.webcast.ffmpeg),
            hint: if lg.folder.trim().is_empty() { t!("Défaut : dossier Enregistrements") } else { t!("Défaut : dossier de la Pige") },
            local: true,
        }
    }

    /// Playlists et modèles qu'une action peut charger, puis les seules playlists programmées.
    pub(crate) fn playlist_choices(&self) -> (Vec<(u64, String)>, Vec<(u64, String)>) {
        let all = |f: &dyn Fn(&SavedPlaylist) -> bool| {
            let mut l: Vec<_> = self.db.playlists.iter().filter(|p| f(p)).map(|p| (p.id, p.title.clone())).collect();
            l.sort_by_key(|x| x.1.to_lowercase());
            l
        };
        (all(&|p| p.kind != PlaylistKind::Trashed), all(&|p| p.kind == PlaylistKind::Scheduled))
    }

    /// Pour les captures d'écran.
    pub fn sample_sets(&mut self) {
        let jingle = crate::command::When { from: 6 * 3600, to: 9 * 3600, ..Default::default() };
        self.db.settings.action_sets = vec![
            ActionSet {
                id: 9_100_001,
                name: "Début de l'émission".into(),
                list: vec![
                    Command::StartRec(RecRef { name: "Matinale".into(), ..Default::default() }),
                    Command::WebTitle("La Matinale, en direct".into()),
                    Command::If { when: jingle, run: Box::new(Command::Events(false)) },
                    Command::StopAutomation,
                ],
            },
            ActionSet { id: 9_100_002, name: "Lampe ON AIR".into(), list: vec![Command::Http { post: false, url: "http://192.168.1.40/on".into(), body: String::new() }] },
        ];
        self.w.set_sel = Some(9_100_001);
    }

    /// Configuration > Actions : listes d'actions prêtes à servir.
    pub(crate) fn actions_page(&mut self, ui: &mut Ui, w: f32) {
        use crate::controls::Control;
        heading(ui, t!("Actions enregistrées"));
        hint(ui, t!("Préparez ici des suites d'actions sous un nom. Elles se lancent par une touche, un bouton MIDI, le menu « Actions » de RT One ou de RT Link, ou depuis une action de la playlist."));
        let mut sets = std::mem::take(&mut self.db.settings.action_sets);
        let (mut run, mut copy, mut gone) = (None, None, None);
        let all: Vec<Command> = sets.iter().flat_map(|s| s.list.clone()).collect();
        for s in sets.iter_mut() {
            let open = self.w.set_sel == Some(s.id);
            let sub = match s.list.len() {
                0 => t!("Vide").to_string(),
                _ => auto_title(&s.list),
            };
            let name = if s.name.trim().is_empty() { t!("Sans nom") } else { s.name.as_str() }.to_string();
            let key = self.db.settings.controls.iter().find(|c| c.what == Control::Set(s.id)).map_or(String::new(), |c| crate::controls::key_label(&c.key));
            if crate::widgets::list_row(ui, ui.id().with(("set", s.id)), open, Some(crate::widgets::tinted(crate::widgets::Icon::Command)), ("", &name), &sub, &key).clicked() {
                self.w.set_sel = (!open).then_some(s.id);
                self.w.set_list = ListState::default();
            }
            if !open {
                continue;
            }
            ui.push_id(s.id, |ui| {
                form(ui, t!("Nom"), |ui| field(ui, &mut s.name, w, t!("Ex : Début de l'émission"), false));
                let recs: Vec<(u64, String)> = self.db.scheduled_recordings.iter().map(|r| (r.id, r.name.clone())).collect();
                let place = self.rec_place();
                let (playlists, sheets) = self.playlist_choices();
                let mut lists = self.command_lists();
                // Elle ne se lance pas elle-même. Les autres ont été mises de côté le temps de la page.
                lists.sets = self.w.set_names.iter().filter(|x| x.0 != s.id).cloned().collect();
                let mut named = self.rec_context(0, false).1;
                add_names(&mut named, &all);
                let cx = Around { recs: &recs, named: &named, before: &[], place: &place, playlists: &playlists, sheets: &sheets, lists: &lists };
                let old = s.list.clone();
                list_edit(ui, "set", &mut s.list, &mut self.w.set_list, &cx, w);
                let new = s.list.clone();
                follow_names(&old, &new, &mut s.list);
                ui.add_space(4.0);
                self.shortcut_row(ui, Control::Set(s.id), crate::widgets::Icon::Command, t!("Touche ou bouton MIDI"), "", w);
                ui.horizontal(|ui| {
                    let ready = !s.list.is_empty() && !lacks(&s.list);
                    if btn(ui, Look::Primary, &tf!("{G_PLAY}  Exécuter maintenant"), vec2(0.0, 32.0), ready).clicked() {
                        run = Some(s.id);
                    }
                    if btn(ui, Look::Neutral, &tf!("{G_COPY}  Dupliquer"), vec2(0.0, 32.0), true).clicked() {
                        copy = Some(s.id);
                    }
                    if btn(ui, Look::Danger, &tf!("{G_TRASH}  Supprimer"), vec2(0.0, 32.0), true).clicked() {
                        gone = Some(s.id);
                    }
                });
                ui.separator();
            });
        }
        if let Some(mut c) = copy.and_then(|id| sets.iter().find(|s| s.id == id)).cloned() {
            c.id = self.db.new_id();
            c.name = tf!("{} (copie)", c.name);
            self.w.set_sel = Some(c.id);
            sets.push(c);
        }
        if let Some(id) = gone {
            sets.retain(|s| s.id != id);
            self.db.settings.controls.retain(|c| c.what != Control::Set(id));
        }
        if btn(ui, Look::Neutral, &format!("+  {}", t!("Nouvelle action enregistrée")), vec2(w, 34.0), true).clicked() {
            let id = self.db.new_id();
            sets.push(ActionSet { id, name: tf!("Action {}", sets.len() + 1), list: vec![] });
            (self.w.set_sel, self.w.set_list) = (Some(id), ListState::default());
        }
        self.w.set_names = sets.iter().map(|s| (s.id, s.name.clone())).collect();
        self.db.settings.action_sets = sets;
        if let Some(id) = run {
            self.run_set(id);
        }
    }

    fn save_actions(&mut self, st: ActState) {
        if !self.lock_says(self.target_key(st.to_editor)) {
            return;
        }
        let id = self.db.new_id();
        let list = if st.to_editor { &mut self.w.ple.edit.items } else { &mut self.db.queue };
        // La playlist a pu avancer pendant que la fenêtre était ouverte.
        let at = match st.uid {
            None => {
                let at = st.at.min(list.len());
                let marks = Marks { end: 0.0, ..Default::default() };
                list.insert(at, PlaylistItem { uid: id, kind: ItemKind::Command, title: t!("Action").into(), marks, ..Default::default() });
                *(if st.to_editor { &mut self.w.ple.sel } else { &mut self.sel }) = Some(at);
                if st.to_editor {
                    self.w.ple.sel_set = [at].into_iter().collect();
                }
                Some(at)
            }
            Some(uid) if list.get(st.at).is_some_and(|i| i.uid == uid) => Some(st.at),
            Some(uid) => list.iter().position(|i| i.uid == uid),
        };
        let Some(it) = at.and_then(|at| list.get_mut(at)) else {
            self.status = t!("Action non enregistrée : l'objet n'est plus dans la playlist").into();
            return;
        };
        if st.alone {
            let named = !st.anew && it.title != "Action" && it.title != t!("Action") && it.title != "DELAY" && it.title != auto_title(&it.commands());
            let mut cmds = st.start;
            if !named {
                it.title = auto_title(&cmds);
            }
            // La première reste dans `command`, où l'éditeur de mix cherche l'arrêt du fond sonore.
            it.command = (!cmds.is_empty()).then(|| cmds.remove(0));
            it.on_start = cmds;
        } else {
            it.on_start = st.start;
            it.on_end = st.end;
            it.skip_if = st.skip;
        }
        self.status = if st.uid.is_none() { t!("Action insérée").into() } else { t!("Action enregistrée").into() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn la_fenetre_garde_toutes_les_actions() {
        let nom = RecRef { name: "Matinale".into(), ..Default::default() };
        let list = vec![
            Command::StopBed,
            Command::Playlists(false),
            Command::StopRec(nom),
            Command::StartRec(RecRef { id: Some(4), name: "Débat".into(), ..Default::default() }),
        ];
        assert!(!lacks(&list));
        assert!(lacks(&[Command::StartRec(RecRef::default())]));
        assert_eq!(auto_title(&list[1..2]), "Désactiver les playlists");
        assert_eq!(auto_title(&list[1..3]), "Désactiver les playlists (+1)");
        // Enregistrées dans la playlist, puis relues.
        let it = PlaylistItem { on_start: list.clone(), on_end: vec![Command::Refrain(false)], ..Default::default() };
        let lu: PlaylistItem = serde_json::from_str(&serde_json::to_string(&it).unwrap()).unwrap();
        assert_eq!((lu.on_start, lu.on_end), (it.on_start, it.on_end));
    }
}
