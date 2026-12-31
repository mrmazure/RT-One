//! Écran principal : barre du haut, bandeau d'antenne, transport, navigation, playlist et colonne d'infos.

use egui::scroll_area::ScrollBarVisibility;
use crate::i18n::tr;
use crate::app::*;
use crate::engine::{self, Mode};
use crate::model::*;
use crate::lock::{padlock, Can, Key};
use crate::theme::*;
use crate::widgets::{self, col_widths, compact_menu, draw_glyph, glyph, header_row, kind_icon, list_row, menu_row, meter, tile, tinted, Cell, Icon, Tile, ROW_H};
use crate::windows::{vst_status, CfgPage, CriticalToggle};
use chrono::{Datelike, Local, Timelike};
use egui::{pos2, vec2, Align2, Color32, Rect, RichText, Sense, Stroke, Ui};

/// En dessous de cette largeur, la navigation se réduit à ses icônes et le transport prend deux rangées.
const WIDE: f32 = 1380.0;

const JOURS: [&str; 7] = [k!("lundi"), k!("mardi"), k!("mercredi"), k!("jeudi"), k!("vendredi"), k!("samedi"), k!("dimanche")];
const MOIS: [&str; 12] = [k!("janvier"), k!("février"), k!("mars"), k!("avril"), k!("mai"), k!("juin"), k!("juillet"), k!("août"), k!("septembre"), k!("octobre"), k!("novembre"), k!("décembre")];

fn long_date(n: chrono::DateTime<Local>) -> String {
    let (jour, d, mois, y) = (tr(JOURS[n.weekday().num_days_from_monday() as usize]), n.day(), tr(MOIS[n.month0() as usize]), n.year());
    tf!("{jour} {d} {mois} {y}")
}

fn app_logo(ui: &mut Ui, size: f32) {
    let ctx = ui.ctx().clone();
    let id = egui::Id::new("rt_one_top_logo");
    // L'image se charge hors de `data_mut` : les deux prennent le même verrou, et RT One se figerait.
    let cached = ctx.data(|d| d.get_temp::<Option<egui::TextureHandle>>(id));
    let tex = cached.unwrap_or_else(|| {
        let loaded = eframe::icon_data::from_png_bytes(include_bytes!("../assets/logo_top.png")).ok().map(|icon| {
            let img = egui::ColorImage::from_rgba_unmultiplied([icon.width as usize, icon.height as usize], &icon.rgba);
            ctx.load_texture("rt_one_logo_tex", img, egui::TextureOptions::LINEAR)
        });
        ctx.data_mut(|d| d.insert_temp(id, loaded.clone()));
        loaded
    });
    if let Some(tex) = tex {
        let rounding = egui::Rounding::same(size * (109.0 / 474.0));
        let resp = ui.add(egui::Image::new(&tex).fit_to_exact_size(vec2(size, size)).rounding(rounding));
        ui.painter().rect_stroke(
            resp.rect.shrink(0.5),
            rounding,
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 110)),
        );
    } else {
        ui.label(RichText::new(G_BROADCAST).font(reg(16.0)).color(ACCENT_TEXT()));
    }
}

fn bar(name: &'static str) -> egui::Frame {
    let _ = name;
    egui::Frame::none().fill(PANEL()).inner_margin(egui::Margin::symmetric(16.0, 0.0))
}

/// Résultat de l'onglet Recherche.
pub struct Found {
    key: (String, bool),
    at: std::time::Instant,
    songs: Vec<(u64, String, String, f64)>,
    jingles: Vec<Jingle>,
    files: Vec<(String, String)>,
}

/// Réduit ou rouvre la colonne de droite : tout en bas, à la hauteur du bouton de la barre latérale.
fn fold_right(ui: &mut Ui, shut: bool) -> bool {
    let area = ui.max_rect();
    let r = area.with_min_y(area.bottom() - 30.0);
    let tip = if shut { t!("Afficher À suivre, Histoire et Recherche") } else { t!("Réduire cette colonne pour agrandir la playlist") };
    let resp = ui.interact(r, ui.id().with("fold_right"), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, tip));
    let (p, fg) = (ui.painter(), if resp.hovered() { TEXT() } else { MUTED() });
    if resp.hovered() {
        p.rect_filled(r, 7.0, CARD());
    }
    if shut {
        p.text(r.center(), Align2::CENTER_CENTER, G_LEFT, icons(16.0), fg);
    } else {
        p.text(pos2(r.right() - 16.0, r.center().y), Align2::CENTER_CENTER, G_RIGHT, icons(16.0), fg);
        p.text(pos2(r.right() - 32.0, r.center().y), Align2::RIGHT_CENTER, t!("Réduire"), reg(12.0), fg);
    }
    resp.on_hover_text(tip).clicked()
}

impl App {
    pub fn draw(&mut self, ctx: &egui::Context) {
        self.top_bar(ctx);
        self.status_bar(ctx);
        self.on_air(ctx);
        self.controls(ctx);
        let wide = ctx.screen_rect().width() >= WIDE;
        self.nav(ctx, wide && !self.db.settings.nav_collapsed, wide);
        if self.view == View::Antenne && self.db.settings.info_collapsed {
            egui::SidePanel::right("infos_small")
                .exact_width(38.0)
                .resizable(false)
                .show_separator_line(false)
                .frame(egui::Frame::none().fill(PANEL()).inner_margin(egui::Margin::symmetric(6.0, 12.0)))
                .show(ctx, |ui| {
                    if fold_right(ui, true) {
                        self.db.settings.info_collapsed = false;
                    }
                    // Le micro distant reste signalé.
                    if let Some(user) = &self.live_user {
                        let talking = self.engine.live_talk;
                        let (r, resp) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::hover());
                        if talking {
                            ui.painter().rect_filled(r, 6.0, BAD());
                        }
                        draw_glyph(ui.painter(), r, (glyph(Icon::Antenna), if talking { Color32::WHITE } else { OK() }), 16.0);
                        resp.on_hover_text(if talking { tf!("● EN DIRECT — {user} PARLE") } else { tf!("● RT Link connecté : {user}") });
                    }
                });
        } else if self.view == View::Antenne {
            egui::SidePanel::right("infos")
                .exact_width(if wide { 400.0 } else { 330.0 })
                .resizable(false)
                .show_separator_line(false)
                .frame(egui::Frame::none().fill(PANEL()).inner_margin(egui::Margin::same(12.0)))
                .show(ctx, |ui| {
                    if fold_right(ui, false) {
                        self.db.settings.info_collapsed = true;
                    }
                    let area = ui.max_rect();
                    ui.allocate_new_ui(egui::UiBuilder::new().id_salt("infos_body").max_rect(area.with_max_y(area.bottom() - 34.0)), |ui| self.info_column(ui));
                });
        }
        let margin = egui::Margin { left: 16.0, right: 12.0, top: 12.0, bottom: 6.0 };
        // La vue reste lisible : chacune grise elle-même ce qui n'est pas permis (voir `lock.rs`).
        let locked = |ui: &mut Ui, can: Can| {
            if can == Can::ALL {
                return;
            }
            let mark = |k: Key| if k.0 { G_CHECK } else { padlock() };
            let msg = tf!(
                "{}  Verrouillage actif — Ajouter {}  ·  Éditer {}  ·  Supprimer {}  (Configuration > Verrouillage)",
                padlock(),
                mark(can.add),
                mark(can.edit),
                mark(can.delete)
            );
            egui::Frame::none()
                .fill(WARN().gamma_multiply(0.14))
                .stroke(Stroke::new(1.0_f32, WARN()))
                .rounding(6.0)
                .inner_margin(egui::Margin::symmetric(10.0, 5.0))
                .show(ui, |ui| {
                    ui.label(RichText::new(msg).font(bold(12.0)).color(WARN()));
                });
            ui.add_space(4.0);
        };
        egui::CentralPanel::default().frame(egui::Frame::none().fill(BG()).inner_margin(margin)).show(ctx, |ui| match self.view {
            View::Antenne => {
                self.playlist_header(ui);
                ui.add_space(4.0);
                self.playlist_grid(ui);
            }
            View::Songs => {
                locked(ui, self.can(|l| l.songs));
                self.library_view(ui)
            }
            View::Jingles => {
                locked(ui, self.can(|l| l.jingles));
                self.jingles_view(ui)
            }
            View::Streams => {
                locked(ui, self.can(|l| l.streams));
                self.streams_view(ui)
            }
            View::Playlists => {
                locked(ui, self.can(|l| l.playlists));
                self.playlist_editor_view(ui)
            }
            View::Spots => {
                locked(ui, self.can(|l| l.ads));
                self.spots_view(ui)
            }
            View::News => {
                locked(ui, self.can(|l| l.news));
                self.news_view(ui)
            }
            View::Events => {
                locked(ui, self.can(|l| l.events));
                self.events_view(ui)
            }
            View::ScheduledRec => {
                locked(ui, self.can(|l| l.recordings));
                self.scheduled_rec_view(ui)
            }
            View::Downloads => {
                locked(ui, self.can(|l| l.recordings));
                self.downloads_view(ui)
            }
            View::Config => self.config_view(ui),
        });
    }

    // ------------------------------------------------------------ barre du haut
    fn top_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("top").exact_height(56.0).show_separator_line(false).frame(bar("top")).show(ctx, |ui| {
            let full = ui.max_rect();
            // Fenêtre étroite : le nom du bouton passe dans l'info-bulle, le menu reste entier.
            let wide = full.width() >= 1200.0;
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                app_logo(ui, 36.0);
                ui.add_space(4.0);
                ui.label(RichText::new("RT").font(bold(14.5)).color(TEXT()));
                ui.label(RichText::new("One").font(reg(14.5)).color(ACCENT_TEXT()));
                ui.add_space(14.0);
                self.menus(ui);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let h = vec2(0.0, 34.0);
                    if btn(ui, Look::Neutral, G_GEAR, vec2(36.0, 34.0), true).on_hover_text(t!("Configuration")).clicked() {
                        self.show(View::Config);
                    }
                    let label = if wide { tf!("{G_CARTS}  Cartoucheur") } else { G_CARTS.to_string() };
                    if btn(ui, Look::Neutral, &label, h, true).on_hover_text(t!("Cartoucheur")).clicked() {
                        self.toggle_carts();
                    }
                    let chat_label = if self.chat_unread > 0 {
                        if wide { tf!("Chat ({})", self.chat_unread) } else { format!("{}", self.chat_unread) }
                    } else if wide {
                        t!("Chat").to_string()
                    } else {
                        "✉".to_string()
                    };
                    let chat_look = if self.chat_unread > 0 { Look::Primary } else { Look::Neutral };
                    if btn(ui, chat_look, &chat_label, h, true).on_hover_text(t!("Chat studio RT One / RT Link")).clicked() {
                        self.chat_open = !self.chat_open;
                        if self.chat_open {
                            self.chat_unread = 0;
                        }
                    }
                });
            });
            ui.painter().line_segment([pos2(0.0, full.bottom()), pos2(full.right() + 16.0, full.bottom())], Stroke::new(1.0_f32, LINE()));
        });
    }

    fn menus(&mut self, ui: &mut Ui) {
        let name = |s: &str| RichText::new(s).font(reg(12.5)).color(SOFT());
        egui::menu::bar(ui, |ui| {
            ui.spacing_mut().button_padding = vec2(9.0, 6.0);
            ui.menu_button(name(t!("Studio")), |ui| {
                ui.set_min_width(230.0);
                let bak_running = self.backup.running();
                let bak_label = if bak_running { t!("Sauvegarde en cours...") } else { t!("Backup complet maintenant") };
                if ui.add_enabled(!bak_running, egui::Button::new(bak_label)).clicked() {
                    self.backup_manual = true;
                    self.start_backup();
                    self.status = t!("Backup complet en cours...").into();
                    ui.close_menu();
                }
                if ui.button(t!("Configuration...")).clicked() {
                    self.show(View::Config);
                    ui.close_menu();
                }
                ui.separator();
                if ui.button(t!("Quitter")).clicked() {
                    self.save();
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.menu_button(name(t!("Actions")), |ui| {
                ui.set_min_width(230.0);
                let mut run = None;
                egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                    for s in &self.db.settings.action_sets {
                        if ui.add_enabled(!s.list.is_empty(), egui::Button::new(&s.name)).clicked() {
                            run = Some(s.id);
                        }
                    }
                });
                if self.db.settings.action_sets.is_empty() {
                    note(ui, t!("Aucune action enregistrée."));
                }
                ui.separator();
                if ui.button(t!("Préparer des actions...")).clicked() {
                    self.open_config(CfgPage::Actions);
                    ui.close_menu();
                }
                if let Some(id) = run {
                    self.run_set(id);
                    ui.close_menu();
                }
            });
            self.ai_menu(ui);
        });
    }

    // ------------------------------------------------------------ barre d'état
    fn status_bar(&mut self, ctx: &egui::Context) {
        self.load.tick();
        egui::TopBottomPanel::bottom("status").exact_height(30.0).show_separator_line(false).frame(bar("status")).show(ctx, |ui| {
            ui.horizontal_centered(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    let enc = self.encoders_connected();
                    let enc_bad = !self.encoders_failed().is_empty();
                    let enc_silent = self.encoders.iter().any(|e| e.as_ref().is_some_and(|r| r.signal.is_silent()));
                    let log_silent = self.logger.as_ref().is_some_and(|l| l.signal.is_silent());
                    let audio = self.audio.available() && self.audio.error.is_none();
                    // Ordinateur entier, à droite et de largeur fixe : le reste de la ligne ne bouge pas.
                    let ram = self.load.ram.map(|(used, total)| {
                        let go = |b: u64| fmt_dec1(b as f64 / (1u64 << 30) as f64);
                        tf!("Mémoire utilisée : {} Go sur {} Go", go(used), go(total))
                    });
                    for (label, v, high, tip) in [
                        ("RAM", self.load.ram_percent(), 80.0, ram.as_deref().unwrap_or_default()),
                        ("CPU", self.load.cpu, 75.0, t!("Processeur : utilisation de tout l'ordinateur, relevée toutes les 2 secondes")),
                    ] {
                        let c = match v {
                            Some(v) if v >= 90.0 => BAD(),
                            Some(v) if v >= high => CAUTION(),
                            _ => SOFT(),
                        };
                        let value = v.map_or("  — %".into(), |v| format!("{v:>3.0} %"));
                        ui.label(RichText::new(value).font(mono(11.0)).color(c)).on_hover_text(tip);
                        ui.label(RichText::new(label).font(reg(11.0)).color(MUTED())).on_hover_text(tip);
                        ui.add_space(10.0);
                    }
                    for (label, value, c) in [
                        (t!("En file"), self.db.queue.len().to_string(), SOFT()),
                        (t!("Base"), tf!("{} chansons", self.db.songs.len()), SOFT()),
                        (
                            t!("Pige"),
                            if self.logger.is_none() {
                                t!("Non active").to_string()
                            } else if log_silent {
                                t!("⚠ Aucun signal").to_string()
                            } else {
                                t!("Enregistrement").into()
                            },
                            if self.logger.is_none() { SOFT() } else if log_silent { BAD() } else { OK() },
                        ),
                        (
                            t!("Encodeurs"),
                            if enc_silent {
                                format!("⚠ {}/{}", enc, self.db.webcast.encoders.len())
                            } else {
                                format!("{}/{}", enc, self.db.webcast.encoders.len())
                            },
                            if enc_silent || enc_bad { BAD() } else if enc > 0 { OK() } else { SOFT() },
                        ),
                        ("Lan", self.local_ip.clone(), SOFT()),
                        ("IP pub.", self.public_ip.lock().map(|g| g.clone()).unwrap_or_else(|_| "—".into()), SOFT()),
                        (t!("Sortie audio"), if audio { "OK".into() } else { t!("muette").to_string() }, if audio { OK() } else { BAD() }),
                        (t!("Lecteurs"), self.engine.decks.len().to_string(), SOFT()),
                    ] {
                        ui.label(RichText::new(value).font(mono(11.0)).color(c));
                        ui.label(RichText::new(label).font(reg(11.0)).color(MUTED()));
                        ui.add_space(10.0);
                    }
                    // Le message d'état prend la place restante, à gauche.
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(&self.status).font(reg(11.5)).color(SOFT())).truncate());
                    });
                });
            });
        });
    }

    // ------------------------------------------------------------ bandeau d'antenne
    fn on_air(&mut self, ctx: &egui::Context) {
        let frame = egui::Frame::none().fill(BG()).inner_margin(egui::Margin { left: 16.0, right: 16.0, top: 12.0, bottom: 0.0 });
        egui::TopBottomPanel::top("on_air").exact_height(144.0).show_separator_line(false).frame(frame).show(ctx, |ui| {
            let full = ui.max_rect();
            let p = ui.painter().clone();
            let now = crate::ntp::now();
            let cur = self.engine.current().map(|d| (d.item.clone(), d.pos()));
            // Le bout du son avec « Ignorer mix fin », son Next sinon.
            let (end, length) = self.engine.current().map_or((0.0, 0.0), |d| (d.end(), d.length()));
            let live = self.engine.current().and_then(|d| d.live()).map(|l| (l.title(), l.status()));
            let mode = self.engine.mode;
            let wide = full.width() >= 1200.0;

            // Compteurs, posés depuis le bord droit.
            let boxed = |r: Rect, label: &str, value: &str, size: f32, fg: Color32, bg: Color32| {
                p.rect_filled(r, 10.0, bg);
                let lab = Rect::from_min_size(r.min + vec2(2.0, 7.0), vec2(r.width() - 4.0, 16.0));
                center(&p, lab, label, reg(11.0), if bg == PANEL() { MUTED() } else { SOFT() });
                p.text(pos2(r.center().x, (lab.bottom() + r.bottom()) / 2.0 - 1.0), Align2::CENTER_CENTER, value, mono(size), fg);
            };
            let mut right = full.right();
            let mut column = |w: f32| {
                let r = Rect::from_min_max(pos2(right - w, full.top()), pos2(right, full.bottom()));
                right -= w + 8.0;
                r
            };
            let split = |r: Rect, at: f32| {
                let y = r.top() + at;
                (Rect::from_min_max(r.min, pos2(r.right(), y - 4.0)), Rect::from_min_max(pos2(r.left(), y + 4.0), r.max))
            };

            let c = column(if wide { 200.0 } else { 172.0 });
            p.rect_filled(c, 10.0, PANEL());
            let line = |a: f32, b: f32| Rect::from_x_y_ranges(c.left()..=c.right(), (c.top() + a)..=(c.top() + b));
            center(&p, line(12.0, 30.0), &self.db.settings.station, bold(12.5), TEXT());
            p.text(pos2(c.center().x, c.top() + 66.0), Align2::CENTER_CENTER, now.format("%H:%M:%S").to_string(), mono(if wide { 32.0 } else { 27.0 }), TEXT());
            center(&p, line(98.0, 116.0), &long_date(now), reg(11.0), MUTED());
            ui.interact(c, egui::Id::new("ntp_clock_tip"), Sense::hover()).on_hover_text(crate::ntp::status_text());

            let (big, small) = split(column(if wide { 170.0 } else { 140.0 }), 86.0);
            let none = || "-:--".to_string();
            match &cur {
                Some((it, pos)) if it.open_ended() => {
                    boxed(big, t!("Temps restant"), it.open_label(), if it.kind == ItemKind::Delay { 26.0 } else if wide { 36.0 } else { 30.0 }, ACCENT_TEXT(), PANEL());
                    boxed(small, t!("Temps écoulé"), &hms(*pos), 14.0, SOFT(), PANEL());
                }
                Some((it, pos)) => {
                    let remain = (end - pos).max(0.0) / it.speed;
                    let ending = remain < 10.0;
                    let blink = ending && now.timestamp_subsec_millis() < 500;
                    boxed(big, t!("Temps restant"), &hms(remain), if wide { 36.0 } else { 30.0 }, if ending { INTRO().1 } else { ACCENT_TEXT() }, if blink { INTRO().0 } else { PANEL() });
                    boxed(small, t!("Temps écoulé"), &hms((pos - it.marks.start) / it.speed), 14.0, SOFT(), PANEL());
                }
                None => {
                    boxed(big, t!("Temps restant"), &none(), if wide { 36.0 } else { 30.0 }, FAINT(), PANEL());
                    boxed(small, t!("Temps écoulé"), &none(), 14.0, FAINT(), PANEL());
                }
            }
            let (ri, ro) = split(column(if wide { 112.0 } else { 88.0 }), 66.0);
            let ahead = |mark: f64| cur.as_ref().filter(|(_, pos)| mark > *pos).map(|(it, pos)| hms((mark - pos) / it.speed));
            let marks = cur.as_ref().map(|c| c.0.marks.clone()).unwrap_or_default();
            match ahead(marks.intro) {
                Some(t) => boxed(ri, t!("Intro"), &t, 22.0, INTRO().1, INTRO().0),
                None => boxed(ri, t!("Intro"), &none(), 22.0, FAINT(), PANEL()),
            }
            match ahead(marks.outro) {
                Some(t) => boxed(ro, t!("Outro"), &t, 22.0, OUTRO().1, PANEL()),
                None => boxed(ro, t!("Outro"), &none(), 22.0, FAINT(), PANEL()),
            }

            // Objet à l'antenne : pochette, titre, forme d'onde.
            let r = Rect::from_min_max(full.min, pos2(right, full.bottom()));
            p.rect_filled(r, 10.0, PANEL());
            let cover = Rect::from_min_size(r.min + vec2(12.0, 12.0), vec2(r.height() - 24.0, r.height() - 24.0));
            let cur_path = cur.as_ref().map(|c| c.0.path.as_str()).unwrap_or("");
            if let Some(tex) = cached_cover_tex(ui.ctx(), cur_path) {
                p.rect_filled(cover, 8.0, CARD());
                p.image(tex.id(), cover, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            } else {
                draw_cover(&p, cover, cur.as_ref().map(|c| c.0.title.as_str()));
            }
            let (x0, x1) = (cover.right() + 6.0, r.right() - 8.0);
            let line = |a: f32, b: f32| Rect::from_x_y_ranges(x0..=x1, (r.top() + a)..=(r.top() + b));
            let (state, sc) = match (&cur, self.engine.paused) {
                (Some(_), true) => (t!("En pause"), CAUTION()),
                (Some(_), false) => (t!("À l'antenne"), OK()),
                // Rien ne passe, mais l'automatique attend aussi la reprise.
                (None, true) => (t!("En pause"), CAUTION()),
                _ => (t!("À l'arrêt"), MUTED()),
            };
            left(&p, line(9.0, 26.0), &tf!("{G_BROADCAST}  {state}   ·   Mode {}", mode_label(mode)), bold(11.5), sc);
            let Some((it, pos)) = cur else {
                let t = if mode == Mode::Manual { t!("AUTOMATIQUE pour démarrer") } else { t!("Aucun objet en lecture") };
                left(&p, line(28.0, 56.0), t, bold(17.0), FAINT());
                return;
            };
            // Un enregistrement rediffusé montre la chanson qui y passe, et son nom de fichier en dessous.
            let (artist, name) = names(self.replay_title().unwrap_or(&it.title));
            let head = if artist.is_empty() { name } else { format!("{artist} - {name}").to_uppercase() };
            left(&p, line(26.0, 54.0), &head, bold(19.0), TEXT());
            let lufs_val = it
                .lufs
                .or_else(|| it.song_id.and_then(|id| self.db.song(id)).and_then(|s| s.lufs));
            let times = match lufs_val {
                Some(v) if v.is_finite() => format!("{v:.1} LUFS   ·   {} / {}", hms((pos - it.marks.start) / it.speed), hms(length / it.speed)),
                _ if it.open_ended() => hms(pos),
                _ => format!("{} / {}", hms((pos - it.marks.start) / it.speed), hms(length / it.speed)),
            };
            cell(&p, line(9.0, 26.0), &times, mono(11.5), SOFT(), Align2::RIGHT_CENTER);
            let props = it.properties();
            let sub = [props.as_str(), it.path.as_str()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join("  ·  ");
            left(&p, line(53.0, 70.0), &sub, reg(11.5), MUTED());

            let wave = Rect::from_x_y_ranges((x0 + 6.0)..=(x1 - 6.0), (r.top() + 76.0)..=(r.bottom() - 10.0));
            p.rect_filled(wave, 4.0, FIELD());
            // Un flux n'a pas de forme d'onde : son titre en direct prend la place.
            if it.kind == ItemKind::Stream {
                let (t, c) = crate::streams::live_line(live.as_ref());
                left(&p, wave.shrink2(vec2(6.0, 0.0)), &t, bold(14.0), c);
                return;
            }
            // Durée complète du fichier : le spectre n'est plus coupé au point Next ni au Début.
            let analysis = self.analyzer.get(&item_key(&it), it.marks.end.max(1.0));
            let total = analysis.as_ref().map(|a| a.duration).unwrap_or(0.0).max(it.marks.end).max(it.marks.start).max(1.0);
            let x_at = |t: f64| wave.left() + (t / total).clamp(0.0, 1.0) as f32 * wave.width();
            // Mêmes couleurs que les compteurs Intro et Outro.
            let zone = |a: f64, b: f64, bg: Color32| {
                p.rect_filled(Rect::from_x_y_ranges(x_at(a)..=x_at(b), wave.y_range()), 4.0, bg);
            };
            if it.marks.intro > it.marks.start {
                zone(it.marks.start, it.marks.intro, INTRO().0);
            }
            if it.marks.outro > 0.0 && it.marks.end > it.marks.outro {
                zone(it.marks.outro, it.marks.end, OUTRO().0);
            }
            if let Some(a) = &analysis {
                widgets::waveform(&p, wave.shrink2(vec2(0.0, 3.0)), &a.peaks, 0.0, total, pos, ACCENT_TEXT(), FAINT());
            }
            // Léger voile hors de la zone lue [Début .. Next] pour la distinguer du reste du fichier.
            let out_dim = Color32::from_rgba_unmultiplied(0, 0, 0, 75);
            if it.marks.start > 0.0 {
                p.rect_filled(Rect::from_x_y_ranges(wave.left()..=x_at(it.marks.start), wave.y_range()), 0.0, out_dim);
            }
            if end > 0.0 && end < total {
                p.rect_filled(Rect::from_x_y_ranges(x_at(end)..=wave.right(), wave.y_range()), 0.0, out_dim);
            }
            let wp = p.with_clip_rect(wave.intersect(p.clip_rect()));
            let mut placed: Vec<Rect> = Vec::new();
            // Rampes Fade In (depuis Début) et Fade Out (ancrée sur Next), mêmes couleurs que l'éditeur de propriétés.
            let col_fade = FADE();
            let fade_fill = FADE().gamma_multiply(0.18);
            let m = &it.marks;
            let rise = m.fade_in.min((m.end - m.start).max(0.0).min(15.0));
            let (rx0, rx1) = (x_at(m.start), x_at(m.start + rise));
            if rise > 0.05 && rx1 > rx0 + 1.0 {
                let pts = vec![pos2(rx0, wave.top()), pos2(rx1, wave.top()), pos2(rx0, wave.bottom())];
                wp.add(egui::Shape::convex_polygon(pts, fade_fill, Stroke::NONE));
                wp.line_segment([pos2(rx0, wave.bottom() - 2.0), pos2(rx1, wave.top() + 2.0)], Stroke::new(2.0_f32, col_fade));
                wp.line_segment([pos2(rx1, wave.top()), pos2(rx1, wave.bottom())], Stroke::new(1.5_f32, col_fade));
                let galley = wp.layout_no_wrap(tf!("Fade in {:.1}s", rise), bold(9.0), INK());
                let size = galley.size() + vec2(6.0, 2.0);
                let lx = (rx1 - size.x).max(rx0 + 2.0).min(wave.right() - size.x).max(wave.left());
                let lr = Rect::from_min_size(pos2(lx, wave.bottom() - size.y - 2.0), size);
                wp.rect_filled(lr, 2.0, col_fade);
                wp.galley(lr.min + vec2(3.0, 1.0), galley, INK());
                placed.push(lr);
            }
            let fade_len = it.fade_out.min((total - m.end).max(0.0));
            let (fx0, fx1) = (x_at(m.end), x_at(m.end + fade_len));
            if fade_len > 0.05 && fx1 > fx0 + 1.0 {
                let pts = vec![pos2(fx0, wave.top()), pos2(fx1, wave.top()), pos2(fx1, wave.bottom())];
                wp.add(egui::Shape::convex_polygon(pts, fade_fill, Stroke::NONE));
                wp.line_segment([pos2(fx0, wave.top() + 2.0), pos2(fx1, wave.bottom() - 2.0)], Stroke::new(2.0_f32, col_fade));
                wp.line_segment([pos2(fx1, wave.top()), pos2(fx1, wave.bottom())], Stroke::new(1.5_f32, col_fade));
                let galley = wp.layout_no_wrap(tf!("Fade out {:.1}s", fade_len), bold(9.0), INK());
                let size = galley.size() + vec2(6.0, 2.0);
                let lx = (fx1 - size.x).max(fx0 + 2.0).min(wave.right() - size.x).max(wave.left());
                let lr = Rect::from_min_size(pos2(lx, wave.bottom() - size.y - 2.0), size);
                wp.rect_filled(lr, 2.0, col_fade);
                wp.galley(lr.min + vec2(3.0, 1.0), galley, INK());
                placed.push(lr);
            }
            // Repères verticaux (mêmes couleurs que l'éditeur de propriétés : Début, Intro, Refrain, Outro, Next).
            let marks = [m.start, m.intro, m.refrain_in, m.refrain_out, m.outro, m.end];
            for (i, v) in marks.into_iter().enumerate() {
                if v <= 0.0 && i != 0 {
                    continue;
                }
                let x = x_at(v);
                wp.line_segment([pos2(x, wave.top()), pos2(x, wave.bottom())], Stroke::new(1.5_f32, crate::editors::mark_colors()[i]));
                let galley = wp.layout_no_wrap(tr(crate::editors::MARK_NAMES[i]).to_string(), bold(9.0), INK());
                let size = galley.size() + vec2(6.0, 2.0);
                let lx = (if x + size.x + 1.0 > wave.right() { x - size.x - 1.0 } else { x + 1.0 }).clamp(wave.left(), (wave.right() - size.x).max(wave.left()));
                // Alterne haut/bas (Début et Outro en haut, Intro et Next en bas) pour éviter que deux étiquettes proches se chevauchent.
                let pref_bot = matches!(i, 1 | 3 | 5);
                let ys = if pref_bot { [wave.bottom() - size.y - 2.0, wave.top() + 2.0] } else { [wave.top() + 2.0, wave.bottom() - size.y - 2.0] };
                let ly = ys.into_iter().find(|&y| {
                    let cand = Rect::from_min_size(pos2(lx, y), size);
                    placed.iter().all(|r| !r.intersects(cand))
                });
                if let Some(y) = ly {
                    let lr = Rect::from_min_size(pos2(lx, y), size);
                    wp.rect_filled(lr, 2.0, crate::editors::mark_colors()[i]);
                    wp.galley(lr.min + vec2(3.0, 1.0), galley, INK());
                    placed.push(lr);
                }
            }
            let xp = x_at(pos);
            p.line_segment([pos2(xp, wave.top()), pos2(xp, wave.bottom())], Stroke::new(2.0_f32, TEXT()));
            let resp = ui.interact(wave, ui.id().with("wave"), Sense::click()).on_hover_text(t!("Cliquer pour se déplacer dans l'objet"));
            if resp.clicked() {
                if let Some(pt) = resp.interact_pointer_pos() {
                    let frac = ((pt.x - wave.left()) / wave.width().max(1.0)).clamp(0.0, 1.0) as f64;
                    let t = frac * total;
                    self.engine.jump_current(&mut self.db, &self.audio, t);
                }
            }
        });
    }

    // ------------------------------------------------------------ transport
    fn controls(&mut self, ctx: &egui::Context) {
        let wide = ctx.screen_rect().width() >= WIDE;
        let h = if wide { 64.0 } else { 56.0 };
        let frame = egui::Frame::none().fill(BG()).inner_margin(egui::Margin { left: 16.0, right: 16.0, top: 8.0, bottom: 12.0 });
        let total = if wide { h } else { h + 8.0 + 36.0 };
        egui::TopBottomPanel::top("controls").exact_height(total + 20.0).show_separator_line(false).frame(frame).show(ctx, |ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            let w = ui.available_width();
            // Sur une rangée : 5 blocs transport + 6 tuiles et le niveau ; sinon le niveau termine la première rangée.
            let meter_w = if wide { (w * 0.2).clamp(260.0, 360.0) } else { 250.0 };
            let (tw, sw) = if wide {
                let t = ((w - (meter_w - 110.0).max(230.0) - 10.0 * 8.0 - 8.0) / 11.0).floor();
                (t, t)
            } else {
                (((w - meter_w - 4.0 * 8.0) / 5.0).floor(), ((w - 5.0 * 8.0) / 6.0).floor())
            };
            if wide {
                ui.horizontal(|ui| {
                    self.transport(ui, vec2(tw, h));
                    ui.add_space(8.0);
                    self.toggles(ui, vec2(sw, h));
                    self.level_box(ui, h);
                });
            } else {
                ui.horizontal(|ui| {
                    self.transport(ui, vec2(tw, h));
                    self.level_box(ui, h);
                });
                ui.horizontal(|ui| self.toggles(ui, vec2(sw, 36.0)));
            }
        });
    }

    fn transport(&mut self, ui: &mut Ui, size: egui::Vec2) {
        let mode = self.engine.mode;
        let on = |b: bool| if b { Tile::On } else { Tile::Idle };
        if tile(ui, size, Icon::Automatic, t!("AUTOMATIQUE"), on(mode == Mode::Automatic), t!("Active le mode AUTOMATIQUE, ou repasse en manuel : le titre en cours va alors au bout, sans suite")) {
            self.control_do(crate::controls::Control::Automatic);
        }
        // Trois boutons empilés (1/3 de hauteur chacun) : Playlist, Publicité, Événements
        let gap = 2.0;
        let row_h = (size.y - 2.0 * gap) / 3.0;
        let col_w = size.x.max(96.0);
        let items = [
            (
                t!("Playlist"),
                Icon::EditList,
                self.db.settings.playlists_enabled,
                CriticalToggle::Playlists,
                ACCENT_TEXT(),
                t!("Charge les playlists à leur horaire programmé (clic pour activer/désactiver)"),
            ),
            (
                t!("Publicité"),
                Icon::Spot,
                self.db.settings.sequences_enabled,
                CriticalToggle::Ads,
                FADE(),
                t!("Charge les séquences publicitaires à leur horaire programmé (clic pour activer/désactiver)"),
            ),
            (
                t!("Événements"),
                Icon::Event,
                self.db.settings.events_enabled,
                CriticalToggle::Events,
                K_EVENT(),
                t!("Déclenche les événements programmés (clic pour activer/désactiver)"),
            ),
        ];
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = gap;
            for (label, ic, enabled, kind, tone, tip) in items {
                let (r, resp) = ui.allocate_exact_size(vec2(col_w, row_h), Sense::click());
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
                let hov = resp.hovered();
                let (fill, gc, tc) = if enabled {
                    (tone.gamma_multiply(if hov { 0.28 } else { 0.18 }), tone, TEXT())
                } else {
                    (if hov { RAISED_HOVER() } else { RAISED() }, FAINT(), MUTED())
                };
                let p = ui.painter();
                p.rect_filled(r, 4.0, fill);
                if enabled {
                    p.rect_stroke(r.shrink(0.5), 4.0, Stroke::new(1.0_f32, tone));
                }
                let fs = if row_h < 18.5 { 9.5 } else { 10.5 };
                let gx = r.left() + 8.0;
                p.text(pos2(gx + 5.0, r.center().y), Align2::CENTER_CENTER, widgets::glyph(ic), icons(11.5), gc);
                let g = p.layout_no_wrap(label.to_owned(), bold(fs), tc);
                p.galley(pos2(gx + 15.0, r.center().y - g.size().y / 2.0), g, tc);
                let dot_c = if enabled { tone } else { FAINT() };
                p.circle_filled(pos2(r.right() - 8.0, r.center().y), 3.0, dot_c);
                let clicked = resp.on_hover_text(tip).clicked();
                if clicked {
                    if enabled {
                        if !self.lock_allows(|l| l.allow_toggle_auto) {
                            self.status = t!("Désactivation bloquée par le verrouillage global").into();
                        } else {
                            self.w.confirm_disable = Some(kind);
                        }
                    } else {
                        match kind {
                            CriticalToggle::Playlists => {
                                self.db.settings.playlists_enabled = true;
                                self.status = t!("Chargement automatique des playlists activé").into();
                            }
                            CriticalToggle::Ads => {
                                self.db.settings.sequences_enabled = true;
                                self.status = t!("Chargement automatique de la publicité activé").into();
                            }
                            CriticalToggle::Events => {
                                self.db.settings.events_enabled = true;
                                self.status = t!("Chargement automatique des événements activé").into();
                            }
                            CriticalToggle::ClearQueue | CriticalToggle::TimeStretch => {}
                        }
                        self.save();
                    }
                }
            }
        });
        // La touche affichée est celle qui est vraiment assignée.
        let key = self.db.settings.controls.iter().find(|s| s.what == crate::controls::Control::Next).map(|s| s.key.clone()).filter(|k| !k.is_empty());
        let next_tip = match key {
            Some(k) => tf!("Lancer l'objet suivant ({})", crate::controls::key_label(&k)),
            None => t!("Lancer l'objet suivant").to_string(),
        };
        let armed = self.stop_armed.is_some_and(|t| t.elapsed().as_secs() < 4);
        let stop = if armed { (t!("STOP ?"), Tile::Live) } else { (t!("STOP"), Tile::Idle) };
        let stop_tip = if self.engine.mode == Mode::Automatic {
            t!("Arrête la diffusion et passe en manuel. En automatique, cliquez deux fois.")
        } else {
            t!("Arrête la diffusion et passe en manuel")
        };
        let buttons = [
            (t!("bouton|PAUSE"), Icon::Pause, on(self.engine.paused), t!("Suspendre ou reprendre")),
            (stop.0, Icon::Stop, stop.1, stop_tip),
            (t!("SUIVANT"), Icon::Next, Tile::Idle, next_tip.as_str()),
        ];
        for (i, (lab, ic, st, tip)) in buttons.into_iter().enumerate() {
            if tile(ui, size, ic, lab, st, tip) {
                match i {
                    0 => self.engine.toggle_pause(),
                    1 if self.engine.mode == Mode::Automatic && !armed => {
                        self.stop_armed = Some(std::time::Instant::now());
                        self.status = t!("Cliquez encore sur STOP pour arrêter l'antenne").into();
                    }
                    1 => {
                        self.stop_armed = None;
                        self.engine.stop(&mut self.db);
                    }
                    _ => self.engine.next(&mut self.db, &self.audio),
                }
            }
        }
    }

    fn toggles(&mut self, ui: &mut Ui, size: egui::Vec2) {
        let e = &mut self.engine;
        let items: [(&str, Icon, &mut bool, &str); 6] = [
            (t!("Passer l'Intro"), Icon::SkipIntro, &mut e.skip_intro, t!("Démarre les chansons après leur intro")),
            (t!("Boucle Intro"), Icon::LoopIntro, &mut e.loop_intro, t!("Répète l'intro tant que c'est enclenché")),
            (t!("Ignorer mix fin"), Icon::IgnoreMix, &mut e.ignore_mix_end, t!("Ignorer le point de mix de fin")),
            (t!("Refrain"), Icon::Refrain, &mut e.refrain, t!("Ne reproduit que le refrain")),
            (t!("Bloc"), Icon::Lock, &mut e.block, t!("Verrouille la playlist contre les modifications")),
            (t!("Répétition"), Icon::Repeat, &mut e.repeat, t!("Répète l'objet en cours")),
        ];
        for (lab, ic, flag, tip) in items {
            if tile(ui, size, ic, lab, if *flag { Tile::On } else { Tile::Idle }, tip) {
                *flag = !*flag;
            }
        }
    }

    fn level_box(&mut self, ui: &mut Ui, h: f32) {
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
        ui.painter().rect_filled(r, 10.0, PANEL());
        let dt = ui.input(|i| i.stable_dt).min(0.1);
        // Les deux voies telles qu'elles sortent ; elles retombent en douceur entre deux paquets.
        let now = if self.audio.available() { self.audio.peaks() } else { [self.engine.level; 2] };
        for (v, n) in self.vu.iter_mut().zip(now) {
            *v = n.max(*v * (-dt / 0.12).exp());
        }
        let v = self.vu.map(widgets::db_pos);
        for i in 0..2 {
            self.hold[i] = v[i].max(self.hold[i] - dt * 0.35);
        }
        meter(ui.painter(), r.shrink2(vec2(10.0, if h > 60.0 { 4.0 } else { 0.0 })), t!("Sortie antenne"), v, self.hold);
    }

    // ------------------------------------------------------------ navigation
    fn nav(&mut self, ctx: &egui::Context, wide: bool, can_expand: bool) {
        egui::SidePanel::left("nav")
            .exact_width(if wide { 184.0 } else { 56.0 })
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::none().fill(PANEL()).inner_margin(egui::Margin::symmetric(8.0, 12.0)))
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                let toggle_h = if can_expand { 38.0 } else { 0.0 };
                let list_h = (ui.available_height() - toggle_h).max(0.0);
                let bar = if wide { ScrollBarVisibility::VisibleWhenNeeded } else { ScrollBarVisibility::AlwaysHidden };
                egui::ScrollArea::vertical().id_salt("nav").max_height(list_h).scroll_bar_visibility(bar).show(ui, |ui| {
                    let on_config = self.view == View::Config;
                    let v = |v: View| self.view == v;
                    let ple_dirty = self.w.ple.is_dirty();
                    let items = [
                        (t!("À l'antenne"), Icon::Antenna, v(View::Antenne), None),
                        (t!("Chansons"), Icon::Note, v(View::Songs), None),
                        (t!("Jingles / Habillage"), Icon::Cart, v(View::Jingles), None),
                        (t!("Playlist"), Icon::EditList, v(View::Playlists), ple_dirty.then_some(WARN())),
                        (t!("Publicité"), Icon::Spot, v(View::Spots), None),
                        (t!("Agenda / News"), Icon::News, v(View::News), None),
                        (t!("Événements"), Icon::Event, v(View::Events), None),
                        (t!("Stream externe"), Icon::Stream, v(View::Streams), None),
                        (t!("Cartoucheur"), Icon::Cart, self.w.carts, None),
                        (t!("Enregistreur"), Icon::Mic, self.w.recorder, self.recorder.is_recording().then_some(REC_HOVER())),
                        (t!("Enreg. programmés"), Icon::Record, v(View::ScheduledRec), (!self.sched_recs.is_empty()).then_some(REC_HOVER())),
                        (t!("Téléchargements"), Icon::Download, v(View::Downloads), (!self.downloads.is_empty()).then_some(ACCENT())),
                        (t!("Configuration"), Icon::Gear, on_config, None),
                    ];
                    for (i, (label, ic, sel, dot)) in items.into_iter().enumerate() {
                        if i == 8 || i == 12 {
                            let gap = if wide { 6.0 } else { 2.0 };
                            ui.add_space(gap);
                            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                            ui.painter().rect_filled(r, 0.0, LINE());
                            ui.add_space(gap);
                        }
                        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), if wide { 34.0 } else { 27.0 }), Sense::click());
                        resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
                        let p = ui.painter();
                        if sel || resp.hovered() {
                            p.rect_filled(r, 7.0, if sel { RAISED() } else { CARD() });
                        }
                        p.text(pos2(r.left() + 20.0, r.center().y), Align2::CENTER_CENTER, glyph(ic), icons(17.0), if sel { ACCENT_TEXT() } else { MUTED() });
                        if wide {
                            let tr = Rect::from_min_max(pos2(r.left() + 34.0, r.top()), r.max);
                            left(p, tr, label, if sel { bold(12.5) } else { reg(12.5) }, if sel { TEXT() } else { SOFT() });
                        }
                        if let Some(c) = dot {
                            p.circle_filled(pos2(r.right() - 9.0, if wide { r.center().y } else { r.top() + 9.0 }), 4.0, c);
                        }
                        if resp.clicked() {
                            match i {
                                0 => self.show(View::Antenne),
                                1 => self.show(View::Songs),
                                2 => self.show(View::Jingles),
                                3 => self.show(View::Playlists),
                                4 => self.show(View::Spots),
                                5 => self.show(View::News),
                                6 => self.show(View::Events),
                                7 => self.show(View::Streams),
                                8 => self.toggle_carts(),
                                9 => self.w.recorder = !self.w.recorder,
                                10 => self.show(View::ScheduledRec),
                                11 => self.show(View::Downloads),
                                _ => self.show(View::Config),
                            }
                        }
                        if !wide {
                            resp.on_hover_text(label);
                        }
                    }
                });
                if can_expand {
                    ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                        let tip = if wide { t!("Réduire la barre latérale") } else { t!("Agrandir la barre latérale") };
                        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
                        resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, tip));
                        let p = ui.painter();
                        if resp.hovered() {
                            p.rect_filled(r, 7.0, CARD());
                        }
                        let ic = if wide { G_LEFT } else { G_RIGHT };
                        p.text(pos2(r.left() + 20.0, r.center().y), Align2::CENTER_CENTER, ic, icons(16.0), if resp.hovered() { TEXT() } else { MUTED() });
                        if wide {
                            let tr = Rect::from_min_max(pos2(r.left() + 34.0, r.top()), r.max);
                            left(p, tr, t!("Réduire"), reg(12.0), if resp.hovered() { TEXT() } else { MUTED() });
                        }
                        if resp.clicked() {
                            self.db.settings.nav_collapsed = !self.db.settings.nav_collapsed;
                        }
                        resp.on_hover_text(tip);
                    });
                }
            });
    }

    // ------------------------------------------------------------ playlist à l'antenne
    fn playlist_header(&mut self, ui: &mut Ui) {
        let (_, end) = self.queue_times();
        let n = self.db.queue.len();
        let sel = self.sel.filter(|s| *s < n);
        let free = !self.engine.block;
        let h = vec2(0.0, 34.0);
        let head = |ui: &mut Ui| {
            title(ui, t!("Playlist à l'antenne"));
            small_label(ui, &if n > 1 { tf!("{} objets  ·  jusqu'à {}", n, fmt_hms(end)) } else { tf!("{} objet  ·  jusqu'à {}", n, fmt_hms(end)) });
        };
        let one_row = ui.available_width() >= 900.0;
        let mut act = None;
        let actions = |ui: &mut Ui, act: &mut Option<usize>| {
            if btn(ui, Look::Primary, &tf!("{G_PLUS}  Insérer"), h, true).on_hover_text(t!("Insérer avant la ligne choisie")).clicked() {
                *act = Some(100);
            }
            if btn(ui, Look::Neutral, &tf!("{G_FOLDER}  Charger Playlist"), h, true).clicked() {
                *act = Some(3);
            }
            if btn(ui, Look::Ghost, &tf!("{G_BROOM}  Vider"), h, free && n > 0 && self.lock_allows(|l| l.allow_clear_queue)).on_hover_text(t!("Vider Playlist")).clicked() {
                *act = Some(4);
            }
            if btn(ui, Look::Ghost, &tf!("{G_TRASH}  Supprimer"), h, free && sel.is_some()).on_hover_text(t!("Supprimer l'objet choisi (Suppr)")).clicked() {
                *act = Some(1);
            }
            if btn(ui, Look::Ghost, &tf!("{G_TOP}  Envoi vers n. 1"), h, free && sel.is_some()).clicked() {
                *act = Some(0);
            }
        };
        ui.horizontal(|ui| {
            head(ui);
            if one_row {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| actions(ui, &mut act));
            }
        });
        if !one_row {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                actions(ui, &mut act);
            });
        }
        self.stretch_line(ui);
        self.forcing_banner(ui);
        self.forced_events_banner(ui);
        self.net_banner(ui);
        self.no_signal_banner(ui);
        self.encoder_banner(ui);
        self.card_banner(ui);
        match act {
            Some(100) => self.w.insert_at = Some(sel.unwrap_or(n)),
            Some(i) => self.bottom_action(i),
            None => {}
        }
    }

    /// Une action a désactivé le forçage : rien d'autre ne le rappelle.
    fn forcing_banner(&mut self, ui: &mut Ui) {
        let st = &self.db.settings;
        let msg = match (st.force_events, st.force_ads) {
            (true, true) => return,
            (false, true) => t!("Forçage des événements désactivé par une action"),
            (true, false) => t!("Forçage des publicités désactivé par une action"),
            (false, false) => t!("Forçage des événements et des publicités désactivé par une action"),
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(G_WARNING).font(icons(14.0)).color(CAUTION()));
            ui.label(RichText::new(msg).font(bold(12.0)).color(CAUTION())).on_hover_text(t!("Ce qui est forcé se place dans la playlist à son heure, et passe à la fin de l'objet en cours, sans le couper."));
            if btn(ui, Look::Neutral, t!("Réactiver"), vec2(0.0, 26.0), true).clicked() {
                (self.db.settings.force_events, self.db.settings.force_ads) = (true, true);
                self.save();
            }
        });
    }

    fn forced_events_banner(&self, ui: &mut Ui) {
        if self.engine.forced_events.is_empty() {
            return;
        }
        let now = std::time::Instant::now();
        let mut upcoming: Vec<(String, f64)> = self
            .engine
            .forced_events
            .iter()
            .filter_map(|(uid, deadline)| {
                let it = self.db.queue.iter().find(|i| i.uid == *uid)?;
                let on = if it.sequence_id.is_some() { self.db.settings.force_ads } else { self.db.settings.force_events };
                if !on {
                    return None;
                }
                let rem = deadline.saturating_duration_since(now).as_secs_f64();
                Some((it.title.clone(), rem))
            })
            .collect();
        if upcoming.is_empty() {
            return;
        }
        upcoming.sort_by(|a, b| a.1.total_cmp(&b.1));
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
        let (title, rem) = &upcoming[0];
        let secs = rem.ceil() as u64;
        let countdown = if secs >= 60 {
            format!("{}:{:02}", secs / 60, secs % 60)
        } else {
            format!("{secs} s")
        };
        let msg = if upcoming.len() == 1 {
            tf!("Forçage imminent : « {title} » dans {countdown}")
        } else {
            tf!("Forçage imminent : « {title} » dans {countdown} (+{} autre(s))", upcoming.len() - 1)
        };
        egui::Frame::none()
            .fill(WARN().gamma_multiply(0.16))
            .stroke(Stroke::new(1.0_f32, WARN()))
            .rounding(6.0)
            .inner_margin(egui::Margin::symmetric(10.0, 6.0))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(G_WARNING).font(icons(14.0)).color(WARN()));
                    ui.label(RichText::new(msg).font(bold(12.0)).color(WARN()));
                });
            });
    }

    /// Un encodeur ne joint pas son serveur : la radio n'est pas diffusée, il faut le voir tout de suite.
    fn encoder_banner(&self, ui: &mut Ui) {
        for (n, why) in self.encoders_failed() {
            egui::Frame::none().fill(BAD().gamma_multiply(0.16)).stroke(Stroke::new(1.0_f32, BAD())).rounding(6.0).inner_margin(egui::Margin::symmetric(10.0, 6.0)).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(G_WARNING).font(icons(14.0)).color(BAD()));
                    ui.label(RichText::new(tf!("Encodeur {n} — {why}")).font(bold(12.0)).color(BAD()));
                });
            });
        }
    }

    fn no_signal_banner(&self, ui: &mut Ui) {
        let silent: Vec<String> = self
            .silent_sources()
            .into_iter()
            .map(|(signal, name)| {
                tf!("{} ({:.0} s)", name, signal.no_signal_secs())
            })
            .collect();
        if silent.is_empty() {
            return;
        }
        let msg = tf!(
            "Aucun signal audio détecté (> {:.0} s) : {} — vérifiez la carte son ou le routage audio.",
            crate::streaming::NO_SIGNAL_ALERT_SECS,
            silent.join(", ")
        );
        egui::Frame::none()
            .fill(BAD().gamma_multiply(0.16))
            .stroke(Stroke::new(1.0_f32, BAD()))
            .rounding(6.0)
            .inner_margin(egui::Margin::symmetric(10.0, 6.0))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(G_WARNING).font(icons(14.0)).color(BAD()));
                    ui.label(RichText::new(msg).font(bold(12.0)).color(BAD()));
                });
            });
    }

    fn playlist_grid(&mut self, ui: &mut Ui) {
        let w = ui.available_width() - 14.0;
        // La colonne Refrain n'est là que si une chanson de la file en a un.
        let sung = |it: &PlaylistItem| if it.kind == ItemKind::Song { it.marks.refrain_len() } else { 0.0 };
        let refrains = self.db.queue.iter().any(|i| sung(i) > 0.0);
        let mut spec = vec![34.0, 74.0, 38.0, -0.58, 56.0, 56.0, 68.0, 34.0, -0.42];
        let mut heads = vec!["", t!("Horaire"), "^#", t!("playlist|Objet"), t!("^Intro"), t!("^Outro"), t!("^Durée"), "", t!("Propriétés")];
        if refrains {
            spec.insert(6, 60.0);
            heads.insert(6, t!("^Refrain"));
        }
        let widths = col_widths(&spec, w);
        let cross = widths.len() - 2;

        // Vérification mise en cache (2 s) des fichiers audio manquants dans la file d'attente.
        let has_roots = !self.db.settings.music_folders.is_empty() || !self.db.settings.voice_folder.is_empty();
        if !self.folder_index_started && has_roots {
            self.refresh_folder_index();
        }
        let now = std::time::Instant::now();
        let cache_id = egui::Id::new("queue_missing_cache");
        let idx_gen = self.folder_index_gen;
        let prev_cache: Option<(std::time::Instant, u64, Vec<(u64, String, bool)>)> = ui.ctx().data(|d| d.get_temp(cache_id));
        let missing_flags: Vec<bool> = {
            let indexing = self.folder_index_rx.is_some();
            let need_refresh = match &prev_cache {
                Some((ts, prev_gen, entries)) => {
                    *prev_gen != idx_gen
                        || ts.elapsed().as_secs_f32() >= 2.0
                        || entries.len() != self.db.queue.len()
                        || entries.iter().zip(self.db.queue.iter()).any(|((uid, p, _), it)| *uid != it.uid || p != &it.path)
                }
                None => true,
            };
            if need_refresh {
                let mut entries = Vec::with_capacity(self.db.queue.len());
                let mut flags = Vec::with_capacity(self.db.queue.len());
                // L'index n'est relu que si un fichier manque.
                let mut indexed_names: Option<std::collections::HashSet<String>> = None;
                for it in &self.db.queue {
                    let needs_file = matches!(
                        it.kind,
                        ItemKind::Song
                            | ItemKind::File
                            | ItemKind::Overlay
                            | ItemKind::Jingle
                            | ItemKind::Spot
                            | ItemKind::VoiceTrack
                            | ItemKind::VoiceIntro
                            | ItemKind::VoiceOutro
                            | ItemKind::Bed
                    );
                    let missing = if !needs_file || (it.rule.is_some() && it.path.is_empty()) {
                        false
                    } else if it.path.trim().is_empty() {
                        true
                    } else {
                        // Vérifié en arrière-plan ; tant que la réponse manque, pas d'alerte.
                        if crate::files::seen(&it.path) != Some(false) {
                            false
                        } else if indexing {
                            // Indexation des dossiers en cours en arrière-plan : ne pas faussement alerter.
                            false
                        } else {
                            !indexed_names.get_or_insert_with(|| self.folder_index.iter().map(|(_, full)| crate::files::key(full)).collect()).contains(&crate::files::key(&it.path))
                        }
                    };
                    entries.push((it.uid, it.path.clone(), missing));
                    flags.push(missing);
                }
                ui.ctx().data_mut(|d| d.insert_temp(cache_id, (now, idx_gen, entries)));
                flags
            } else {
                prev_cache.unwrap().2.into_iter().map(|(_, _, m)| m).collect()
            }
        };

        // Encadré d'alerte temporaire (12 s avec fondu final, refermable au clic).
        let missing_uids: Vec<u64> = self
            .db
            .queue
            .iter()
            .zip(missing_flags.iter())
            .filter_map(|(it, &m)| m.then_some(it.uid))
            .collect();
        let banner_id = egui::Id::new("queue_missing_banner");
        if missing_uids.is_empty() {
            ui.ctx().data_mut(|d| d.remove::<(Vec<u64>, std::time::Instant, bool)>(banner_id));
        } else {
            let mut state: (Vec<u64>, std::time::Instant, bool) = ui
                .ctx()
                .data(|d| d.get_temp(banner_id))
                .unwrap_or_else(|| (missing_uids.clone(), now, false));
            if state.0 != missing_uids {
                // Nouveaux fichiers manquants : on réaffiche l'encadré.
                state = (missing_uids.clone(), now, false);
            }
            let elapsed = state.1.elapsed().as_secs_f32();
            let total_secs = 12.0_f32;
            if !state.2 && elapsed < total_secs {
                let alpha = if elapsed > total_secs - 3.0 {
                    ((total_secs - elapsed) / 3.0).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                let fill = Color32::from_rgba_unmultiplied(220, 38, 38, (46.0 * alpha) as u8);
                let border = Color32::from_rgba_unmultiplied(239, 68, 68, (220.0 * alpha) as u8);
                let fg = Color32::from_rgba_unmultiplied(254, 202, 202, (255.0 * alpha) as u8);
                let mut dismissed = false;
                egui::Frame::none()
                    .fill(fill)
                    .stroke(Stroke::new(1.5_f32, border))
                    .rounding(6.0)
                    .inner_margin(egui::Margin::symmetric(12.0, 6.0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(tf!(
                                    "⚠  {} fichier(s) audio introuvable(s) dans la liste d'attente — surligné(s) en rouge",
                                    missing_uids.len()
                                ))
                                .font(bold(12.5))
                                .color(fg),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.add(egui::Button::new(RichText::new(G_X).font(reg(12.0)).color(fg)).frame(false)).clicked() {
                                    dismissed = true;
                                }
                            });
                        });
                    });
                ui.add_space(4.0);
                if dismissed {
                    state.2 = true;
                }
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(120));
            }
            ui.ctx().data_mut(|d| d.insert_temp(banner_id, state));
        }

        header_row(ui, &heads, &widths, None);
        let (times, end_time) = self.queue_times();
        let n = self.db.queue.len();
        let colors = crate::colors::row_colors(&self.db, &self.db.queue);
        let links = crate::model::bed_links(&self.db.queue, self.engine.music_bed().is_some());
        let ad_links = widgets::group_links(n, |i| self.db.queue[i].sequence_id);
        let tpl_links = widgets::group_links(n, |i| self.db.queue[i].from_template);
        let mut action: Option<(usize, u8)> = None; // 0 sélection, 1 double-clic, 2 menu, 3 éliminer
        let mut drop_to: Option<usize> = None;
        let released = ui.input(|i| i.pointer.any_released());
        egui::ScrollArea::vertical().id_salt("queue_grid").auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            let mut in_seq = false;
            for i in 0..n {
                let it = &self.db.queue[i];
                let missing = missing_flags.get(i).copied().unwrap_or(false);
                if it.kind == ItemKind::SequenceMarker {
                    in_seq = true;
                } else if !matches!(it.kind, ItemKind::Spot | ItemKind::Jingle) {
                    in_seq = false;
                }
                let is_ad = in_seq || it.kind == ItemKind::Spot || it.sequence_id.is_some();
                let selected = self.sel == Some(i);
                let voice = it.kind.is_voice() || it.kind == ItemKind::Bed;
                let quiet = matches!(it.kind, ItemKind::Delay | ItemKind::Command);
                let len = match it.kind {
                    ItemKind::SequenceMarker => String::new(),
                    _ if it.open_ended() => it.open_label().into(),
                    _ if voice => format!("({})", dur(it.length())),
                    _ => dur(it.length()),
                };
                let props = it.properties();
                let props = if selected && !it.path.is_empty() {
                    if props.is_empty() { it.path.clone() } else { format!("{} - {}", props, it.path) }
                } else {
                    props
                };
                let props = if missing {
                    if props.is_empty() {
                        t!("⚠ FICHIER INTROUVABLE").into()
                    } else {
                        tf!("⚠ FICHIER INTROUVABLE · {props}")
                    }
                } else {
                    props
                };
                let (artist, name) = names(&it.title);
                let fg = if missing {
                    BAD()
                } else {
                    match it.kind {
                        ItemKind::SequenceMarker => WARN(),
                        _ if quiet => MUTED(),
                        _ => SOFT(),
                    }
                };
                let resp = if it.kind == ItemKind::Comment {
                    widgets::comment_row(
                        ui,
                        &fmt_hms(times[i]),
                        &(i + 1).to_string(),
                        &it.title,
                        &widths,
                        selected,
                        ui.id().with(("row", it.uid)),
                    )
                } else {
                    let props_text = props.clone();
                    let mut cells = vec![
                        Cell::icon(widgets::item_icon(it)),
                        Cell::num(fmt_hms(times[i])).fg(if missing { BAD() } else { TEXT() }),
                        Cell::num((i + 1).to_string()).fg(if missing { BAD() } else if voice { K_VOICE() } else { MUTED() }).center(),
                        Cell::song(artist, name).fg(fg),
                        Cell::voice(it.intro_shown(), INTRO()),
                        Cell::voice(it.outro_shown(), OUTRO()),
                        Cell::num(len).fg(if missing { BAD() } else { TEXT() }).center(),
                        Cell::new(G_X).fg(FAINT()).center(),
                        Cell::new(props).fg(if missing { BAD() } else { MUTED() }),
                    ];
                    if refrains {
                        cells.insert(6, Cell::num(dur(sung(it))).fg(MUTED()).center());
                    }
                    // Le rouge d'un fichier introuvable et l'orange d'une publicité passent avant.
                    let bg = colors[i].filter(|_| !missing && !is_ad);
                    let resp = widgets::grid_row_on(ui, &cells, &widths, selected, ui.id().with(("row", it.uid)), bg);
                    if !props_text.is_empty() && resp.hovered() {
                        let px: f32 = widths[..=cross].iter().sum();
                        let prop_rect = Rect::from_min_size(resp.rect.min + vec2(px, 0.0), vec2(widths[cross + 1], resp.rect.height()));
                        if ui.input(|inp| inp.pointer.hover_pos()).is_some_and(|q| prop_rect.contains(q)) {
                            egui::show_tooltip_at_pointer(ui.ctx(), ui.layer_id(), ui.id().with(("qprop_tip", it.uid)), |ui| {
                                ui.set_max_width(420.0);
                                ui.label(RichText::new(&props_text).font(reg(12.0)).color(if missing { BAD() } else { TEXT() }));
                            });
                        }
                    }
                    if missing {
                        let bg = if selected {
                            Color32::from_rgba_unmultiplied(239, 68, 68, 92)
                        } else {
                            Color32::from_rgba_unmultiplied(239, 68, 68, 56)
                        };
                        ui.painter().rect_filled(resp.rect.shrink2(vec2(0.0, 1.0)), 4.0, bg);
                        ui.painter().rect_filled(
                            Rect::from_min_size(resp.rect.left_top() + vec2(0.0, 2.0), vec2(4.5, resp.rect.height() - 4.0)),
                            1.5,
                            BAD(),
                        );
                    } else if is_ad {
                        let bg = if selected {
                            FADE().gamma_multiply(0.22)
                        } else {
                            FADE().gamma_multiply(0.13)
                        };
                        ui.painter().rect_filled(resp.rect.shrink2(vec2(0.0, 1.0)), 4.0, bg);
                        ui.painter().rect_filled(
                            Rect::from_min_size(resp.rect.left_top() + vec2(0.0, 2.0), vec2(3.5, resp.rect.height() - 4.0)),
                            1.5,
                            FADE(),
                        );
                    }
                    resp
                };
                widgets::paint_group_link(ui.painter(), resp.rect, tpl_links[i], 26.0, ACCENT_TEXT());
                widgets::paint_group_link(ui.painter(), resp.rect, ad_links[i], 29.0, FADE());
                widgets::paint_bed_link(ui.painter(), resp.rect, links[i]);
                let resp = if missing {
                    resp.on_hover_text(tf!(
                        "Fichier introuvable : {}",
                        if it.path.trim().is_empty() { t!("(chemin vide)") } else { it.path.as_str() }
                    ))
                } else {
                    resp
                };
                let x0: f32 = widths[..cross].iter().sum();
                let eli = Rect::from_min_size(resp.rect.min + vec2(x0, 0.0), vec2(widths[cross], ROW_H));
                let on_eli = ui.input(|i| i.pointer.interact_pos()).is_some_and(|q| eli.contains(q));
                if on_eli && resp.hovered() {
                    ui.painter().rect_filled(eli.shrink(4.0), 5.0, INTRO().0);
                    center(ui.painter(), eli, G_X, reg(12.5), BAD());
                }
                if resp.clicked() {
                    action = Some((i, if on_eli { 3 } else { 0 }));
                }
                if !on_eli && widgets::double_click(ui, &resp) {
                    action = Some((i, 1));
                }
                if resp.secondary_clicked() {
                    action = Some((i, 2));
                }
                if resp.drag_started() {
                    self.drag_row = Some(i);
                }
                if (self.drag_row.is_some_and(|d| d != i) || self.drag_history.is_some()) && resp.contains_pointer() {
                    ui.painter().line_segment([resp.rect.left_top(), resp.rect.right_top()], Stroke::new(2.5_f32, ACCENT_TEXT()));
                    ui.painter().circle_filled(resp.rect.left_top(), 3.5, ACCENT_TEXT());
                    if released {
                        drop_to = Some(i);
                    }
                }
            }
            // Ligne d'ajout, à l'heure où la playlist se termine.
            let (r, resp) = ui.allocate_exact_size(vec2(w, ROW_H + 2.0), Sense::click());
            let r = r.shrink2(vec2(0.0, 2.0));
            let hov = resp.contains_pointer();
            ui.painter().rect_filled(r, 6.0, if hov { CARD() } else { PANEL() });
            left(ui.painter(), r.with_min_x(r.left() + widths[0]), &fmt_hms(end_time), mono(12.0), MUTED());
            let tr = r.with_min_x(r.left() + widths[..3].iter().sum::<f32>());
            let label = if hints() { tf!("{G_PLUS}  Double-clic gauche pour insérer - clic droit sur un élément pour modifier") } else { tf!("{G_PLUS}  Insérer") };
            left(ui.painter(), tr, &label, reg(12.0), if hov { TEXT() } else { MUTED() });
            if widgets::double_click(ui, &resp) {
                self.w.insert_at = Some(n);
            }
            // La file vidée ou la séquence retirée revient d'ici, même quand il ne reste aucune ligne.
            let gone = self.w.removed.last().map_or(0, |r| r.items.len());
            if gone > 0 && self.drag_row.is_none() {
                let label = if gone == 1 { tf!("{G_UNDO}  Rétablir le dernier objet retiré") } else { tf!("{G_UNDO}  Rétablir {gone} objets") };
                let g = ui.painter().layout_no_wrap(label, bold(12.0), ACCENT_TEXT());
                let b = Rect::from_min_max(pos2(r.right() - g.size().x - 22.0, r.top()), r.max);
                let back = ui.interact(b, ui.id().with("queue_undo"), Sense::click());
                ui.painter().rect_filled(b, 6.0, if back.hovered() { RAISED_HOVER() } else { RAISED() });
                ui.painter().galley(pos2(b.left() + 11.0, b.center().y - g.size().y / 2.0), g, ACCENT_TEXT());
                if back.on_hover_text(t!("Remet à leur place les objets retirés en dernier")).clicked() {
                    self.undo_removed();
                }
            }
            if hov && (self.drag_row.is_some() || self.drag_history.is_some()) {
                ui.painter().line_segment([r.left_top(), r.right_top()], Stroke::new(2.5_f32, ACCENT_TEXT()));
                if released {
                    drop_to = Some(n);
                }
            }
        });
        if released {
            if let (Some(hist_item), Some(to)) = (self.drag_history.take(), drop_to) {
                if !self.engine.block {
                    self.put_in_queue(to, hist_item);
                }
            }
            if let (Some(from), Some(to)) = (self.drag_row, drop_to) {
                self.move_in_queue(from, to);
            }
            self.drag_row = None;
        }
        if let Some((i, a)) = action {
            self.sel = Some(i);
            match a {
                1 => {
                    if let Some(it) = self.db.queue.get(i).filter(|it| it.kind == ItemKind::Comment) {
                        self.w.comment_edit = Some(crate::windows::CommentEdit {
                            at: i,
                            to_editor: false,
                            insert: false,
                            text: it.title.clone(),
                        });
                    } else {
                        self.w.insert_at = Some(i);
                    }
                }
                2 => self.w.modify_at = Some(i),
                3 => {
                    self.remove_queue_at(i);
                }
                _ => {}
            }
        }
    }

    // ------------------------------------------------------------ colonne de droite
    fn info_column(&mut self, ui: &mut Ui) {
        if let Some(user) = self.live_user.clone() {
            let talking = self.engine.live_talk;
            let blink = (ui.input(|i| i.time) * 2.5).sin() > 0.0;
            let (fill, border, text_col, headline) = if talking {
                if blink {
                    (BAD(), BAD(), Color32::WHITE, tf!("● EN DIRECT — {user} PARLE"))
                } else {
                    (Color32::from_rgb(95, 22, 28), BAD(), Color32::WHITE, tf!("● EN DIRECT — {user} PARLE"))
                }
            } else {
                (Color32::from_rgba_unmultiplied(40, 160, 95, 42), OK(), OK(), tf!("● RT Link connecté : {user}"))
            };
            let sub = if talking {
                t!("Micro distant ouvert à l'antenne")
            } else {
                t!("Prêt à prendre le direct")
            };
            egui::Frame::none()
                .fill(fill)
                .stroke(Stroke::new(1.5_f32, border))
                .rounding(8.0)
                .inner_margin(egui::Margin::symmetric(10.0, 8.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new(headline).font(bold(12.5)).color(text_col));
                    ui.horizontal(|ui| {
                        let soft = if talking { Color32::from_rgb(255, 225, 225) } else { SOFT() };
                        ui.label(RichText::new(sub).font(reg(11.0)).color(soft));
                        if let Some(ms) = self.live_latency {
                            // Mêmes couleurs que dans RT Link.
                            let col = if talking { Color32::WHITE } else if ms < 180 { OK() } else if ms < 500 { WARN() } else { BAD() };
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(RichText::new(tf!("Latence : {ms} ms")).font(bold(11.0)).color(col))
                                    .on_hover_text(t!("Retard total de cette personne : réseau, réception de sa voix et retour casque"));
                            });
                        }
                    });
                });
            if talking {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(120));
            }
            ui.add_space(8.0);
        }
        ui.horizontal(|ui| {
            heading(ui, t!("À suivre"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if mini(ui, if self.info_open { G_UP } else { G_DOWN }, t!("Replier ou déplier ce bloc pour agrandir les onglets")) {
                    self.info_open = !self.info_open;
                }
            });
        });
        if self.info_open {
            self.upcoming(ui);
        }
        ui.add_space(4.0);
        let tabs = [
            (RightTab::Histoire, t!("Histoire")),
            (RightTab::Recherche, t!("Recherche")),
        ];
        let w = ui.available_width();
        segmented(ui, &tabs, &mut self.right_tab, w, 2);
        ui.add_space(4.0);
        self.right_content(ui);
    }

    fn upcoming(&mut self, ui: &mut Ui) {
        let now = crate::ntp::now().naive_local();
        let next_pl = crate::upnext::playlist(&self.db, now);
        let next_seq = crate::upnext::ad(&self.db, now);
        let next_ev = next_event(&self.db.events, now);
        let when = |day, time: String| crate::upnext::when(day, now.date(), &time);
        let title_of = |i: Option<&PlaylistItem>| i.map(|i| names(&i.title)).unwrap_or_else(|| (String::new(), "—".into()));
        let obj = self.db.queue.iter().find(|i| i.kind != ItemKind::SequenceMarker);
        let song = self.db.queue.iter().find(|i| i.kind == ItemKind::Song);
        let plain = |s: String| (String::new(), s);
        let dash = || plain("—".to_string());
        let ic = |i: Icon| (glyph(i), widgets::icon_color(i));
        let rows: [((&str, Color32), &str, String, (String, String)); 7] = [
            (obj.map(widgets::item_icon).unwrap_or(ic(Icon::Next)), t!("Objet suivant"), String::new(), title_of(obj)),
            (ic(Icon::Note), t!("Chanson suivante"), String::new(), title_of(song)),
            (ic(Icon::AutoPlay), t!("Playlist actuelle"), String::new(), plain(self.engine.current_playlist.clone())),
            (
                ic(Icon::Repeat),
                t!("Boucle actuelle"),
                String::new(),
                self.engine
                    .looping()
                    .map(|p| plain(p.title.clone()))
                    .unwrap_or_else(|| plain(t!("Aucune").into())),
            ),
            if self.db.settings.playlists_enabled {
                (ic(Icon::EditList), t!("Prochaine playlist"), next_pl.map(|(d, p)| when(d, engine::fmt_hm(p.start_minute))).unwrap_or_default(), next_pl.map(|(_, p)| plain(p.title.clone())).unwrap_or_else(dash))
            } else {
                (ic(Icon::EditList), t!("Prochaine playlist"), String::new(), plain(t!("Playlists désactivées").into()))
            },
            if self.db.settings.sequences_enabled {
                (ic(Icon::Spot), t!("Prochaine publicité"), next_seq.map(|(d, s)| when(d, fmt_hms(s.time as i64))).unwrap_or_default(), next_seq.map(|(_, s)| plain(s.title.clone())).unwrap_or_else(dash))
            } else {
                (ic(Icon::Spot), t!("Prochaine publicité"), String::new(), plain(t!("Publicité désactivée").into()))
            },
            match next_ev {
                _ if !self.db.settings.events_enabled => (ic(Icon::Event), t!("Prochain événement"), String::new(), plain(t!("Événements désactivés").into())),
                Some((e, at)) => (ic(Icon::Event), t!("Prochain événement"), when(now.date() + chrono::Duration::days(at / 86400), fmt_hms(at % 86400)), plain(format!("{} - {}", e.full_name(), e.action.label()))),
                None => (ic(Icon::Event), t!("Prochain événement"), String::new(), dash()),
            },
        ];
        ui.spacing_mut().item_spacing.y = 0.0;
        let total = ui.available_width();
        for (g, label, time, (artist, name)) in rows {
            let (r, resp) = ui.allocate_exact_size(vec2(total, 25.0), Sense::hover());
            let p = ui.painter();
            draw_glyph(p, Rect::from_min_size(r.min, vec2(20.0, 25.0)), g, 14.0);
            left(p, Rect::from_min_size(r.min + vec2(20.0, 0.0), vec2(128.0, 25.0)), label, reg(11.5), MUTED());
            let mut x = r.left() + 142.0;
            if !time.is_empty() {
                p.text(pos2(x + 6.0, r.center().y), Align2::LEFT_CENTER, &time, mono(11.5), ACCENT_TEXT());
                x += 12.0 + time.len() as f32 * 7.0;
            }
            song_cell(p, r.with_min_x(x), &artist, &name, TEXT(), TEXT());
            resp.on_hover_text(if artist.is_empty() { name } else { format!("{artist} - {name}") });
        }
        ui.spacing_mut().item_spacing.y = 6.0;
    }

    fn right_content(&mut self, ui: &mut Ui) {
        match self.right_tab {
            RightTab::Histoire => {
                let mut dragged: Option<LogEntry> = None;
                let mut hist_act: Option<(LogEntry, u8)> = None; // 0 pré-écoute, 1 propriétés, 2 insérer, 3 envoi vers n. 1, 4 copier
                egui::ScrollArea::vertical().id_salt("hist").auto_shrink([false, false]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    if self.db.history.is_empty() {
                        note(ui, t!("Rien n'a encore été diffusé."));
                    } else {
                        small_hint(ui, t!("Glisser ou clic droit pour réinsérer / consulter"));
                    }
                    let n = self.db.history.len();
                    for (j, h) in self.db.history.iter().rev().take(300).enumerate() {
                        let t = chrono::DateTime::from_timestamp(h.when, 0).map(|d| d.with_timezone(&Local).format("%H:%M:%S").to_string()).unwrap_or_default();
                        let (a, s) = names(&h.title);
                        let resp = list_row(ui, ui.id().with(("hist", n - j)), false, Some(kind_icon(h.kind)), (&a, &s), &h.props, &t);
                        let (resp, drag) = widgets::draggable(resp);
                        if drag {
                            dragged = Some(h.clone());
                        }
                        let h_ctx = h.clone();
                        resp.context_menu(|ui| {
                            compact_menu(ui, 190.0);
                            if menu_row(ui, tinted(Icon::Headphones), t!("Pré-écoute"), true) {
                                hist_act = Some((h_ctx.clone(), 0));
                                ui.close_menu();
                            }
                            if menu_row(ui, tinted(Icon::Props), t!("Propriétés"), true) {
                                hist_act = Some((h_ctx.clone(), 1));
                                ui.close_menu();
                            }
                            ui.separator();
                            if menu_row(ui, tinted(Icon::Insert), t!("Insérer"), !self.engine.block) {
                                hist_act = Some((h_ctx.clone(), 2));
                                ui.close_menu();
                            }
                            if menu_row(ui, tinted(Icon::SendTop), t!("Envoi vers n. 1"), !self.engine.block) {
                                hist_act = Some((h_ctx.clone(), 3));
                                ui.close_menu();
                            }
                            ui.separator();
                            if menu_row(ui, tinted(Icon::Copy), t!("Copier"), true) {
                                hist_act = Some((h_ctx.clone(), 4));
                                ui.close_menu();
                            }
                        });
                    }
                });
                if let Some((h, act)) = hist_act {
                    match act {
                        0 | 1 => {
                            let it = self.item_from_history(&h);
                            let play_now = act == 0;
                            if let Some(sid) = it.song_id {
                                if play_now {
                                    self.preview_song(sid);
                                } else {
                                    self.open_song_props(sid);
                                }
                            } else if it.kind == ItemKind::Jingle {
                                self.open_jingle_item_props(&it, play_now);
                            } else if it.kind == ItemKind::Stream {
                                self.open_stream(it.stream_id, play_now);
                            } else {
                                // Fichier absent de la base : propriétés reconstituées depuis l'historique.
                                let mut ps = crate::editors::PropsState::new(Song {
                                    title: it.title,
                                    path: it.path,
                                    duration: it.marks.end,
                                    marks: it.marks,
                                    fade_out: it.fade_out,
                                    lufs: it.lufs,
                                    peak: it.peak,
                                    ..Default::default()
                                });
                                if play_now {
                                    ps.preview.play(&self.monitor, &ps.song.path, ps.song.marks.start);
                                }
                                self.w.props = Some(ps);
                            }
                        }
                        2 | 3 if self.queue_locked() => {}
                        2 => {
                            let item = self.item_from_history(&h);
                            self.put_in_queue(self.sel.unwrap_or(self.db.queue.len()), item);
                            self.status = tf!("Réinséré : {}", h.title);
                        }
                        3 => {
                            let item = self.item_from_history(&h);
                            self.put_in_queue(self.engine.next_place(&self.db.queue), item);
                            self.status = tf!("Envoyé vers n. 1 : {}", h.title);
                        }
                        4 => {
                            let item = self.item_from_history(&h);
                            self.clipboard = Some(item);
                            self.status = tf!("Copié : {}", h.title);
                        }
                        _ => {}
                    }
                }
                if let Some(h) = dragged {
                    let item = self.item_from_history(&h);
                    self.drag_history = Some(item);
                }
                if let Some(ref item) = self.drag_history {
                    if let Some(pt) = ui.ctx().pointer_interact_pos() {
                        let lp = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("hist_ghost")));
                        let g = lp.layout_no_wrap(item.title.clone(), bold(11.5), TEXT());
                        let br = Rect::from_min_size(pt + vec2(12.0, -10.0), g.size() + vec2(16.0, 8.0));
                        lp.rect_filled(br, 6.0, SEL_ROW());
                        lp.rect_stroke(br, 6.0, Stroke::new(1.0_f32, ACCENT_TEXT()));
                        lp.galley(br.min + vec2(8.0, 4.0), g, TEXT());
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                    }
                }
            }
            RightTab::Recherche => {
                if !self.folder_index_started {
                    self.refresh_folder_index();
                }
                let w = ui.available_width();
                let mut do_refresh = false;
                let rot = self.search_rotation();
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    field(ui, &mut self.search, (w - 34.0).max(100.0), t!("Interprète, titre ou fichier"), false);
                    let busy = self.folder_index_rx.is_some();
                    if btn(ui, Look::Neutral, if busy { "…" } else { "↻" }, vec2(28.0, 28.0), !busy)
                        .on_hover_text(t!("Actualiser l'index des dossiers audio"))
                        .clicked()
                    {
                        do_refresh = true;
                    }
                });
                check(ui, &mut self.w.hide_clashes, t!("Masquer les chansons en conflit de rotation"));
                if do_refresh {
                    self.refresh_folder_index();
                }
                let q = crate::width::fold(&self.search);
                let mut known_paths = std::collections::HashSet::new();
                // Toute la base est parcourue : seulement quand la demande change, puis deux fois par seconde.
                let key = (q.clone(), self.w.hide_clashes);
                let fresh = self.w.found.take().filter(|f| f.key == key && f.at.elapsed().as_millis() < 500);
                let found = if let Some(f) = fresh {
                    f
                } else if q.chars().count() < 2 {
                    Found { key, at: std::time::Instant::now(), songs: vec![], jingles: vec![], files: vec![] }
                } else {
                    let s: Vec<(u64, String, String, f64)> = self
                        .db
                        .songs
                        .iter()
                        .filter(|s| {
                            crate::width::fold(&s.artist).contains(&q)
                                || crate::width::fold(&s.title).contains(&q)
                                || crate::width::fold(&s.path).contains(&q)
                        })
                        .filter(|s| {
                            // Masquée, elle ne doit pas revenir plus bas comme simple fichier.
                            known_paths.insert(s.path.to_lowercase());
                            !self.w.hide_clashes || !rot.has(s.id)
                        })
                        .take(120)
                        .map(|s| (s.id, s.artist.clone(), s.title.clone(), s.marks.end - s.marks.start))
                        .collect();
                    let j: Vec<Jingle> = self
                        .db
                        .jingles
                        .iter()
                        .filter(|j| {
                            crate::width::fold(&j.title).contains(&q)
                                || crate::width::fold(&j.group).contains(&q)
                                || crate::width::fold(&j.path).contains(&q)
                        })
                        .take(60)
                        .cloned()
                        .map(|j| {
                            known_paths.insert(j.path.to_lowercase());
                            j
                        })
                        .collect();
                    let f: Vec<(String, String)> = self
                        .folder_index
                        .iter()
                        .filter(|(name, path)| {
                            !known_paths.contains(&path.to_lowercase())
                                && (crate::width::fold(&name).contains(&q) || crate::width::fold(&path).contains(&q))
                        })
                        .take(120)
                        .cloned()
                        .collect();
                    Found { key, at: std::time::Instant::now(), songs: s, jingles: j, files: f }
                };
                small_hint(ui, t!("Double-clic pour ajouter à la fin de la playlist"));
                egui::ScrollArea::vertical().id_salt("rech_list").auto_shrink([false, false]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for (id, a, t, d) in &found.songs {
                        let (id, d) = (*id, *d);
                        let red = rot.has(id).then_some(crate::clash::RED());
                        let (glyph, tint) = kind_icon(ItemKind::Song);
                        let mut resp = widgets::list_row_ink(ui, ui.id().with(("found_s", id)), false, Some((glyph, red.unwrap_or(tint))), (a, t), "", &dur(d), &[], red);
                        if red.is_some() {
                            resp = resp.on_hover_ui_at_pointer(|ui| rot.tip(ui, id));
                        }
                        if widgets::double_click(ui, &resp) {
                            self.add_song_to_queue(id, None);
                        }
                    }
                    for j in &found.jingles {
                        let resp = list_row(ui, ui.id().with(("found_j", j.id)), false, Some(kind_icon(ItemKind::Jingle)), ("", &j.title), &j.group, &dur(j.length()));
                        if widgets::double_click(ui, &resp) && !self.queue_locked() {
                            let (uid, j) = (self.db.new_id(), j.clone());
                            self.db.queue.push(PlaylistItem {
                                uid,
                                kind: ItemKind::Jingle,
                                title: j.title,
                                path: j.path,
                                marks: j.marks,
                                fade_out: j.fade_out,
                                volume: j.volume,
                                note: j.group,
                                lufs: j.lufs,
                                peak: j.peak,
                                ..Default::default()
                            });
                        }
                    }
                    for (name, path) in &found.files {
                        let resp = list_row(ui, ui.id().with(("found_f", path)), false, Some(kind_icon(ItemKind::File)), ("", name), t!("Dossier"), "");
                        if widgets::double_click(ui, &resp) && !self.queue_locked() {
                            let d = crate::audio::quick_duration(path).unwrap_or(0.0);
                            let uid = self.db.new_id();
                            self.db.queue.push(PlaylistItem {
                                uid,
                                kind: ItemKind::File,
                                title: name.clone(),
                                path: path.clone(),
                                marks: Marks { end: d, ..Default::default() },
                                ..Default::default()
                            });
                        }
                    }
                });
                self.w.found = Some(found);
            }
        }
    }

    /// Vert : le serveur reçoit le son. Jaune : connexion en cours. Rouge : il ne le reçoit pas.
    pub(crate) fn encoder_color(&self, i: usize) -> Color32 {
        use crate::source::State;
        match self.encoders.get(i).and_then(|e| e.as_ref()).map(|e| e.link.state()) {
            None if self.enc_watch.retry.contains_key(&i) => BAD(),
            None => FAINT(),
            Some(State::Connected) => OK(),
            Some(State::Connecting) => CAUTION(),
            Some(State::Failed) => BAD(),
        }
    }

    fn webcast_tab(&mut self, ui: &mut Ui) {
        heading(ui, t!("Encodeurs"));
        let codecs = crate::ffmpeg::Codecs::of(&self.db.webcast.ffmpeg);
        for i in 0..self.db.webcast.encoders.len() {
            let c = self.db.webcast.encoders[i].clone();
            let running = self.encoder_on(i);
            let lack = codecs.error(c.codec).filter(|_| !running);
            let (mut toggle, mut again) = (false, false);
            let dot = self.encoder_color(i);
            egui::Frame::none().fill(CARD()).rounding(8.0).inner_margin(8.0).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("●").color(dot));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (l, look) = if running { (t!("Arrêter"), Look::Danger) } else { (t!("Démarrer"), Look::Neutral) };
                        toggle = btn(ui, look, l, vec2(74.0, 28.0), lack.is_none()).clicked();
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 1.0;
                                ui.add(egui::Label::new(RichText::new(format!("{} - {}", i + 1, c.kind.label())).font(bold(12.0)).color(TEXT())).truncate());
                                ui.add(egui::Label::new(RichText::new(format!("{}  ·  {}", c.profile(), c.server())).font(reg(11.0)).color(MUTED())).truncate());
                            });
                        });
                    });
                });
                if let Some(e) = &lack {
                    ui.add(egui::Label::new(RichText::new(e).font(reg(11.5)).color(BAD())).wrap());
                }
                if let Some(t) = self.encoder_waiting(i) {
                    ui.add(egui::Label::new(RichText::new(t).font(bold(11.5)).color(dot)).wrap());
                }
                if let Some(Some(r)) = self.encoders.get(i) {
                    let st = r.link.text.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    ui.add(egui::Label::new(RichText::new(st).font(bold(11.5)).color(dot)).wrap());
                    again = r.outdated(&c, &self.db.webcast) && restart_button(ui);
                    let kb = r.bytes.load(std::sync::atomic::Ordering::Relaxed) / 1024;
                    if c.apply_dsp {
                        vst_status(ui, &self.bus.vst);
                    }
                    if c.kind == crate::streaming::ServerKind::Internal {
                        note(ui, &tf!("{} Ko envoyés — {} auditeur(s)", kb, r.listeners.load(std::sync::atomic::Ordering::Relaxed)));
                    } else {
                        note(ui, &tf!("{} Ko envoyés", kb));
                    }
                }
            });
            if toggle || again {
                if running {
                    self.stop_encoder(i);
                }
                if again || !running {
                    self.start_encoder(i);
                }
            }
        }
        ui.add_space(6.0);
        heading(ui, t!("Pige"));
        let running = self.logger.is_some();
        if let Some(l) = &self.logger {
            note(ui, &l.status.lock().unwrap_or_else(|e| e.into_inner()).clone());
            if self.db.webcast.logger.apply_dsp {
                vst_status(ui, &self.bus.vst);
            }
            note(ui, &l.current_file.lock().unwrap_or_else(|e| e.into_inner()).clone());
        }
        let lack = codecs.file_error(self.db.webcast.logger.codec).filter(|_| !running);
        if let Some(e) = &lack {
            ui.add(egui::Label::new(RichText::new(e).font(reg(11.5)).color(BAD())).wrap());
        }
        ui.horizontal(|ui| {
            if running {
                if btn(ui, Look::Danger, t!("Arrêter la pige"), vec2(0.0, 30.0), true).clicked() {
                    self.logger = None;
                }
            } else if btn(ui, Look::Neutral, t!("Démarrer la pige"), vec2(0.0, 30.0), lack.is_none()).clicked() {
                self.start_logger();
            }
            if btn(ui, Look::Ghost, &tf!("{G_GEAR}  Configuration Webcast"), vec2(0.0, 30.0), true).clicked() {
                self.open_config(CfgPage::Encoders);
            }
        });
    }

    fn stats_tab(&mut self, ui: &mut Ui) {
        let start = crate::ntp::now().timestamp() - crate::ntp::now().num_seconds_from_midnight() as i64;
        let line = |ui: &mut Ui, label: &str, value: String| {
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width() - 8.0, 22.0), Sense::hover());
            left(ui.painter(), r.with_max_x(r.right() - 50.0), label, reg(12.5), SOFT());
            cell(ui.painter(), r, &value, mono(12.0), TEXT(), Align2::RIGHT_CENTER);
            r
        };
        ui.spacing_mut().item_spacing.y = 0.0;
        line(ui, t!("Chansons"), self.db.songs.len().to_string());
        line(ui, t!("Diffusions aujourd'hui"), self.db.history.iter().filter(|h| h.when >= start).count().to_string());
        line(ui, t!("Publicités diffusées"), self.db.spot_log.len().to_string());
        ui.add_space(10.0);
        heading(ui, t!("Par catégorie"));
        ui.add_space(4.0);
        let counts: Vec<(String, usize)> = self.db.settings.categories.iter().map(|c| (c.clone(), self.db.songs.iter().filter(|s| s.category == *c).count())).collect();
        let max = counts.iter().map(|c| c.1).max().unwrap_or(0).max(1);
        for (c, n) in counts {
            let r = line(ui, &c, n.to_string());
            let track = Rect::from_min_max(pos2(r.left() + 6.0, r.bottom() - 3.0), pos2(r.right() - 6.0, r.bottom() - 1.0));
            ui.painter().rect_filled(track, 1.0, FIELD());
            ui.painter().rect_filled(track.with_max_x(track.left() + track.width() * n as f32 / max as f32), 1.0, ACCENT());
        }
        ui.add_space(10.0);
        heading(ui, t!("Les plus diffusées"));
        ui.add_space(4.0);
        let mut v: Vec<&Song> = self.db.songs.iter().filter(|s| s.plays > 0).collect();
        v.sort_by(|a, b| b.plays.cmp(&a.plays));
        if v.is_empty() {
            note(ui, t!("Aucune diffusion comptée pour l'instant."));
        }
        for s in v.iter().take(10) {
            line(ui, &s.display(), format!("× {}", s.plays));
        }
    }

    fn live_mixer(&mut self, ui: &mut Ui) {
        let w = ui.available_width();
        form(ui, t!("Source"), |ui| {
            let mut dev = self.db.settings.input_device.clone();
            egui::ComboBox::from_id_salt("live_src").selected_text(dev.clone()).width(w).truncate().show_ui(ui, |ui| {
                for d in crate::audio::input_devices() {
                    ui.selectable_value(&mut dev, d.clone(), d);
                }
            });
            self.db.settings.input_device = dev;
        });
        ui.horizontal(|ui| {
            let size = vec2((w - 16.0) / 3.0, 54.0);
            let armed = self.recorder.is_armed();
            if tile(ui, size, Icon::Mic, t!("Parler"), if armed { Tile::Live } else { Tile::Idle }, t!("Ouvre ou ferme le micro")) {
                if armed {
                    self.recorder.disarm();
                } else {
                    let d = self.db.settings.input_device.clone();
                    self.recorder.arm(&d);
                }
            }
            if tile(ui, size, Icon::Antenna, t!("EN DIRECT"), if self.engine.mode == Mode::Manual { Tile::On } else { Tile::Idle }, t!("Passe la diffusion en manuel")) {
                self.engine.set_mode(Mode::Manual);
            }
            if tile(ui, size, Icon::SendTop, t!("Envoi vers n. 1"), Tile::Idle, t!("Place l'objet choisi en tête de playlist")) {
                self.bottom_action(0);
            }
        });
        // Volume de fond.
        let (r, resp) = ui.allocate_exact_size(vec2(w, 44.0), Sense::click_and_drag());
        let (x0, x1, y) = (r.left() + 12.0, r.right() - 12.0, r.bottom() - 13.0);
        if resp.dragged() || resp.clicked() {
            if let Some(q) = resp.interact_pointer_pos() {
                self.db.settings.bg_volume = (((q.x - x0) / (x1 - x0)).clamp(0.0, 1.0) * 100.0).round() as _;
                self.engine.vol_bed = None;
            }
        }
        // Celui d'une action, tant qu'elle dure.
        let vol = self.engine.bed_volume(&self.db.settings);
        let p = ui.painter().clone();
        p.rect_filled(r, 8.0, CARD());
        let top = Rect::from_min_size(r.min + vec2(6.0, 4.0), vec2(w - 12.0, 18.0));
        left(&p, top, t!("Volume de fond pendant la conversation"), reg(11.0), MUTED());
        cell(&p, top, &vol.to_string(), mono(12.0), TEXT(), Align2::RIGHT_CENTER);
        let x = x0 + (x1 - x0) * vol as f32 / 100.0;
        p.rect_filled(Rect::from_x_y_ranges(x0..=x1, (y - 2.0)..=(y + 2.0)), 2.0, FIELD());
        p.rect_filled(Rect::from_x_y_ranges(x0..=x, (y - 2.0)..=(y + 2.0)), 2.0, ACCENT());
        p.circle_filled(pos2(x, y), 6.5, TEXT());

        // Table de mixage.
        self.mixer[0] = self.db.settings.master_volume as f32 / 100.0;
        let (r, _) = ui.allocate_exact_size(vec2(w, (ui.available_height() - 4.0).max(190.0)), Sense::hover());
        p.rect_filled(r, 8.0, CARD());
        let fw = r.width() / 6.0;
        let track_h = r.height() - 108.0;
        for (i, name) in [t!("Musique"), "EXT1", "EXT2", "EXT3", "EXT4", t!("LIVE")].into_iter().enumerate() {
            let strip = Rect::from_min_size(pos2(r.left() + fw * i as f32, r.top()), vec2(fw, r.height()));
            center(&p, Rect::from_min_size(strip.min + vec2(0.0, 5.0), vec2(fw, 16.0)), name, bold(10.5), SOFT());
            let track = Rect::from_center_size(pos2(strip.center().x, strip.top() + 32.0 + track_h / 2.0), vec2(5.0, track_h));
            for t in 0..=10 {
                let y = track.top() + track_h * t as f32 / 10.0;
                p.line_segment([pos2(track.left() - 9.0, y), pos2(track.left() - 4.0, y)], Stroke::new(1.0_f32, FAINT()));
            }
            p.rect_filled(track, 2.5, FIELD());
            let resp = ui.interact(track.expand2(vec2(fw / 2.0 - 4.0, 8.0)), ui.id().with(("fader", i)), Sense::click_and_drag());
            if resp.dragged() || resp.clicked() {
                if let Some(q) = resp.interact_pointer_pos() {
                    self.mixer[i] = (1.0 - (q.y - track.top()) / track_h).clamp(0.0, 1.0);
                    if i == 0 {
                        self.db.settings.master_volume = (self.mixer[0] * 100.0).round() as u8;
                    }
                }
            }
            let live = i == 0 || (self.mixer_on[i] && !self.mixer_mute[i]);
            let ky = track.top() + track_h * (1.0 - self.mixer[i]);
            p.rect_filled(track.with_min_y(ky), 2.5, if live { ACCENT() } else { FAINT() });
            let knob = Rect::from_center_size(pos2(track.center().x, ky), vec2(26.0, 13.0));
            p.rect_filled(knob, 3.0, if resp.hovered() || resp.dragged() { Color32::WHITE } else { SOFT() });
            p.line_segment([pos2(knob.left() + 4.0, ky), pos2(knob.right() - 4.0, ky)], Stroke::new(1.5_f32, BG()));
            let by = track.bottom() + 12.0;
            p.text(pos2(strip.center().x, by + 6.0), Align2::CENTER_CENTER, format!("{:.0}", self.mixer[i] * 100.0), mono(10.5), if live { TEXT() } else { FAINT() });
            if i == 0 {
                continue;
            }
            for (row, lab) in [t!("On"), t!("Mute")].into_iter().enumerate() {
                let st = if row == 0 { self.mixer_on[i] } else { self.mixer_mute[i] };
                let br = Rect::from_min_size(pos2(strip.left() + 5.0, by + 16.0 + row as f32 * 23.0), vec2(fw - 10.0, 20.0));
                let resp = ui.interact(br, ui.id().with(("mx", i, row)), Sense::click());
                let (bg, fg) = match (st, row) {
                    (true, 0) => (OUTRO().0, OUTRO().1),
                    (true, _) => (REC(), Color32::WHITE),
                    _ => (if resp.hovered() { RAISED_HOVER() } else { RAISED() }, MUTED()),
                };
                p.rect_filled(br, 5.0, bg);
                center(&p, br, lab, bold(10.5), fg);
                if resp.clicked() {
                    let flag = if row == 0 { &mut self.mixer_on[i] } else { &mut self.mixer_mute[i] };
                    *flag = !*flag;
                }
            }
        }
    }
}

/// Pochette dessinée : un disque dont l'étiquette prend une teinte tirée du titre.
pub fn draw_cover(p: &egui::Painter, r: Rect, title: Option<&str>) {
    p.rect_filled(r, 8.0, CARD());
    let c = r.center();
    let rad = r.width() * 0.42;
    p.circle_filled(c, rad, FIELD());
    for k in 1..6 {
        p.circle_stroke(c, rad * (0.42 + 0.1 * k as f32), Stroke::new(1.0_f32, PANEL()));
    }
    let label: Color32 = match title {
        Some(t) => egui::ecolor::Hsva::new((hash_str(t) % 360) as f32 / 360.0, 0.45, 0.8, 1.0).into(),
        None => RAISED(),
    };
    p.circle_filled(c, rad * 0.38, label);
    p.circle_filled(c, rad * 0.07, FIELD());
}

/// Charge et met en cache la pochette embarquée du titre en cours de lecture.
pub fn cached_cover_tex(ctx: &egui::Context, path: &str) -> Option<egui::TextureHandle> {
    if path.is_empty() {
        return None;
    }
    let key = egui::Id::new("now_playing_cover_tex");
    if let Some((cached_path, cached_tex)) = ctx.data(|d| d.get_temp::<(String, Option<egui::TextureHandle>)>(key)) {
        if cached_path == path {
            return cached_tex;
        }
    }
    let tex = extract_cover_bytes(path).and_then(|bytes| {
        let img = image::load_from_memory(&bytes).ok()?;
        let rgba = img.thumbnail(192, 192).to_rgba8();
        let size = [rgba.width() as usize, rgba.height() as usize];
        let ci = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
        Some(ctx.load_texture("now_playing_cover", ci, egui::TextureOptions::LINEAR))
    });
    ctx.data_mut(|d| d.insert_temp(key, (path.to_string(), tex.clone())));
    tex
}

fn synchsafe_u32(b: &[u8]) -> usize {
    ((b[0] as usize & 0x7F) << 21)
        | ((b[1] as usize & 0x7F) << 14)
        | ((b[2] as usize & 0x7F) << 7)
        | (b[3] as usize & 0x7F)
}

/// Extrait l'image embarquée depuis les tags ID3v2 (MP3 : APIC/PIC) ou FLAC (PICTURE).
pub(crate) fn extract_cover_bytes(path: &str) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).ok()?;
    let mut head = [0u8; 10];
    f.read_exact(&mut head).ok()?;

    // ID3v2 (MP3, etc.)
    if &head[0..3] == b"ID3" {
        let ver = head[3];
        let tag_size = synchsafe_u32(&head[6..10]).min(4 * 1024 * 1024);
        let mut buf = vec![0u8; tag_size];
        let read = f.read(&mut buf).ok()?;
        buf.truncate(read);
        let mut i = 0usize;
        // Saute l'en-tête étendu éventuel (bit 6).
        if head[5] & 0x40 != 0 && buf.len() >= 4 {
            let ext_sz = if ver == 4 {
                synchsafe_u32(&buf[0..4])
            } else {
                u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize + 4
            };
            i = ext_sz.min(buf.len());
        }
        while i + 10 <= buf.len() {
            if buf[i] == 0 {
                break;
            }
            if ver == 2 {
                if i + 6 > buf.len() {
                    break;
                }
                let id = &buf[i..i + 3];
                let sz = ((buf[i + 3] as usize) << 16) | ((buf[i + 4] as usize) << 8) | buf[i + 5] as usize;
                i += 6;
                if sz == 0 || i + sz > buf.len() {
                    break;
                }
                if id == b"PIC" && sz > 6 {
                    let frame = &buf[i..i + sz];
                    let enc = frame[0];
                    let mut j = 4; // encoding (1) + image format (3)
                    if j < frame.len() {
                        j += 1; // picture type
                        j = skip_id3_text(frame, j, enc);
                        if j < frame.len() {
                            return Some(frame[j..].to_vec());
                        }
                    }
                }
                i += sz;
            } else {
                let id = &buf[i..i + 4];
                let sz = if ver == 4 {
                    synchsafe_u32(&buf[i + 4..i + 8])
                } else {
                    u32::from_be_bytes([buf[i + 4], buf[i + 5], buf[i + 6], buf[i + 7]]) as usize
                };
                i += 10;
                if sz == 0 || i + sz > buf.len() {
                    break;
                }
                if id == b"APIC" && sz > 4 {
                    let frame = &buf[i..i + sz];
                    let enc = frame[0];
                    let mut j = 1;
                    // MIME (ASCII terminé par 0x00)
                    while j < frame.len() && frame[j] != 0 {
                        j += 1;
                    }
                    j = (j + 1).min(frame.len());
                    if j < frame.len() {
                        j += 1; // picture type
                        j = skip_id3_text(frame, j, enc);
                        if j < frame.len() {
                            return Some(frame[j..].to_vec());
                        }
                    }
                }
                i += sz;
            }
        }
        return None;
    }

    // FLAC (bloc metadata type 6 = PICTURE)
    if &head[0..4] == b"fLaC" {
        let mut cursor = 4usize;
        let mut buf = vec![0u8; 4 * 1024 * 1024];
        let mut len = head.len();
        buf[..len].copy_from_slice(&head);
        let more = f.read(&mut buf[len..]).ok().unwrap_or(0);
        len += more;
        buf.truncate(len);
        while cursor + 4 <= buf.len() {
            let is_last = (buf[cursor] & 0x80) != 0;
            let btype = buf[cursor] & 0x7F;
            let bsz = ((buf[cursor + 1] as usize) << 16) | ((buf[cursor + 2] as usize) << 8) | buf[cursor + 3] as usize;
            cursor += 4;
            if cursor + bsz > buf.len() {
                break;
            }
            if btype == 6 {
                let d = &buf[cursor..cursor + bsz];
                if d.len() >= 32 {
                    let mut j = 4; // picture type
                    let mime_len = u32::from_be_bytes([d[j], d[j + 1], d[j + 2], d[j + 3]]) as usize;
                    j += 4 + mime_len;
                    if j + 4 <= d.len() {
                        let desc_len = u32::from_be_bytes([d[j], d[j + 1], d[j + 2], d[j + 3]]) as usize;
                        j += 4 + desc_len + 16; // width, height, depth, colors
                        if j + 4 <= d.len() {
                            let img_len = u32::from_be_bytes([d[j], d[j + 1], d[j + 2], d[j + 3]]) as usize;
                            j += 4;
                            if j + img_len <= d.len() {
                                return Some(d[j..j + img_len].to_vec());
                            }
                        }
                    }
                }
            }
            cursor += bsz;
            if is_last {
                break;
            }
        }
    }
    None
}

fn skip_id3_text(data: &[u8], mut j: usize, enc: u8) -> usize {
    if enc == 1 || enc == 2 {
        // UTF-16 : terminé par 0x00 0x00 sur frontière de 2 octets.
        while j + 1 < data.len() {
            if data[j] == 0 && data[j + 1] == 0 {
                return j + 2;
            }
            j += 2;
        }
        data.len()
    } else {
        // ISO-8859-1 / UTF-8 : terminé par 0x00.
        while j < data.len() && data[j] != 0 {
            j += 1;
        }
        (j + 1).min(data.len())
    }
}

/// Un encodeur en marche garde ses anciens réglages : bouton pour prendre les nouveaux.
pub(crate) fn restart_button(ui: &mut Ui) -> bool {
    ui.add(egui::Label::new(RichText::new(t!("Réglages modifiés : l'encodeur tourne encore avec les anciens.")).font(reg(11.5)).color(CAUTION())).wrap());
    push(ui, t!("Reconnecter avec les nouveaux réglages"))
}
