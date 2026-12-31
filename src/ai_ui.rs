//! Écrans des recherches par IA : menu du haut, fenêtre des réponses, pages de la Configuration.

use crate::ai::{self, AiCfg, AiPrompt, Ask, Done, Facts, Place, Provider};
pub use crate::ai_view::G_AI;
use crate::ai_view::{money, open_link, row, Answer, Click, Progress, Wish};
use crate::app::App;
use crate::dialog::dialog;
use crate::editors::right;
use crate::i18n::tr;
use crate::model::ItemKind;
use crate::theme::*;
use crate::windows::CfgPage;
use crate::remote::{AiAsk, AiOp};
use egui::{vec2, RichText, Ui};

pub struct State {
    pub open: bool,
    /// Ouverte par une action : le clavier reste où il était.
    quiet: bool,
    /// Réponse montrée, ou recherche en cours.
    pub sel: Option<u64>,
    pub question: String,
    web: bool,
    /// Mettre le curseur dans la question.
    focus: bool,
    error: Option<String>,
    /// Prompt ouvert dans la Configuration.
    pub prompt: Option<u64>,
}

impl Default for State {
    fn default() -> Self {
        State { open: false, quiet: false, sel: None, question: String::new(), web: true, focus: false, error: None, prompt: None }
    }
}

/// Grand champ de texte et ses balises.
fn prompt_field(ui: &mut Ui, s: &mut String, rows: usize, w: f32, tags: &[(&'static str, &'static str)]) {
    let r = ui.add(egui::TextEdit::multiline(s).desired_rows(rows).desired_width(w - 16.0).text_color(TEXT()).font(reg(12.5)).margin(egui::Margin::symmetric(8.0, 6.0)));
    if !tags.is_empty() {
        small_label(ui, t!("Balises : un clic l'ajoute là où est le curseur"));
        ui.allocate_ui(vec2(w, 0.0), |ui| {
            ui.set_width(w);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                for (tag, help) in tags {
                    let b = ui.add(egui::Button::new(RichText::new(*tag).font(mono(11.5)).color(ACCENT_TEXT())).fill(CARD()).stroke(egui::Stroke::new(1.0_f32, LINE())).rounding(5.0));
                    if b.on_hover_text(tr(help)).clicked() {
                        crate::action_list::insert_tag(ui, s, r.id, tag);
                    }
                }
            });
        });
    }
    if let Some(t) = ai::unknown_tag(s) {
        ui.label(RichText::new(tf!("Balise inconnue : {t}")).font(bold(12.0)).color(WARN()));
    }
}

impl App {
    /// Chanson à l'antenne ; à défaut, la dernière passée.
    fn ai_song_now(&self) -> Facts {
        let on = self.engine.current().map(|d| &d.item).filter(|i| i.kind == ItemKind::Song && self.replay_title().is_none());
        if let Some(s) = on.and_then(|i| i.song_id).and_then(|id| self.db.song(id)) {
            return Facts::of(s);
        }
        let n = &self.act.now;
        Facts { artist: n.artist.clone(), title: n.title.clone(), album: n.album.clone(), year: n.year, style: n.style.clone(), ..Default::default() }
    }

    /// Première chanson qui attend dans la playlist.
    fn ai_song_next(&self) -> Facts {
        self.db.queue.iter().find(|i| i.kind == ItemKind::Song && !i.title.is_empty()).map(|i| self.ai_facts(i.song_id, &i.title)).unwrap_or_default()
    }

    pub fn ai_facts(&self, id: Option<u64>, title: &str) -> Facts {
        id.and_then(|id| self.db.song(id)).map(Facts::of).unwrap_or_else(|| {
            let (artist, title) = names(title);
            Facts { artist, title, ..Default::default() }
        })
    }

    fn ai_fill(&self, text: &str, f: &Facts) -> String {
        let st = &self.db.settings;
        ai::fill(text, f, &Place { city: st.ai.city.trim(), station: &st.station, now: crate::ntp::now().naive_local() })
    }

    fn ai_open(&mut self, sel: u64, quiet: bool) {
        let ui = &mut self.ai.ui;
        if !ui.open {
            (ui.open, ui.quiet) = (true, quiet);
        }
        (ui.sel, ui.error) = (Some(sel), None);
    }

    /// `by_hand` : demandé par quelqu'un, la fenêtre s'ouvre tout de suite. `show` : elle s'ouvre avec la réponse.
    fn ai_start(&mut self, ask: Ask, by_hand: bool, show: bool) {
        if self.screenshot.is_some() {
            return;
        }
        let title = ask.title.clone();
        match self.ai.start(&self.db.settings.ai, ask, show, "") {
            Ok(id) if by_hand => self.ai_open(id, false),
            Ok(_) => self.status = tf!("Recherche IA en cours : {}", title),
            Err(why) => self.ai_failed(&title, &why),
        }
    }

    fn ai_failed(&mut self, title: &str, why: &str) {
        let m = tf!("Recherche IA « {title} » impossible : {why}");
        self.messages.push(format!("{}  {}", crate::ntp::now().format("%H:%M:%S"), m));
        if self.ai.ui.open {
            self.ai.ui.error = Some(m.clone());
        } else {
            self.act.warn(&m);
        }
        self.status = m;
    }

    /// Fiche d'une chanson. Une fiche récente est reprise, sauf avec `again`.
    pub fn ai_song(&mut self, f: Facts, again: bool, by_hand: bool, show: bool) {
        if f.line().is_empty() {
            self.ai_failed(t!("chanson"), t!("aucune chanson à chercher"));
            return;
        }
        let key = format!("c:{}", f.key());
        let days = self.db.settings.ai.reuse_days;
        if let Some(id) = self.ai.recent(&key, days).filter(|_| !again) {
            if by_hand || show {
                self.ai_open(id, !by_hand);
            }
            return;
        }
        let ask = self.ask_song(&f);
        self.ai_start(ask, by_hand, show);
    }

    fn ask_song(&self, f: &Facts) -> Ask {
        let c = &self.db.settings.ai;
        Ask { key: format!("c:{}", f.key()), title: f.line(), rules: self.ai_fill(&c.rules, f), text: self.ai_fill(&c.song, f), web: true }
    }

    fn ask_prompt(&self, id: u64) -> Result<Ask, String> {
        let c = &self.db.settings.ai;
        let p = c.prompts.iter().find(|p| p.id == id).ok_or(t!("ce prompt n'existe plus"))?;
        if p.text.trim().is_empty() {
            return Err(t!("ce prompt est vide").into());
        }
        let f = self.ai_song_now();
        let rules = if p.rules { self.ai_fill(&c.rules, &f) } else { String::new() };
        Ok(Ask { key: format!("p:{id}"), title: p.name.trim().into(), rules, text: self.ai_fill(&p.text, &f), web: p.web })
    }

    fn ask_question(&self, q: &str, web: bool) -> Ask {
        let f = self.ai_song_now();
        let text = self.ai_fill(q, &f);
        let title = text.lines().next().unwrap_or("").chars().take(90).collect();
        Ask { key: "q:".into(), title, rules: self.ai_fill(&self.db.settings.ai.rules, &f), text, web }
    }

    /// La même demande, avec les consignes d'aujourd'hui. Un prompt reprend la date du jour.
    fn ask_again(&self, a: &Answer) -> Ask {
        let prompt = a.key.strip_prefix("p:").and_then(|id| self.ask_prompt(id.parse().ok()?).ok());
        prompt.unwrap_or_else(|| Ask { key: a.key.clone(), title: a.title.clone(), rules: self.ai_fill(&self.db.settings.ai.rules, &Facts::default()), text: a.asked.clone(), web: a.web.unwrap_or(a.key.starts_with("c:") || !a.sources.is_empty() || !a.queries.is_empty()) })
    }

    pub fn ai_prompt(&mut self, id: u64, name: &str, by_hand: bool, show: bool) {
        match self.ask_prompt(id) {
            Ok(ask) => self.ai_start(ask, by_hand, show),
            Err(why) => self.ai_failed(name, &why),
        }
    }

    /// Demandes de RT Link : la recherche se fait ici, avec la clé de RT One, et reste dans l'historique.
    pub fn ai_asks(&mut self, asks: Vec<AiAsk>) {
        for a in asks {
            let _ = a.done.send(match a.op {
                AiOp::List(rev) => serde_json::to_value(self.ai.listing(&self.db.settings.ai, rev)).map_err(|e| (500, e.to_string())),
                AiOp::Look(id) => self.ai_progress(id),
                AiOp::Wish(w) => self.ai_wish(w, &a.who).map_err(|e| (409, e)).and_then(|id| self.ai_progress(id)),
            });
        }
    }

    fn ai_progress(&self, id: u64) -> Result<serde_json::Value, (u16, String)> {
        let p: Progress = self.ai.progress(id).ok_or((404, t!("Cette recherche n'est plus dans l'historique de RT One").to_string()))?;
        serde_json::to_value(p).map_err(|e| (500, e.to_string()))
    }

    /// Lance ce que RT Link demande, ou reprend une fiche récente. Rend son numéro.
    fn ai_wish(&mut self, w: Wish, who: &str) -> Result<u64, String> {
        let song = match &w {
            Wish::Song { id, title } => Some(self.ai_facts(*id, &title.chars().take(300).collect::<String>())),
            Wish::Air => Some(self.ai_song_now()),
            Wish::Next => Some(self.ai_song_next()),
            _ => None,
        };
        let ask = match (w, song) {
            (_, Some(f)) if f.line().is_empty() => return Err(t!("aucune chanson à chercher").into()),
            (_, Some(f)) => {
                let ask = self.ask_song(&f);
                if let Some(id) = self.ai.recent(&ask.key, self.db.settings.ai.reuse_days) {
                    return Ok(id);
                }
                ask
            }
            (Wish::Prompt { id }, _) => self.ask_prompt(id)?,
            (Wish::Question { text, web }, _) if !text.trim().is_empty() => self.ask_question(&text.trim().chars().take(5000).collect::<String>(), web),
            (Wish::Again { id }, _) => self.ask_again(self.ai.answer(id).ok_or(t!("Cette recherche n'est plus dans l'historique de RT One"))?),
            _ => return Err(t!("la question est vide").into()),
        };
        let title = ask.title.clone();
        let id = self.ai.start(&self.db.settings.ai, ask, false, who)?;
        crate::logger::log("INFO", &format!("Recherche IA « {title} » demandée à distance par {who}"));
        self.status = tf!("Recherche IA demandée par {who} (RT Link) : {title}");
        Ok(id)
    }

    /// Recherche demandée par une action.
    pub fn ai_action(&mut self, what: crate::command::AiWhat, id: u64, name: &str, show: bool) {
        use crate::command::AiWhat;
        match what {
            AiWhat::Air => self.ai_song(self.ai_song_now(), false, false, show),
            AiWhat::Next => self.ai_song(self.ai_song_next(), false, false, show),
            AiWhat::Prompt => self.ai_prompt(id, name, false, show),
        }
    }

    pub fn ai_tick(&mut self) {
        for d in self.ai.poll() {
            match d {
                Done::Ready { id, title, show } => {
                    self.status = tf!("Recherche IA terminée : {}", title);
                    // Une autre réponse en cours de lecture reste à l'écran : le menu IA signale la nouvelle.
                    if show && !self.ai.ui.open {
                        self.ai_open(id, true);
                    }
                }
                Done::Failed { title, why, tell: true } => self.ai_failed(&title, &why),
                Done::Failed { title, why, .. } => self.status = tf!("Recherche IA « {title} » impossible : {why}"),
            }
        }
    }

    /// Menu « IA » de la barre du haut.
    pub fn ai_menu(&mut self, ui: &mut Ui) {
        let (n, busy) = (self.ai.unseen(), !self.ai.jobs.is_empty());
        let label = match (n, busy) {
            (_, true) => tf!("IA ..."),
            (0, _) => t!("IA").to_string(),
            _ => tf!("IA ({n})"),
        };
        let ink = if n > 0 || busy { ACCENT_TEXT() } else { SOFT() };
        ui.menu_button(RichText::new(format!("{G_AI} {label}")).font(reg(12.5)).color(ink), |ui| {
            ui.set_min_width(270.0);
            let ready = self.db.settings.ai.ready();
            if !ready {
                note(ui, t!("Choisissez d'abord un service et collez sa clé."));
            }
            let (now, next) = (self.ai_song_now(), self.ai_song_next());
            for (label, f) in [(t!("Chanson à l'antenne"), now), (t!("Chanson suivante"), next)] {
                let b = ui.add_enabled(ready && !f.line().is_empty(), egui::Button::new(label));
                if b.on_hover_text(f.line()).clicked() {
                    self.ai_song(f, false, true, true);
                    ui.close_menu();
                }
            }
            ui.separator();
            let mut run = None;
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for p in &self.db.settings.ai.prompts {
                    if ui.add_enabled(ready && !p.text.trim().is_empty(), egui::Button::new(&p.name)).clicked() {
                        run = Some((p.id, p.name.clone()));
                    }
                }
            });
            if self.db.settings.ai.prompts.is_empty() {
                note(ui, t!("Aucun prompt personnalisé."));
            }
            if let Some((id, name)) = run {
                self.ai_prompt(id, &name, true, true);
                ui.close_menu();
            }
            ui.separator();
            let past = ui.button(if n > 0 { tf!("Historique ({n} nouvelle(s))") } else { t!("Historique").into() }).on_hover_text(t!("Toutes les recherches déjà faites, ici et depuis RT Link")).clicked();
            let ask = ui.button(t!("Question libre...")).clicked();
            if past || ask {
                let last = self.ai.answers().find(|a| !a.seen).or(self.ai.answers().next()).map(|a| a.id);
                let st = &mut self.ai.ui;
                (st.open, st.quiet, st.focus, st.sel) = (true, false, ask, if n > 0 { last } else { st.sel.or(last) });
                ui.close_menu();
            }
            if ui.button(t!("Prompts personnalisés...")).clicked() {
                self.open_config(CfgPage::AiPrompts);
                ui.close_menu();
            }
            if ui.button(t!("Réglages de l'IA...")).clicked() {
                self.open_config(CfgPage::Ai);
                ui.close_menu();
            }
        });
    }

    pub fn ai_window(&mut self, ctx: &egui::Context) {
        if !self.ai.ui.open {
            return;
        }
        let mut open = true;
        let mut st = std::mem::take(&mut self.ai.ui);
        let quiet = st.quiet;
        let ready = self.db.settings.ai.ready();
        // Ce que l'on fait une fois la fenêtre dessinée.
        let (mut again, mut gone, mut send, mut setup) = (None::<Answer>, None, false, false);
        let mut status = None;
        dialog(t!("Recherches IA"), vec2(960.0, 660.0)).id(egui::Id::new("ai_win")).resizable(vec2(720.0, 420.0)).standalone().quiet(quiet).open(&mut open).show(ctx, |ui| {
            let foot = 62.0;
            let (h, full) = (ui.available_height() - foot, ui.available_width());
            let side = 250.0;
            ui.horizontal_top(|ui| {
                ui.set_height(h);
                ui.spacing_mut().item_spacing.x = 14.0;
                ui.vertical(|ui| {
                    ui.set_width(side);
                    ui.spacing_mut().item_spacing.y = 4.0;
                    heading(ui, t!("Historique"));
                    egui::ScrollArea::vertical().id_salt("ai_list").auto_shrink([false, false]).show(ui, |ui| {
                        let w = side - 14.0;
                        for j in self.ai.jobs.iter().rev() {
                            let sub = if j.who.is_empty() { t!("Recherche en cours...").to_string() } else { tf!("En cours  ·  {} (RT Link)", j.who) };
                            if row(ui, w, st.sel == Some(j.id), &j.ask.title, &sub, true) {
                                st.sel = Some(j.id);
                            }
                        }
                        for a in self.ai.answers() {
                            if row(ui, w, st.sel == Some(a.id), &a.title, &a.entry().sub(), !a.seen) {
                                st.sel = Some(a.id);
                            }
                        }
                        if self.ai.jobs.is_empty() && self.ai.answers().next().is_none() {
                            note(ui, t!("Aucune réponse pour l'instant."));
                        }
                    });
                });
                ui.vertical(|ui| {
                    let w = full - side - 14.0;
                    ui.set_width(w);
                    if let Some(e) = &st.error {
                        ui.add(egui::Label::new(RichText::new(format!("{G_WARNING}  {e}")).font(bold(12.5)).color(BAD())).wrap());
                    }
                    if !ready {
                        note(ui, t!("Choisissez d'abord un service et collez sa clé."));
                        setup = btn(ui, Look::Primary, t!("Réglages de l'IA..."), vec2(0.0, 32.0), true).clicked();
                    }
                    if let Some(j) = self.ai.jobs.iter().find(|j| Some(j.id) == st.sel) {
                        ui.add(egui::Label::new(RichText::new(&j.ask.title).font(bold(17.0)).color(TEXT())).wrap());
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            ui.add(egui::Spinner::new().size(18.0).color(ACCENT_TEXT()));
                            ui.label(RichText::new(tf!("Recherche et vérification des sources... {} s", j.since.elapsed().as_secs())).font(reg(13.0)).color(SOFT()));
                        });
                        note(ui, t!("Une à deux minutes en général. Vous pouvez fermer cette fenêtre : la réponse sera gardée."));
                        ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
                        return;
                    }
                    let Some(a) = st.sel.and_then(|id| self.ai.answer(id)).cloned() else { return };
                    self.ai.mark_seen(a.id);
                    match crate::ai_view::show(ui, w, &a, ready, true) {
                        Some(Click::Again) => again = Some(a),
                        Some(Click::Remove) => gone = Some(a.id),
                        Some(Click::Said(s)) => status = Some(s),
                        None => {}
                    }
                });
            });
            ui.separator();
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let r = field(ui, &mut st.question, full - 330.0, t!("Question libre, avec ou sans balises : {{artiste}}, {{titre}}..."), false);
                if std::mem::take(&mut st.focus) {
                    r.request_focus();
                }
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                ui.allocate_ui(vec2(190.0, 28.0), |ui| check(ui, &mut st.web, t!("Chercher sur le web")));
                let ok = ready && !st.question.trim().is_empty();
                right(ui, |ui| send = (btn(ui, Look::Primary, t!("Envoyer"), vec2(110.0, 32.0), ok).clicked() || enter) && ok);
            });
        });
        st.open = open;
        self.ai.ui = st;
        if let Some(s) = status {
            self.status = s;
        }
        if let Some(id) = gone {
            self.ai.remove(id);
            let last = self.ai.answers().next().map(|a| a.id);
            self.ai.ui.sel = last;
        }
        if setup {
            self.open_config(CfgPage::Ai);
        }
        if send {
            let q = std::mem::take(&mut self.ai.ui.question);
            let ask = self.ask_question(&q, self.ai.ui.web);
            self.ai_start(ask, true, true);
        }
        if let Some(a) = again {
            let ask = self.ask_again(&a);
            self.ai_start(ask, true, true);
        }
    }

    // ------------------------------------------------------------ Configuration
    pub(crate) fn ai_page(&mut self, ui: &mut Ui, w: f32) {
        heading(ui, t!("Service utilisé"));
        hint(ui, t!("Les recherches passent par votre propre compte chez l'un de ces services, qui vous les facture. RT One envoie seulement le texte de la demande : ni vos fichiers, ni votre base."));
        let all = Provider::ALL.map(|p| (p, p.label()));
        segmented(ui, &all, &mut self.db.settings.ai.provider, w.min(460.0), 3);
        let p = self.db.settings.ai.provider;
        form(ui, &tf!("Clé {} (API)", p.label()), |ui| {
            ui.horizontal(|ui| {
                field(ui, &mut self.db.settings.ai.account_mut(p).key, (w - 170.0).min(460.0), t!("Collez la clé ici"), true);
                if push(ui, t!("Obtenir une clé")) {
                    open_link(ui, p.key_page());
                }
            });
        });
        hint(ui, t!("Un abonnement Claude Pro, Gemini Advanced ou ChatGPT Plus ne suffit pas : la clé dépend d'un compte développeur, payé à l'usage. Elle est gardée chiffrée sur ce PC."));
        if p == Provider::Gemini {
            hint(ui, t!("Chez Google, la recherche web demande un compte avec facturation activée."));
        }
        let key = self.db.settings.ai.account(p).key.trim().to_string();
        // Une clé se colle d'un coup ; en cours de frappe, on attend qu'elle ait une longueur plausible.
        if key.len() >= 20 || !self.db.settings.ai.account(p).model.is_empty() {
            let mut again = false;
            let f = if self.screenshot.is_some() { self.ai.models(p, "exemple", false).clone() } else { self.ai.models(p, &key, false).clone() };
            form(ui, t!("Modèle"), |ui| {
                ui.horizontal(|ui| {
                    let acc = self.db.settings.ai.account_mut(p);
                    let tip = |id: &str| ai::guess(p, id).map(|c| tf!("  ·  environ {} par fiche", money(c))).unwrap_or_default();
                    let auto = match ai::best(p, &f.list) {
                        Some(m) => tf!("Conseillé : {}{}", m.name, tip(&m.id)),
                        None => t!("Conseillé (choisi à la première recherche)").into(),
                    };
                    let shown = if acc.model.is_empty() { auto.clone() } else { f.list.iter().find(|m| m.id == acc.model).map_or(acc.model.clone(), |m| format!("{}{}", m.name, tip(&m.id))) };
                    egui::ComboBox::from_id_salt("ai_model").selected_text(shown).width((w - 170.0).min(460.0)).height(300.0).truncate().show_ui(ui, |ui| {
                        ui.selectable_value(&mut acc.model, String::new(), auto);
                        for m in &f.list {
                            ui.selectable_value(&mut acc.model, m.id.clone(), format!("{}{}", m.name, tip(&m.id))).on_hover_text(&m.id);
                        }
                    });
                    again = btn(ui, Look::Neutral, &tf!("{G_REFRESH}  Actualiser"), vec2(0.0, 28.0), !f.busy).clicked();
                });
            });
            if again {
                self.ai.models(p, &key, true);
            }
            match (&f.error, f.busy, f.list.len()) {
                (Some(e), ..) => drop(ui.add(egui::Label::new(RichText::new(tf!("Liste des modèles indisponible : {e}")).font(bold(12.0)).color(BAD())).wrap())),
                (_, true, _) => small_label(ui, t!("Recherche des modèles disponibles...")),
                (_, _, n) => drop(ui.label(RichText::new(tf!("{G_CHECK}  Clé acceptée, {n} modèle(s) disponible(s)")).font(reg(12.0)).color(OK()))),
            }
            hint(ui, t!("Le modèle conseillé est le plus récent de la gamme intermédiaire : le meilleur rapport entre coût et résultat pour vérifier des faits. Il suit tout seul les nouvelles versions. Les prix sont des estimations."));
        }
        ui.separator();
        heading(ui, t!("Dépenses"));
        let today = self.ai.today();
        let c = &mut self.db.settings.ai;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 24.0;
            form(ui, t!("Recherches par jour, au plus"), |ui| ui.add(egui::DragValue::new(&mut c.per_day).range(0..=1000).custom_formatter(|v, _| if v < 1.0 { t!("Sans limite").into() } else { format!("{v}") })));
            form(ui, t!("Reprendre une fiche de chanson de moins de"), |ui| ui.add(egui::DragValue::new(&mut c.reuse_days).range(0..=365).suffix(t!(" jour(s)"))));
        });
        note(ui, &tf!("{today} recherche(s) aujourd'hui. Une fiche reprise ne coûte rien ; « Chercher de nouveau » en refait une."));
        ui.separator();
        ui.horizontal(|ui| {
            heading(ui, t!("Consignes"));
            right(ui, |ui| {
                if btn(ui, Look::Ghost, t!("Remettre par défaut"), vec2(0.0, 26.0), c.rules != ai::RULES).clicked() {
                    c.rules = ai::RULES.into();
                }
            });
        });
        hint(ui, t!("Données à chaque recherche, avant la demande."));
        prompt_field(ui, &mut c.rules, 14, w, &[]);
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            heading(ui, t!("Demande pour une chanson"));
            right(ui, |ui| {
                if btn(ui, Look::Ghost, t!("Remettre par défaut"), vec2(0.0, 26.0), c.song != ai::SONG).clicked() {
                    c.song = ai::SONG.into();
                }
            });
        });
        hint(ui, t!("Une ligne dont la balise est vide (album inconnu, par exemple) n'est pas envoyée."));
        prompt_field(ui, &mut c.song, 8, w, &ai::TAGS);
        let (ready, f) = (c.ready(), self.ai_song_now());
        if btn(ui, Look::Neutral, &tf!("{G_AI}  Essayer avec la chanson à l'antenne"), vec2(0.0, 32.0), ready && !f.line().is_empty()).on_hover_text(f.line()).clicked() {
            self.ai_song(f, true, true, true);
        }
    }

    pub(crate) fn ai_prompts_page(&mut self, ui: &mut Ui, w: f32) {
        heading(ui, t!("Prompts personnalisés"));
        hint(ui, t!("Des demandes toutes prêtes sur n'importe quel sujet : agenda culturel, météo, actualité locale... Elles se lancent par le menu « IA » du haut, ou par une action dans une playlist."));
        let mut c = std::mem::take(&mut self.db.settings.ai);
        form(ui, t!("Votre ville ou région : balise {{ville}}"), |ui| field(ui, &mut c.city, 300.0, t!("Ex : Namur et sa province"), false));
        ui.add_space(4.0);
        let (mut run, mut copy, mut gone) = (None, None, None);
        let ready = c.ready();
        for p in c.prompts.iter_mut() {
            let open = self.ai.ui.prompt == Some(p.id);
            let name = if p.name.trim().is_empty() { t!("Sans nom").to_string() } else { p.name.clone() };
            let sub = p.text.lines().next().unwrap_or("").to_string();
            if crate::widgets::list_row(ui, ui.id().with(("ai_p", p.id)), open, Some((G_AI, ACCENT_TEXT())), ("", &name), &sub, "").clicked() {
                self.ai.ui.prompt = (!open).then_some(p.id);
            }
            if !open {
                continue;
            }
            ui.push_id(p.id, |ui| {
                form(ui, t!("Nom"), |ui| field(ui, &mut p.name, w, t!("Ex : Agenda culturel"), false));
                form(ui, t!("Demande"), |ui| prompt_field(ui, &mut p.text, 9, w, &ai::TAGS));
                if ai::needs_song(&p.text) {
                    hint(ui, t!("Les balises de chanson prennent celle qui passe à l'antenne."));
                }
                check(ui, &mut p.web, t!("Chercher sur le web"));
                check(ui, &mut p.rules, t!("Ajouter les consignes de la page Intelligence artificielle"));
                ui.horizontal(|ui| {
                    if btn(ui, Look::Primary, &tf!("{G_PLAY}  Lancer maintenant"), vec2(0.0, 32.0), ready && !p.text.trim().is_empty()).clicked() {
                        run = Some((p.id, p.name.clone()));
                    }
                    if btn(ui, Look::Neutral, &tf!("{G_COPY}  Dupliquer"), vec2(0.0, 32.0), true).clicked() {
                        copy = Some(p.id);
                    }
                    if btn(ui, Look::Danger, &tf!("{G_TRASH}  Supprimer"), vec2(0.0, 32.0), true).clicked() {
                        gone = Some(p.id);
                    }
                });
                ui.separator();
            });
        }
        if let Some(mut p) = copy.and_then(|id| c.prompts.iter().find(|p| p.id == id)).cloned() {
            p.id = self.db.new_id();
            p.name = tf!("{} (copie)", p.name);
            self.ai.ui.prompt = Some(p.id);
            c.prompts.push(p);
        }
        c.prompts.retain(|p| Some(p.id) != gone);
        let half = (w - 8.0) / 2.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let new = btn(ui, Look::Neutral, &format!("+  {}", t!("Nouveau prompt")), vec2(half, 34.0), true).clicked();
            let agenda = btn(ui, Look::Neutral, &format!("+  {}", t!("Exemple : agenda culturel")), vec2(half, 34.0), true).clicked();
            if new || agenda {
                let id = self.db.new_id();
                let (name, text) = if agenda { (t!("Agenda culturel").into(), ai::AGENDA.into()) } else { (tf!("Prompt {}", c.prompts.len() + 1), String::new()) };
                c.prompts.push(AiPrompt { id, name, text, ..Default::default() });
                self.ai.ui.prompt = Some(id);
            }
        });
        if !ready {
            note(ui, t!("Choisissez d'abord un service et collez sa clé, dans la page Intelligence artificielle."));
        }
        self.db.settings.ai = c;
        if let Some((id, name)) = run {
            self.ai_prompt(id, &name, true, true);
        }
    }

    /// Données d'exemple pour les captures d'écran.
    pub fn sample_ai(&mut self, name: &str) {
        let c: &mut AiCfg = &mut self.db.settings.ai;
        c.claude.key = "exemple-de-cle-pour-la-capture".into();
        c.city = "Namur".into();
        c.prompts = vec![AiPrompt { id: 900, name: "Agenda culturel".into(), text: ai::AGENDA.into(), ..Default::default() }, AiPrompt { id: 901, name: "Brève insolite".into(), text: "Trouve une nouvelle insolite et vérifiée d'aujourd'hui.".into(), ..Default::default() }];
        self.ai.sample_models(Provider::Claude, "exemple", &["claude-opus-5-6", "claude-sonnet-5-6", "claude-haiku-5-5"]);
        let text = "## Exemple de fiche\n\nTexte **fictif** qui montre la *mise en page* d'une réponse, avec une phrase assez longue pour passer à la ligne dans la fenêtre des recherches.\n\n## Classements\n\n- **Belgique** : place d'exemple (Ultratop)\n- **France** : place d'exemple (SNEP), avec une seconde ligne pour voir comment la liste se replie quand le texte est long\n\n## Actualité\n\nAucune source fiable trouvée pour une tournée.";
        for (id, title, seen) in [(1, "Artiste C - Chanson déjà lue", true), (2, "Agenda culturel", false), (3, "Artiste A - Chanson d'exemple", true)] {
            self.ai.push(Answer { id, key: "c:x".into(), title: title.into(), at: 1_798_000_000 + id as i64 * 5000, by: "claude-sonnet-5-6".into(), text: text.into(), sources: vec![("Exemple - Wikipédia".into(), "https://fr.wikipedia.org/".into()), ("ultratop.be".into(), "https://www.ultratop.be/".into())], cost: Some(0.13), seen, who: if id == 3 { "Zoé".into() } else { String::new() }, ..Default::default() });
        }
        match name {
            "ai" => (self.ai.ui.open, self.ai.ui.sel) = (true, Some(3)),
            "aicfg" => self.open_config(CfgPage::Ai),
            _ => {
                self.ai.ui.prompt = Some(900);
                self.open_config(CfgPage::AiPrompts);
            }
        }
    }
}
