//! Liste d'actions : ajout, ordre, réglages et condition de chacune, et messages à l'animateur.
//! Fichier identique dans RT One et dans RT Link (`one/src`).

use crate::command::*;
use crate::ffmpeg::Codecs;
use crate::i18n::tr;
use crate::model::{RecQuality, RecRef};
use crate::streaming::Codec;
use crate::tags::{Among, Dated, DATE_TAGS, TIME_TAGS};
use crate::theme::*;
use crate::windows::{date_edit, days_edit, time_edit};
use egui::{pos2, vec2, Rect, Sense, Ui};

/// Ce que la fenêtre dit des réglages d'un enregistreur lancé sous un simple nom.
pub struct RecPlace {
    /// Première ligne de la liste des codecs : la qualité de la pige.
    pub like: String,
    pub codecs: Codecs,
    pub hint: &'static str,
    /// On règle le PC de RT One depuis lui-même : on peut y choisir un fichier.
    pub local: bool,
}

/// Ce que les actions peuvent viser.
pub struct Around<'a> {
    /// Enregistreurs programmés, puis noms de ceux qu'une action démarre.
    pub recs: &'a [(u64, String)],
    pub named: &'a [String],
    /// Commandes exécutées avant cette liste.
    pub before: &'a [Command],
    pub place: &'a RecPlace,
    /// Playlists et modèles, puis les seules playlists.
    pub playlists: &'a [(u64, String)],
    pub sheets: &'a [(u64, String)],
    pub lists: &'a Lists,
}

#[derive(Default, Clone, PartialEq)]
pub struct ListState {
    pub open: Option<usize>,
    pub adding: bool,
}

/// Deux actions visent le même enregistreur.
pub fn same_rec(a: &RecRef, b: &RecRef) -> bool {
    match (a.id, b.id) {
        (None, None) => a.name.trim().to_lowercase() == b.name.trim().to_lowercase(),
        (a, b) => a == b,
    }
}

/// Dernier enregistreur démarré par ces commandes et pas encore stoppé.
pub fn still_running<'a>(cmds: impl IntoIterator<Item = &'a Command>) -> Option<RecRef> {
    let mut on: Vec<&RecRef> = vec![];
    for c in cmds {
        if let Command::StartRec(r) | Command::StopRec(r) = c.inner() {
            on.retain(|x| !same_rec(x, r));
            if matches!(c.inner(), Command::StartRec(_)) {
                on.push(r);
            }
        }
    }
    on.last().map(|r| r.bare())
}

/// Ajoute à la liste les noms donnés aux enregistreurs démarrés par ces commandes.
pub fn add_names<'a>(names: &mut Vec<String>, cmds: impl IntoIterator<Item = &'a Command>) {
    for c in cmds {
        let Command::StartRec(RecRef { id: None, name, .. }) = c.inner() else { continue };
        let name = name.trim();
        if !name.is_empty() && !names.iter().any(|n| n.to_lowercase() == name.to_lowercase()) {
            names.push(name.into());
        }
    }
}

/// Les arrêts suivent l'enregistreur démarré quand on change son nom. `old` : la liste avant la saisie.
pub fn follow_names(old: &[Command], new: &[Command], stops: &mut [Command]) {
    for (o, n) in old.iter().zip(new) {
        let (Command::StartRec(o), Command::StartRec(n)) = (o.inner(), n.inner()) else { continue };
        if o != n {
            for c in stops.iter_mut() {
                if let Command::StopRec(r) | Command::PauseRec { rec: r, .. } = c.inner_mut() {
                    if same_rec(r, o) {
                        *r = n.bare();
                    }
                }
            }
        }
    }
}

/// Qualité d'un enregistrement : `like` est la première ligne, celle de la pige.
pub fn quality_edit(ui: &mut Ui, salt: impl std::hash::Hash + Copy, format: &mut Option<RecQuality>, like: &str, codecs: &Codecs) {
    form(ui, t!("Qualité"), |ui| {
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt(("act_codec", salt)).selected_text(format.map_or(like, |f| f.codec.label())).width(210.0).truncate().show_ui(ui, |ui| {
                ui.selectable_value(format, None, like);
                for c in Codec::ALL {
                    let lack = codecs.file_error(c);
                    let line = ui.add_enabled_ui(lack.is_none(), |ui| ui.selectable_label(format.is_some_and(|f| f.codec == c), c.label())).inner;
                    if line.clicked() {
                        *format = Some(RecQuality { codec: c, ..format.unwrap_or_default() });
                    }
                    if let Some(e) = lack {
                        line.on_disabled_hover_text(e);
                    }
                }
            });
            let Some(f) = format else { return };
            if !f.codec.lossless() {
                egui::ComboBox::from_id_salt(("act_rate", salt)).selected_text(format!("{}k", f.bitrate)).width(80.0).height(170.0).show_ui(ui, |ui| {
                    for b in [32, 48, 64, 96, 128, 192, 256, 320] {
                        ui.selectable_value(&mut f.bitrate, b, format!("{b}k"));
                    }
                });
            }
            check(ui, &mut f.mono, t!("Mono"));
        });
    });
}

/// Fichier ou dossier du PC de RT One : « Choisir » n'existe que sur lui.
fn path_edit(ui: &mut Ui, label: &str, s: &mut String, hint: &str, local: bool, folder: bool, w: f32) {
    let label = if local { label.to_string() } else { tf!("{} (sur le PC de RT One)", label) };
    form(ui, &label, |ui| {
        ui.horizontal(|ui| {
            field(ui, s, if local { w - 110.0 } else { w }, hint, false);
            if local {
                let d = crate::pick::new(("path", ui.next_auto_id()));
                let go = push(ui, &tf!("{G_FOLDER}  Choisir"));
                if let Some(p) = if folder { d.folder(go) } else { d.file(go) } {
                    *s = p.to_string_lossy().to_string();
                }
            }
        });
    });
}

/// Met une balise là où est le curseur du champ `at`.
pub fn insert_tag(ui: &mut Ui, s: &mut String, at: egui::Id, tag: &str) {
    let mut st = egui::TextEdit::load_state(ui.ctx(), at).unwrap_or_default();
    let end = s.chars().count();
    let (from, to) = st.cursor.char_range().map_or((end, end), |r| {
        let r = r.sorted();
        (r[0].index.min(end), r[1].index.min(end))
    });
    *s = s.chars().take(from).chain(tag.chars()).chain(s.chars().skip(to)).collect();
    let c = egui::text::CCursor::new(from + tag.chars().count());
    st.cursor.set_char_range(Some(egui::text::CCursorRange::one(c)));
    st.store(ui.ctx(), at);
    ui.memory_mut(|m| m.request_focus(at));
}

/// Boutons des balises : un clic l'ajoute là où est le curseur du champ `at`.
fn tag_buttons(ui: &mut Ui, s: &mut String, at: egui::Id, w: f32) {
    let now = chrono::Local::now().naive_local();
    for (title, tags) in [(t!("Balises de date"), &DATE_TAGS[..]), (t!("Balises d'heure"), &TIME_TAGS[..])] {
        small_label(ui, title);
        ui.allocate_ui(vec2(w, 0.0), |ui| {
            ui.set_width(w);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                for (tag, help) in tags {
                    let shown = crate::tags::expand(tag, now).unwrap_or_default();
                    let b = ui.add(egui::Button::new(egui::RichText::new(*tag).font(mono(11.5)).color(ACCENT_TEXT())).fill(CARD()).stroke(egui::Stroke::new(1.0_f32, LINE())).rounding(5.0));
                    if b.on_hover_text(format!("{}\n{}", tr(help), tf!("Maintenant : {shown}"))).clicked() {
                        insert_tag(ui, s, at, tag);
                    }
                }
            });
        });
    }
}

/// Réglages d'un fichier à balises, pour une action ou un événement.
pub fn dated_edit(ui: &mut Ui, d: &mut Dated, local: bool, w: f32) {
    let label = if local { t!("Fichier à chercher").to_string() } else { tf!("{} (sur le PC de RT One)", t!("Fichier à chercher")) };
    let at = form(ui, &label, |ui| {
        ui.horizontal(|ui| {
            // Sur deux lignes : la fin du chemin, où sont les balises, reste visible.
            let hint = egui::RichText::new(r"D:\Sons\tophoraire_{HH}h.mp3").color(FAINT());
            let r = ui.add(egui::TextEdit::multiline(&mut d.path).desired_rows(2).desired_width(if local { w - 126.0 } else { w - 16.0 }).text_color(TEXT()).font(reg(12.5)).hint_text(hint).margin(egui::Margin::symmetric(8.0, 5.0)));
            d.path.retain(|c| !matches!(c, '\n' | '\r'));
            if local {
                let ask = crate::pick::audio(("dated", ui.next_auto_id()));
                if let Some(p) = ask.file(push(ui, &tf!("{G_FOLDER}  Choisir"))) {
                    d.path = p.to_string_lossy().to_string();
                }
            }
            r.id
        })
        .inner
    });
    hint(ui, t!("Choisissez un des fichiers, puis remplacez dans son nom ce qui change par des balises. Elles marchent aussi dans les dossiers. * remplace n'importe quel texte, ? un seul signe. Majuscules, accents et extension ne comptent pas."));
    tag_buttons(ui, &mut d.path, at, w);

    ui.add_space(4.0);
    form(ui, t!("Date cherchée"), |ui| {
        // 0 : celle du passage ; 1 : décalée ; 2 : fixe.
        let key = ui.id().with("dated_day");
        let mut k = if d.date.is_some() { 2 } else if d.days != 0 { 1 } else { ui.data(|m| m.get_temp(key)).unwrap_or(0) };
        let old = k;
        segmented(ui, &[(0, t!("Date du jour")), (1, t!("Décalée")), (2, t!("Date précise"))], &mut k, w, 3);
        if k != old {
            d.date = (k == 2).then(|| chrono::Local::now().format("%Y-%m-%d").to_string());
            d.days = if k == 1 { -1 } else { 0 };
        }
        ui.data_mut(|m| m.insert_temp(key, if k == 1 { 1 } else { 0 }));
        match (&mut d.date, k) {
            (Some(day), _) => date_edit(ui, "dated_date", day, 180.0, t!("AAAA-MM-JJ")),
            (None, 1) => {
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut d.days).range(-3650..=3650).custom_formatter(|v, _| format!("{v:+}")).suffix(t!(" jour(s)")));
                    small_label(ui, t!("-1 : la veille, +1 : le lendemain"));
                });
            }
            _ => {}
        }
    });
    form(ui, t!("Heure cherchée"), |ui| {
        let key = ui.id().with("dated_hour");
        let mut k = if d.time.is_some() { 2 } else if d.mins != 0 { 1 } else { ui.data(|m| m.get_temp(key)).unwrap_or(0) };
        let old = k;
        segmented(ui, &[(0, t!("Heure du passage")), (1, t!("Décalée")), (2, t!("Heure précise"))], &mut k, w, 3);
        if k != old {
            d.time = (k == 2).then_some(8 * 3600);
            d.mins = if k == 1 { 60 } else { 0 };
        }
        ui.data_mut(|m| m.insert_temp(key, if k == 1 { 1 } else { 0 }));
        match (&mut d.time, k) {
            (Some(t), _) => drop(time_edit(ui, t, true)),
            (None, 1) => {
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut d.mins).range(-10080..=10080).custom_formatter(|v, _| format!("{v:+}")).suffix(" min"));
                    small_label(ui, t!("+60 : l'heure suivante, -60 : la précédente"));
                });
            }
            _ => {}
        }
    });
    if d.path.contains(['*', '?']) {
        form(ui, t!("Si plusieurs fichiers correspondent"), |ui| {
            segmented(ui, &[(Among::Newest, t!("Le plus récent")), (Among::First, t!("Le premier (A-Z)")), (Among::Last, t!("Le dernier (A-Z)"))], &mut d.among, w, 3);
        });
    }
    form(ui, t!("Si le fichier manque"), |ui| {
        ui.horizontal(|ui| {
            small_label(ui, t!("Chercher aussi dans les jours précédents :"));
            ui.add(egui::DragValue::new(&mut d.back).range(0..=366).suffix(t!(" jour(s)")));
        });
    });
    path_edit(ui, t!("Fichier de secours (facultatif)"), &mut d.spare, t!("Aucun : la playlist continue"), local, false, w);

    // Ce que cela donne maintenant.
    let now = chrono::Local::now().naive_local();
    let key = ui.id().with("dated_test");
    match d.wanted(now) {
        _ if d.path.trim().is_empty() => {}
        Err(tag) => {
            ui.label(egui::RichText::new(tf!("Balise inconnue : {tag}")).font(bold(12.0)).color(WARN()));
        }
        Ok(p) => {
            form(ui, t!("S'il passait maintenant"), |ui| ui.add(egui::Label::new(egui::RichText::new(&p).font(reg(12.5)).color(TEXT())).wrap()));
            if local {
                if push(ui, t!("Vérifier sur le disque")) {
                    let (tx, rx) = std::sync::mpsc::channel();
                    let (what, tried) = (d.clone(), p.clone());
                    std::thread::spawn(move || tx.send(what.find(now)));
                    // Un partage réseau éteint ne doit pas figer la fenêtre.
                    let got = rx.recv_timeout(std::time::Duration::from_secs(2)).ok().flatten();
                    ui.data_mut(|m| m.insert_temp(key, (d.clone(), tried, got)));
                }
                if let Some((_, _, got)) = ui.data(|m| m.get_temp::<(Dated, String, Option<String>)>(key)).filter(|t| t.0 == *d && t.1 == p) {
                    let (text, color) = match got {
                        Some(f) => (tf!("Trouvé : {f}"), OK()),
                        None => (t!("Aucun fichier trouvé").to_string(), WARN()),
                    };
                    ui.add(egui::Label::new(egui::RichText::new(text).font(bold(12.0)).color(color)).wrap());
                }
            }
        }
    }
}

fn rec_edit(ui: &mut Ui, r: &mut RecRef, start: bool, cx: &Around, w: f32) {
    let half = (w - 10.0) / 2.0;
    // Un enregistreur se démarre sous n'importe quel nom ; on n'arrête qu'un nom déjà donné.
    let named: &[String] = if start { &[] } else { cx.named };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        form(ui, t!("Enregistreur de la liste"), |ui| {
            let known = r.id.and_then(|id| cx.recs.iter().find(|x| x.0 == id));
            let by_name = named.iter().find(|n| r.id.is_none() && n.to_lowercase() == r.name.trim().to_lowercase());
            let shown = match (r.id, known, by_name) {
                (None, _, Some(n)) => n,
                (None, ..) => t!("Aucun : utiliser le nom"),
                (_, Some(x), _) => &x.1,
                _ => t!("Fiche supprimée"),
            };
            egui::ComboBox::from_id_salt("act_rec").selected_text(shown).width(half).height(170.0).truncate().show_ui(ui, |ui| {
                if ui.selectable_label(r.id.is_none() && by_name.is_none(), t!("Aucun : utiliser le nom")).clicked() && (r.id.is_some() || by_name.is_some()) {
                    *r = RecRef::default();
                }
                for (id, name) in cx.recs {
                    if ui.selectable_label(r.id == Some(*id), name).clicked() {
                        *r = RecRef { id: Some(*id), name: name.clone(), ..Default::default() };
                    }
                }
                if !named.is_empty() {
                    ui.separator();
                    small_label(ui, t!("Démarrés par une action"));
                }
                for name in named {
                    if ui.selectable_label(by_name == Some(name), name).clicked() {
                        *r = RecRef { name: name.clone(), ..Default::default() };
                    }
                }
            });
        });
        if r.id.is_none() {
            form(ui, t!("Nom"), |ui| field(ui, &mut r.name, half, t!("Ex : Matinale"), false));
        }
    });
    if start && r.id.is_none() {
        quality_edit(ui, "act", &mut r.format, &cx.place.like, &cx.place.codecs);
        if let Some(e) = r.format.and_then(|f| cx.place.codecs.file_error(f.codec)) {
            ui.label(egui::RichText::new(e).font(reg(11.5)).color(BAD()));
        }
        path_edit(ui, t!("Dossier de destination"), &mut r.folder, cx.place.hint, cx.place.local, true, w);
        if let Some(ready) = cx.lists.ftp {
            ftp_check(ui, &mut r.ftp, ready);
        }
    }
}

/// Envoi de l'enregistrement terminé sur le serveur FTP de RT One.
pub fn ftp_check(ui: &mut Ui, on: &mut bool, ready: bool) {
    check(ui, on, t!("Envoyer sur le serveur FTP une fois terminé"));
    if *on && !ready {
        ui.label(egui::RichText::new(t!("L'envoi FTP n'est pas activé : voir Configuration > Serveur FTP.")).font(reg(11.5)).color(WARN()));
    }
}

/// Choix dans une liste, avec une recherche si elle est longue.
fn pick(ui: &mut Ui, label: &str, items: &[(u64, String)], id: &mut u64, name: &mut String, w: f32) {
    form(ui, label, |ui| {
        let shown = match items.iter().find(|x| x.0 == *id) {
            Some(x) => x.1.clone(),
            None if *id == 0 => t!("Choisir…").into(),
            None => tf!("{} (supprimé)", name),
        };
        egui::ComboBox::from_id_salt(("act_pick", label)).selected_text(shown).width(w).height(230.0).truncate().show_ui(ui, |ui| {
            let key = ui.id().with("search");
            let mut find: String = ui.data(|d| d.get_temp(key)).unwrap_or_default();
            if items.len() > 12 {
                field(ui, &mut find, w - 30.0, t!("Rechercher"), false);
                ui.data_mut(|d| d.insert_temp(key, find.clone()));
            }
            let find = crate::width::fold(find.trim());
            let mut any = false;
            for (i, n) in items.iter().filter(|x| find.is_empty() || crate::width::fold(&x.1).contains(&find)) {
                any = true;
                if ui.selectable_label(i == id, n).clicked() {
                    (*id, *name) = (*i, n.clone());
                }
            }
            if !any {
                note(ui, t!("La liste est vide."));
            }
        });
    });
}

fn on_off(ui: &mut Ui, on: &mut bool, yes: &str, no: &str, w: f32) {
    segmented(ui, &[(true, yes), (false, no)], on, w, 2);
}

/// Heure de l'horloge, ou minute de chaque heure.
fn at_edit(ui: &mut Ui, hourly: &mut bool, at: &mut u32) {
    ui.horizontal(|ui| {
        if *hourly {
            // Les heures ne comptent pas : seules les minutes et les secondes se règlent.
            let (mut m, mut s) = (*at / 60 % 60, *at % 60);
            ui.add(egui::DragValue::new(&mut m).range(0..=59).suffix(" min"));
            ui.add(egui::DragValue::new(&mut s).range(0..=59).suffix(" s"));
            *at = m * 60 + s;
        } else {
            time_edit(ui, at, true);
        }
        ui.add_space(10.0);
        check(ui, hourly, t!("À chaque heure"));
    });
}

fn num(ui: &mut Ui, label: &str, v: &mut u8, min: u8, max: u8) {
    form(ui, label, |ui| ui.add_sized(vec2(70.0, 26.0), egui::DragValue::new(v).range(min..=max)));
}

/// Réglages d'une action.
fn command_edit(ui: &mut Ui, c: &mut Command, cx: &Around, w: f32) {
    let (yes, no) = (t!("Activer"), t!("Désactiver"));
    let half = (w - 10.0) / 2.0;
    match c {
        Command::StartAutomation | Command::StopAutomation => {
            let mut on = *c == Command::StartAutomation;
            on_off(ui, &mut on, t!("Passer en AUTOMATIQUE"), t!("Passer en mode manuel"), w);
            hint(ui, t!("En manuel, l'objet en cours va au bout et la suite attend que l'animateur la lance."));
            *c = if on { Command::StartAutomation } else { Command::StopAutomation };
        }
        Command::EnableSequences | Command::DisableSequences => {
            let mut on = *c == Command::EnableSequences;
            on_off(ui, &mut on, yes, no, w);
            *c = if on { Command::EnableSequences } else { Command::DisableSequences };
        }
        Command::Playlists(on) => {
            on_off(ui, on, yes, no, w);
            hint(ui, t!("Toutes les playlists programmées. Pour une seule, utilisez « Une seule playlist programmée »."));
        }
        Command::Events(on) => on_off(ui, on, yes, no, w),
        Command::Forcing { what, on } => {
            on_off(ui, on, yes, no, w);
            segmented(ui, &[(Forced::Events, t!("Événements")), (Forced::Ads, t!("Publicités")), (Forced::Both, t!("Les deux"))], what, w, 3);
            hint(ui, t!("Forçage désactivé : ils se chargent toujours à leur heure, mais ne coupent plus rien, même après leur délai d'attente. Ils passent à la fin de l'objet en cours. À réactiver ensuite par une autre action."));
        }
        Command::Silence(on) => {
            on_off(ui, on, yes, no, w);
            hint(ui, t!("À couper avant une minute de silence ou un moment très calme, puis à réactiver."));
        }
        Command::Refrain(on) => {
            on_off(ui, on, yes, no, w);
            hint(ui, t!("Seules les chansons dont les points de refrain sont définis passent en refrain ; les autres sont diffusées en entier."));
        }
        Command::StopBed | Command::CartStop => {}
        Command::ClearQueue => hint(ui, t!("L'objet en cours va au bout. Les publicités restent si la configuration les protège.")),
        Command::LoadPlaylist(n) => note(ui, &tf!("Ancienne action : charge « {} » à la fin.", n)),
        Command::StartRec(r) => rec_edit(ui, r, true, cx, w),
        Command::StopRec(r) => rec_edit(ui, r, false, cx, w),
        Command::PauseRec { rec, on } => {
            on_off(ui, on, t!("Mettre en pause"), t!("Reprendre"), w);
            rec_edit(ui, rec, false, cx, w);
            hint(ui, t!("Rien n'est écrit pendant la pause : la suite se colle dans le même fichier. Pour couper toutes les publicités, cochez plutôt la case prévue dans la fiche de l'enregistrement."));
        }
        Command::FitLast => hint(ui, t!("Pendant un time stretch, la dernière chanson avant l'heure visée est remplacée par celle, parmi les chansons permises à cette place, qui fait finir au plus près de l'heure. Sans effet s'il n'y a pas de time stretch en cours, ou si la playlist tombe déjà juste.")),
        Command::Load { id, name, at } => {
            pick(ui, t!("Playlist ou modèle"), cx.playlists, id, name, w);
            let places = [(Place::Here, t!("Ici")), (Place::Front, t!("Au début")), (Place::Back, t!("À la fin")), (Place::Replace, t!("Remplacer la suite"))];
            segmented(ui, &places, at, w, 4);
            let help = match at {
                Place::Here => t!("Juste après l'action, là où elle se trouve."),
                Place::Front => t!("Avant tout ce qui attend dans la playlist."),
                Place::Back => t!("Derrière tout ce qui attend dans la playlist."),
                Place::Replace => t!("Ce qui attendait dans la playlist est retiré."),
            };
            hint(ui, help);
        }
        Command::RandomFile { folder, sub, file, .. } => {
            let old = (folder.clone(), *sub);
            path_edit(ui, t!("Dossier"), folder, "", cx.place.local, true, w);
            check(ui, sub, t!("Avec ses sous-dossiers"));
            if old != (folder.clone(), *sub) {
                file.clear();
            }
            if !file.is_empty() {
                let mut again = false;
                form(ui, t!("Fichier choisi"), |ui| {
                    ui.label(egui::RichText::new(file.as_str()).font(reg(12.5)).color(TEXT()));
                    again = push(ui, t!("En choisir un autre"));
                });
                if again {
                    file.clear();
                }
            }
            hint(ui, t!("Joué juste après l'action. Le fichier est choisi dès que l'action est dans la playlist à l'antenne, où il s'affiche. Les derniers passés sont évités."));
        }
        Command::DatedFile { what, file, want, .. } => {
            let old = what.clone();
            dated_edit(ui, what, cx.place.local, w);
            if old != *what {
                file.clear();
                want.clear();
            }
            hint(ui, t!("Joué juste après l'action. À l'antenne, la playlist affiche le fichier trouvé pour l'heure de passage prévue ; il est cherché de nouveau au moment de passer."));
        }
        Command::News { id, name, .. } => {
            pick(ui, t!("Agenda ou flash info"), &cx.lists.news, id, name, w);
            hint(ui, t!("Joué juste après l'action, avec son intro, son outro et les seules infos dont les dates le permettent à ce moment-là."));
        }
        Command::Playlist { id, name, on } => {
            pick(ui, t!("Playlist programmée"), cx.sheets, id, name, w);
            on_off(ui, on, yes, no, w);
        }
        Command::Encoder { index, name, on } => {
            form(ui, t!("Encodeur"), |ui| {
                let shown = match index {
                    None => t!("Tous les encodeurs").to_string(),
                    Some(i) => cx.lists.encoders.get(*i).map_or(tf!("{} (supprimé)", name), |n| format!("{}. {n}", *i + 1)),
                };
                egui::ComboBox::from_id_salt("act_enc").selected_text(shown).width(w).truncate().show_ui(ui, |ui| {
                    if ui.selectable_label(index.is_none(), t!("Tous les encodeurs")).clicked() {
                        (*index, *name) = (None, String::new());
                    }
                    for (i, n) in cx.lists.encoders.iter().enumerate() {
                        if ui.selectable_label(*index == Some(i), format!("{}. {n}", i + 1)).clicked() {
                            (*index, *name) = (Some(i), n.clone());
                        }
                    }
                });
            });
            on_off(ui, on, yes, no, w);
        }
        Command::Stretch { hourly, at } => {
            form(ui, t!("Terminer à"), |ui| at_edit(ui, hourly, at));
            hint(ui, t!("Accélère ou ralentit un peu les chansons, dans les limites de la page Time stretch, pour que la playlist tombe à l'heure."));
        }
        Command::Wait { hourly, at, max_min, bed } => {
            form(ui, t!("Repartir à"), |ui| at_edit(ui, hourly, at));
            form(ui, t!("Attendre au plus"), |ui| {
                ui.add(egui::DragValue::new(max_min).range(1..=720).suffix(" min"));
            });
            path_edit(ui, t!("Fond sonore pendant l'attente (facultatif)"), bed, t!("Aucun : silence"), cx.place.local, false, w);
            hint(ui, t!("Si l'heure est déjà passée, ou plus loin que cette durée, la playlist continue sans attendre. Les actions placées dessous attendent aussi. En manuel, rien n'attend."));
        }
        Command::Volumes { voice, bed } => {
            for (label, first, v) in [(t!("Voix"), 100, voice), (t!("Fond musical"), 15, bed)] {
                ui.horizontal(|ui| {
                    let mut on = v.is_some();
                    ui.allocate_ui(vec2(190.0, 28.0), |ui| {
                        ui.set_width(190.0);
                        if check(ui, &mut on, label).clicked() {
                            *v = on.then_some(first);
                        }
                    });
                    match v {
                        Some(v) => drop(ui.add(egui::Slider::new(v, 0..=100).suffix(" %"))),
                        None => small_label(ui, t!("celui de la configuration")),
                    }
                });
            }
            hint(ui, t!("Valable jusqu'à la prochaine action de volume, ou la fermeture de RT One. Rien de coché : retour aux volumes de la configuration."));
        }
        Command::Cart { bank, id, name, on } => {
            on_off(ui, on, t!("Lancer"), t!("Arrêter"), w);
            let all: Vec<(u64, String)> = cx.lists.banks.iter().flat_map(|b| b.2.iter().map(|c| (c.0, format!("{} › {}", b.1, c.1)))).collect();
            let old = *id;
            pick(ui, t!("Cartouche"), &all, id, name, w);
            if *id != old {
                if let Some((b, c)) = cx.lists.banks.iter().find_map(|b| Some((b.0, b.2.iter().find(|c| c.0 == *id)?))) {
                    (*bank, *name) = (b, c.1.clone());
                }
            }
        }
        Command::CartBank { id, name } => {
            let all: Vec<(u64, String)> = cx.lists.banks.iter().map(|b| (b.0, b.1.clone())).collect();
            pick(ui, t!("Banque du cartoucheur"), &all, id, name, w);
        }
        Command::Download { id, name } => pick(ui, t!("Téléchargement"), &cx.lists.downloads, id, name, w),
        Command::AskAi { what, id, name, show } => {
            segmented(ui, &[(AiWhat::Next, t!("Chanson suivante")), (AiWhat::Air, t!("Chanson à l'antenne")), (AiWhat::Prompt, t!("Prompt personnalisé"))], what, w, 3);
            if *what == AiWhat::Prompt {
                pick(ui, t!("Prompt personnalisé"), &cx.lists.prompts, id, name, w);
            }
            check(ui, show, t!("Ouvrir la réponse à l'écran de RT One"));
            hint(ui, t!("Sinon, la réponse attend dans le menu « IA » de RT One. Compter une à deux minutes : placez l'action un peu avant le moment utile. Chaque recherche est facturée par le service choisi."));
        }
        Command::Saved { id, name } => pick(ui, t!("Action enregistrée"), &cx.lists.sets, id, name, w),
        // Le choisir à distance reviendrait à donner la main sur le PC de l'antenne.
        Command::Launch { .. } if !cx.place.local => note(ui, t!("Un programme se choisit dans RT One. D'ici, utilisez une action enregistrée qui le lance.")),
        Command::Launch { path, args } => {
            path_edit(ui, t!("Programme ou fichier à ouvrir"), path, r"C:\...", true, false, w);
            form(ui, t!("Paramètres (facultatif)"), |ui| field(ui, args, w, "", false));
        }
        Command::WebTitle(s) => {
            form(ui, t!("Titre affiché"), |ui| field(ui, s, w, t!("Vide : retour aux titres normaux"), false));
            hint(ui, t!("Remplace le titre de la chanson sur les serveurs de streaming et dans le fichier envoyé par FTP, jusqu'à la prochaine action de titre laissée vide."));
        }
        Command::Http { post, url, body } => {
            on_off(ui, post, t!("Envoyer un contenu (POST)"), t!("Appeler l'adresse (GET)"), w);
            form(ui, t!("Adresse"), |ui| field(ui, url, w, "https://", false));
            if *post {
                form(ui, t!("Contenu"), |ui| {
                    ui.add(egui::TextEdit::multiline(body).font(reg(12.5)).desired_width(w).desired_rows(3).hint_text("{\"content\": \"%artist% - %title%\"}"));
                });
            }
            note(ui, t!("%artist%, %title%, %album%, %playlist%, %date% et %time% sont remplacés par ce qui passe à l'antenne. L'adresse peut contenir une clé secrète : elle n'est écrite ni dans le journal ni à l'écran de l'antenne."));
        }
        Command::Message { text, secs } => {
            form(ui, t!("Message"), |ui| field(ui, text, w, t!("Ex : Reprise de l'antenne dans"), false));
            ui.horizontal(|ui| {
                let mut on = *secs > 0;
                if check(ui, &mut on, t!("Compte à rebours")).clicked() {
                    *secs = if on { 60 } else { 0 };
                }
                if on {
                    let (mut m, mut s) = (*secs / 60, *secs % 60);
                    ui.add(egui::DragValue::new(&mut m).range(0..=720).suffix(" min"));
                    ui.add(egui::DragValue::new(&mut s).range(0..=59).suffix(" s"));
                    *secs = (m * 60 + s).max(1);
                }
            });
            hint(ui, t!("Affiché en grand dans RT One et dans RT Link."));
        }
        Command::Marker(s) => {
            form(ui, t!("Nom du repère"), |ui| field(ui, s, w, t!("Vide : le titre à l'antenne"), false));
            hint(ui, t!("Noté dans un fichier texte à côté de l'enregistrement en cours, ou de la Pige s'il n'y en a pas d'autre. Audacity sait l'importer (marqueurs)."));
        }
        Command::Midi { device, kind, channel, num: n, value } => {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                form(ui, t!("Appareil"), |ui| {
                    let shown = if device.is_empty() { t!("Choisir…") } else { device.as_str() }.to_string();
                    egui::ComboBox::from_id_salt("act_midi").selected_text(shown).width(half).truncate().show_ui(ui, |ui| {
                        for d in &cx.lists.midi {
                            ui.selectable_value(device, d.clone(), d);
                        }
                        if cx.lists.midi.is_empty() {
                            note(ui, t!("Aucun appareil trouvé."));
                        }
                    });
                });
                form(ui, t!("Signal"), |ui| {
                    egui::ComboBox::from_id_salt("act_midi_kind").selected_text(kind.label()).width(half).show_ui(ui, |ui| {
                        for k in MidiKind::ALL {
                            ui.selectable_value(kind, k, k.label());
                        }
                    });
                });
            });
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 20.0;
                num(ui, t!("Canal"), channel, 1, 16);
                num(ui, t!("Numéro"), n, 0, 127);
                if !matches!(kind, MidiKind::Program | MidiKind::NoteOff) {
                    num(ui, t!("Valeur"), value, 0, 127);
                }
            });
        }
        // La condition s'ouvre à part ; elle ne contient pas d'autre condition.
        Command::If { run, .. } => command_edit(ui, run, cx, w),
    }
}

fn when_edit(ui: &mut Ui, c: &mut Command, w: f32) {
    let mut on = matches!(c, Command::If { .. });
    if check(ui, &mut on, t!("Seulement à certains moments")).clicked() {
        *c = match std::mem::replace(c, Command::StopBed) {
            Command::If { run, .. } => *run,
            c => Command::If { when: When::default(), run: Box::new(c) },
        };
    }
    let Command::If { when, .. } = c else { return };
    if when.days.len() != 7 {
        when.days = vec![true; 7];
    }
    form(ui, t!("Jours"), |ui| days_edit(ui, &mut when.days));
    if !when.days.contains(&true) {
        ui.label(egui::RichText::new(t!("Aucun jour choisi : l'action ne s'exécutera jamais.")).font(reg(11.5)).color(WARN()));
    }
    let mut hours = when.from != when.to;
    ui.horizontal(|ui| {
        if check(ui, &mut hours, t!("Entre")).clicked() {
            (when.from, when.to) = if hours { (6 * 3600, 9 * 3600) } else { (0, 0) };
        }
        if hours {
            ui.push_id("from", |ui| time_edit(ui, &mut when.from, false));
            small_label(ui, t!("et"));
            ui.push_id("to", |ui| time_edit(ui, &mut when.to, false));
            // Deux heures égales voudraient dire « toute la journée ».
            if when.from == when.to {
                when.to = (when.from + 60) % 86400;
            }
        }
    });
    segmented(ui, &[(None, t!("Automatique ou manuel")), (Some(true), t!("En AUTOMATIQUE")), (Some(false), t!("En manuel"))], &mut when.auto, w, 3);
}

/// Actions proposées, par famille.
pub fn choices(cx: &Around, list: &[Command]) -> Vec<(&'static str, Vec<(String, Command)>)> {
    let c = |l: &str, c: Command| (l.to_string(), c);
    let no = String::new;
    let stop = still_running(cx.before.iter().chain(list)).unwrap_or_default();
    let mut all = vec![
        (
            t!("Antenne"),
            vec![
                c(t!("Automatique ou manuel"), Command::StopAutomation),
                c(t!("Attendre une heure précise"), Command::Wait { hourly: false, at: 8 * 3600, max_min: 30, bed: no() }),
                c(t!("Finir à l'heure (time stretch)"), Command::Stretch { hourly: true, at: 0 }),
                c(t!("Dernière chanson pour finir à l'heure"), Command::FitLast),
                c(t!("Volume des voix et du fond"), Command::Volumes { voice: None, bed: Some(15) }),
                c(t!("Arrêter le fond sonore"), Command::StopBed),
                c(t!("Refrains"), Command::Refrain(true)),
                c(t!("Détecteur de silence"), Command::Silence(false)),
            ],
        ),
        (
            t!("Playlists"),
            vec![
                c(t!("Charger une playlist ou un modèle"), Command::Load { id: 0, name: no(), at: Place::Here }),
                c(t!("Fichier aléatoire d'un dossier"), Command::RandomFile { folder: no(), sub: true, file: no(), secs: 0, by: 0 }),
                c(t!("Fichier selon la date et l'heure"), Command::DatedFile { what: Dated::default(), file: no(), want: no(), secs: 0, by: 0 }),
                c(t!("Agenda ou flash info"), Command::News { id: 0, name: no(), secs: 0 }),
                c(t!("Vider la suite de la playlist"), Command::ClearQueue),
                c(t!("Une seule playlist programmée"), Command::Playlist { id: 0, name: no(), on: true }),
                c(t!("Toutes les playlists"), Command::Playlists(false)),
                c(t!("Événements"), Command::Events(false)),
                c(t!("Forçage des événements"), Command::Forcing { what: Forced::Events, on: false }),
                c(t!("Publicités"), Command::DisableSequences),
            ],
        ),
        (
            t!("Cartoucheur"),
            vec![
                c(t!("Lancer ou arrêter une cartouche"), Command::Cart { bank: 0, id: 0, name: no(), on: true }),
                c(t!("Arrêter toutes les cartouches"), Command::CartStop),
                c(t!("Changer de banque"), Command::CartBank { id: 0, name: no() }),
            ],
        ),
        (
            t!("Enregistrement"),
            vec![
                c(t!("Démarrer un enregistreur"), Command::StartRec(RecRef::default())),
                c(t!("Stopper un enregistreur"), Command::StopRec(stop.clone())),
                c(t!("Mettre en pause ou reprendre"), Command::PauseRec { rec: stop, on: true }),
                c(t!("Poser un repère"), Command::Marker(no())),
            ],
        ),
        (
            t!("Web et streaming"),
            vec![
                c(t!("Encodeur"), Command::Encoder { index: None, name: no(), on: true }),
                c(t!("Titre affiché sur le web"), Command::WebTitle(no())),
                c(t!("Appeler une adresse web"), Command::Http { post: false, url: no(), body: no() }),
                c(t!("Lancer un téléchargement"), Command::Download { id: 0, name: no() }),
            ],
        ),
        (
            t!("Studio"),
            vec![
                c(t!("Message à l'animateur"), Command::Message { text: no(), secs: 0 }),
                c(t!("Recherche par IA"), Command::AskAi { what: AiWhat::Next, id: 0, name: no(), show: true }),
                c(t!("Signal MIDI"), Command::Midi { device: no(), kind: MidiKind::Pulse, channel: 1, num: 60, value: 127 }),
                c(t!("Lancer un programme, ouvrir un fichier"), Command::Launch { path: no(), args: no() }),
            ],
        ),
        (t!("Actions enregistrées"), cx.lists.sets.iter().map(|(id, n)| c(n, Command::Saved { id: *id, name: n.clone() })).collect()),
    ];
    if !cx.place.local {
        all.iter_mut().for_each(|f| f.1.retain(|c| !matches!(c.1, Command::Launch { .. })));
    }
    all
}

/// Rien à régler : l'action n'a que sa condition.
fn plain(c: &Command) -> bool {
    matches!(c.inner(), Command::StopBed | Command::CartStop)
}

/// Une liste d'actions, dans l'ordre où elles s'exécutent.
pub fn list_edit(ui: &mut Ui, salt: &str, list: &mut Vec<Command>, st: &mut ListState, cx: &Around, w: f32) {
    let mut todo: Option<(usize, isize)> = None;
    let n = list.len();
    for i in 0..n {
        let open = st.open == Some(i);
        let bad = list[i].lack().is_some();
        ui.push_id((salt, i), |ui| {
            egui::Frame::none().fill(CARD()).rounding(7.0).stroke(egui::Stroke::new(1.0_f32, if open { ACCENT() } else { LINE() })).show(ui, |ui| {
                ui.set_width(w);
                ui.spacing_mut().item_spacing.y = 6.0;
                let (r, resp) = ui.allocate_exact_size(vec2(w, 34.0), Sense::click());
                let ink = if bad { WARN() } else { TEXT() };
                center(ui.painter(), Rect::from_min_size(r.min, vec2(30.0, r.height())), &(i + 1).to_string(), mono(11.5), MUTED());
                let text = r.with_min_x(r.left() + 30.0).with_max_x(r.right() - 90.0);
                cell(ui.painter(), text, &list[i].label(), bold(12.5), if resp.hovered() { ACCENT_TEXT() } else { ink }, egui::Align2::LEFT_CENTER);
                if resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(list[i].label()).clicked() {
                    st.open = (!open).then_some(i);
                    st.adding = false;
                }
                for (k, (g, on, tip, what)) in [(G_X, true, t!("Retirer"), 0), (G_DOWN, i + 1 < n, t!("Descendre"), 1), (G_UP, i > 0, t!("Monter"), -1)].into_iter().enumerate() {
                    let b = Rect::from_center_size(pos2(r.right() - 16.0 - 26.0 * k as f32, r.center().y), vec2(24.0, 24.0));
                    if on {
                        let resp = ui.interact(b, ui.id().with(("act_btn", k)), Sense::click()).on_hover_text(tip);
                        center(ui.painter(), b, g, icons(12.0), if resp.hovered() { TEXT() } else { MUTED() });
                        if resp.clicked() {
                            todo = Some((i, what));
                        }
                    }
                }
                if open {
                    let inner = w - 24.0;
                    ui.horizontal(|ui| {
                        ui.add_space(12.0);
                        ui.vertical(|ui| {
                            ui.set_width(inner);
                            command_edit(ui, &mut list[i], cx, inner);
                            if let Some(l) = list[i].lack() {
                                ui.label(egui::RichText::new(l).font(reg(11.5)).color(WARN()));
                            }
                            if !plain(&list[i]) {
                                ui.separator();
                            }
                            when_edit(ui, &mut list[i], inner);
                            ui.add_space(8.0);
                        });
                    });
                }
            });
        });
    }
    match todo {
        Some((i, 0)) => {
            list.remove(i);
            st.open = st.open.filter(|o| *o != i).map(|o| if o > i { o - 1 } else { o });
        }
        Some((i, d)) => {
            let j = (i as isize + d) as usize;
            list.swap(i, j);
            st.open = st.open.map(|o| if o == i { j } else if o == j { i } else { o });
        }
        None => {}
    }
    ui.add_space(2.0);
    if !st.adding && !list.is_empty() {
        if btn(ui, Look::Neutral, &format!("+  {}", t!("Ajouter une action")), vec2(w, 32.0), true).clicked() {
            (st.adding, st.open) = (true, None);
        }
        return;
    }
    small_label(ui, t!("Choisissez l'action à ajouter :"));
    let bw = (w - 6.0) / 2.0;
    for (family, all) in choices(cx, list) {
        ui.add_space(2.0);
        ui.label(egui::RichText::new(family).font(bold(12.0)).color(ACCENT_TEXT()));
        if all.is_empty() {
            note(ui, t!("Aucune pour l'instant : elles se préparent dans RT One, Configuration > Actions."));
        }
        for two in all.chunks(2) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for (label, c) in two {
                    if btn(ui, Look::Neutral, label, vec2(bw, 28.0), true).clicked() {
                        list.push(c.clone());
                        (st.adding, st.open) = (false, Some(list.len() - 1));
                    }
                }
            });
        }
    }
    if !list.is_empty() && push(ui, t!("Fermer la liste")) {
        st.adding = false;
    }
}

/// Bandeaux des messages, en haut de la fenêtre. Rend celui sur lequel on a cliqué « OK ».
pub fn notices(ctx: &egui::Context, list: &[Notice]) -> Option<u64> {
    let mut done = None;
    if list.is_empty() {
        return None;
    }
    egui::Area::new("studio_notices".into()).order(egui::Order::Foreground).anchor(egui::Align2::CENTER_TOP, [0.0, 58.0]).show(ctx, |ui| {
        let w = (ctx.screen_rect().width() - 40.0).min(760.0);
        for n in list {
            let hot = n.left.is_some_and(|s| s <= 10);
            // Les dix dernières secondes clignotent.
            let lit = hot && ctx.input(|i| i.time) % 1.0 < 0.5;
            egui::Frame::none().fill(if lit { REC() } else { PANEL() }).rounding(10.0).stroke(egui::Stroke::new(2.0_f32, if hot { REC() } else { ACCENT() })).inner_margin(12.0).show(ui, |ui| {
                ui.set_width(w);
                ui.horizontal(|ui| {
                    let clock = n.left.map(|s| if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{:02}:{:02}", s / 60, s % 60) });
                    let room = w - 80.0 - if clock.is_some() { 130.0 } else { 0.0 };
                    ui.allocate_ui(vec2(room, 34.0), |ui| {
                        ui.set_width(room);
                        ui.add(egui::Label::new(egui::RichText::new(&n.text).font(bold(18.0)).color(TEXT())).wrap());
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if btn(ui, Look::Primary, "OK", vec2(60.0, 32.0), true).clicked() {
                            done = Some(n.id);
                        }
                        if let Some(t) = clock {
                            ui.add_space(8.0);
                            ui.label(egui::RichText::new(t).font(mono(26.0)).color(if lit { TEXT() } else { ACCENT_TEXT() }));
                        }
                    });
                });
            });
            ui.add_space(6.0);
        }
    });
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopper_propose_l_enregistreur_demarre() {
        let nom = |n: &str| RecRef { name: n.into(), ..Default::default() };
        let fiche = RecRef { id: Some(4), name: "Débat".into(), ..Default::default() };
        let (a, b) = (Command::StartRec(nom("Matinale")), Command::StartRec(fiche.clone()));
        assert_eq!(still_running(&[]), None);
        assert_eq!(still_running([&a, &b]), Some(fiche.clone()));
        // Déjà stoppé plus haut : on propose celui qui tourne encore.
        assert_eq!(still_running([&a, &b, &Command::StopRec(fiche)]), Some(nom("Matinale")));
        assert_eq!(still_running([&a, &Command::StopRec(nom(" matinale "))]), None);
        // Réglé au démarrage : les réglages se relisent, et l'arrêt vise le même enregistreur sans eux.
        let reglages = RecRef { ftp: true, format: Some(RecQuality { codec: Codec::Flac, bitrate: 128, mono: true }), folder: r"D:\Émissions".into(), ..nom("Matinale") };
        let c = Command::StartRec(reglages.clone());
        assert_eq!(serde_json::from_str::<Command>(&serde_json::to_string(&c).unwrap()).unwrap(), c);
        assert_eq!(still_running([&c]), Some(nom("Matinale")));
        assert!(same_rec(&reglages, &nom("matinale")));
        // Une action d'avant n'en a pas, et s'écrit comme avant.
        let avant = r#"{"StartRec":{"id":null,"name":"Matinale"}}"#;
        assert_eq!(serde_json::from_str::<Command>(avant).unwrap(), a);
        assert_eq!(serde_json::to_string(&a).unwrap(), avant);
        // La liste : chaque nom une fois, sans les fiches ni les noms vides.
        let mut l = vec![];
        add_names(&mut l, [&a, &b, &Command::StartRec(nom("MATINALE ")), &Command::StartRec(nom(" "))]);
        assert_eq!(l, ["Matinale"]);
        // Renommé au démarrage : l'arrêt suit, même sous condition.
        let mut fin = vec![Command::If { when: When::default(), run: Box::new(Command::StopRec(nom("Matinale"))) }];
        follow_names(&[a], &[Command::StartRec(nom("Matin"))], &mut fin);
        assert_eq!(*fin[0].inner(), Command::StopRec(nom("Matin")));
    }

    #[test]
    fn chaque_action_proposee_a_son_nom() {
        let place = RecPlace { like: String::new(), codecs: Codecs::Unknown, hint: "", local: true };
        let cx = Around { recs: &[], named: &[], before: &[], place: &place, playlists: &[], sheets: &[], lists: &Lists { sets: vec![(3, "Nuit".into())], ..Default::default() } };
        let all: Vec<_> = choices(&cx, &[]).into_iter().flat_map(|f| f.1).collect();
        assert_eq!(all.len(), 34);
        assert!(all.iter().all(|(l, c)| !l.is_empty() && !c.label().is_empty()));
    }
}
