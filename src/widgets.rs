//! Éléments dessinés : icônes, tuiles, niveaux, forme d'onde, grilles.

use crate::theme::*;
use egui::{pos2, vec2, Align2, Color32, Painter, Rect, Response, Sense, Stroke, Ui, Vec2};

// ---------------------------------------------------------------- icônes

#[derive(Clone, Copy, PartialEq)]
pub enum Icon {
    PlayAll,
    AutoPlay,
    Automatic,
    Gear,
    Pause,
    Stop,
    Next,
    SendTop,
    Cross,
    Cart,
    LoadList,
    Note,
    Clock,
    Dice,
    Shuffle,
    SkipIntro,
    LoopIntro,
    IgnoreMix,
    Refrain,
    Lock,
    Repeat,
    EditList,
    Spot,
    Mic,
    Antenna,
    Record,
    Play,
    Save,
    Editor,
    Insert,
    File,
    Copy,
    Paste,
    Props,
    Bed,
    Overlay,
    Headphones,
    Event,
    Generator,
    Command,
    Delay,
    Download,
    Stream,
    News,
}

pub fn glyph(ic: Icon) -> &'static str {
    match ic {
        Icon::PlayAll | Icon::Play => "\u{e3d0}",
        Icon::AutoPlay => "\u{e6aa}",
        Icon::Automatic => "\u{e634}",
        Icon::Gear => "\u{e270}",
        Icon::Pause => "\u{e39e}",
        Icon::Stop => "\u{e46c}",
        Icon::Next => "\u{e5a6}",
        Icon::SendTop => "\u{e066}",
        Icon::Cross => "\u{e4a6}",
        Icon::Cart => "\u{e464}",
        Icon::LoadList => "\u{e256}",
        Icon::Note => "\u{e340}",
        Icon::Clock => "\u{e19a}",
        Icon::Dice => "\u{e1ee}",
        Icon::Shuffle => "\u{e422}",
        Icon::SkipIntro => "\u{e6a6}",
        Icon::LoopIntro => "\u{e3f8}",
        Icon::IgnoreMix => "\u{e3de}",
        // Ajoutée à la police : la note des chansons, coupée des deux côtés.
        Icon::Refrain => "\u{f000}",
        Icon::Lock => "\u{e2fa}",
        Icon::Repeat => "\u{e3f6}",
        Icon::EditList => "\u{e2f2}",
        Icon::Spot => "\u{e324}",
        Icon::Mic => "\u{e326}",
        Icon::Antenna => "\u{e0f2}",
        Icon::Record => "\u{e3ee}",
        Icon::Save => "\u{e248}",
        Icon::Editor => "\u{e802}",
        Icon::Insert => "\u{e3d6}",
        Icon::File => "\u{ea20}",
        Icon::Copy => "\u{e1ca}",
        Icon::Paste => "\u{e196}",
        Icon::Props => "\u{e434}",
        Icon::Bed => "\u{e468}",
        Icon::Overlay => "\u{edf6}",
        Icon::Headphones => "\u{e2a6}",
        Icon::Event => "\u{e006}",
        Icon::Generator => "\u{e6b6}",
        Icon::Command => "\u{eae8}",
        Icon::Delay => "\u{e492}",
        Icon::Download => "\u{e20c}",
        Icon::Stream => "\u{e288}",
        Icon::News => "\u{e344}",
    }
}

pub fn icon_color(ic: Icon) -> Color32 {
    match ic {
        Icon::Note => K_SONG(),
        Icon::Shuffle => K_RANDOM(),
        Icon::Dice | Icon::Cart => K_JINGLE(),
        Icon::Mic | Icon::News => K_VOICE(),
        Icon::File | Icon::Bed | Icon::Overlay | Icon::Editor | Icon::Stream => K_AUDIO(),
        Icon::Event => K_EVENT(),
        Icon::Clock | Icon::Spot | Icon::Delay | Icon::Command => WARN(),
        Icon::Record | Icon::Cross | Icon::Stop => BAD(),
        _ => SOFT(),
    }
}

/// Icône et couleur d'un type d'objet de playlist.
pub fn kind_icon(kind: crate::model::ItemKind) -> (&'static str, Color32) {
    use crate::model::ItemKind as K;
    let ic = match kind {
        K::Song => Icon::Note,
        K::File => Icon::File,
        K::Jingle => Icon::Cart,
        K::Spot => Icon::Spot,
        K::VoiceTrack | K::VoiceIntro | K::VoiceOutro => Icon::Mic,
        K::Bed => Icon::Bed,
        K::Overlay => Icon::Overlay,
        K::Delay => Icon::Delay,
        K::Command => Icon::Command,
        K::TimeAnnounce | K::SequenceMarker => Icon::Clock,
        K::Stream => Icon::Stream,
        K::Template => Icon::LoadList,
        K::Comment => Icon::EditList,
    };
    (glyph(ic), icon_color(ic))
}

/// Le même pour une ligne de playlist : un refrain a la sienne.
pub fn item_icon(it: &crate::model::PlaylistItem) -> (&'static str, Color32) {
    if it.refrain { (glyph(Icon::Refrain), K_SONG()) } else { kind_icon(it.kind) }
}

pub fn draw_glyph(p: &Painter, r: Rect, (g, c): (&str, Color32), size: f32) {
    p.text(r.center(), Align2::CENTER_CENTER, g, icons(size), c);
}

// ---------------------------------------------------------------- tuiles

#[derive(Clone, Copy, PartialEq)]
pub enum Tile {
    Idle,
    /// Bascule enclenchée.
    On,
    /// Enregistrement ou micro ouvert.
    Live,
    Disabled,
}

/// Icône pleine au-dessus d'un libellé.
pub fn tile(ui: &mut Ui, size: Vec2, ic: Icon, label: &str, state: Tile, tip: &str) -> bool {
    let on = state != Tile::Disabled;
    let (r, resp) = ui.allocate_exact_size(size, if on { Sense::click() } else { Sense::hover() });
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, on, label));
    let hov = resp.hovered() && on;
    let (fill, gc, tc) = match state {
        Tile::Idle => (if hov { RAISED_HOVER() } else { RAISED() }, icon_color(ic), TEXT()),
        Tile::On => (SEL_ROW(), ACCENT_TEXT(), TEXT()),
        Tile::Live => (if hov { REC_HOVER() } else { REC() }, Color32::WHITE, Color32::WHITE),
        Tile::Disabled => (CARD(), FAINT(), FAINT()),
    };
    let p = ui.painter();
    p.rect_filled(r, 8.0, fill);
    if state == Tile::On || resp.has_focus() {
        p.rect_stroke(r.shrink(0.75), 8.0, Stroke::new(1.5_f32, ACCENT_TEXT()));
    }
    // Tuile basse : l'icône passe à gauche du libellé.
    if size.y < 44.0 {
        let g = p.layout_no_wrap(label.to_owned(), reg(11.5), tc);
        let x = r.center().x - (g.size().x + 24.0) / 2.0;
        p.text(pos2(x + 8.0, r.center().y), Align2::CENTER_CENTER, glyph(ic), icons(16.0), gc);
        p.galley(pos2(x + 24.0, r.center().y - g.size().y / 2.0), g, tc);
        let clicked = resp.clicked() && on;
        if !tip.is_empty() {
            resp.on_hover_text(tip);
        }
        return clicked;
    }
    p.text(pos2(r.center().x, r.top() + size.y * 0.37), Align2::CENTER_CENTER, glyph(ic), icons(size.y * 0.36), gc);
    let lr = Rect::from_min_max(pos2(r.left() + 3.0, r.bottom() - size.y * 0.37), pos2(r.right() - 3.0, r.bottom() - 4.0));
    let font = |s| if matches!(state, Tile::Live) { bold(s) } else { reg(s) };
    // Un libellé long est réduit plutôt que tronqué.
    let w = p.layout_no_wrap(label.to_owned(), font(11.5), tc).size().x;
    let s = (11.5 * (lr.width() - 3.0) / w.max(1.0)).clamp(9.5, 11.5);
    center(p, lr, label, font(s), tc);
    let clicked = resp.clicked() && on;
    if !tip.is_empty() {
        resp.on_hover_text(tip);
    }
    clicked
}

/// Prépare un menu compact : largeur fixe et lignes serrées.
pub fn compact_menu(ui: &mut Ui, w: f32) {
    ui.set_width(w);
    ui.spacing_mut().item_spacing.y = 0.0;
}

/// Hauteur d'une ligne de menu.
pub const MENU_H: f32 = 24.0;

/// Ligne de menu : petite icône puis libellé, sur toute la largeur. Vrai si cliquée.
/// Sans la permission (voir `lock`), un cadenas remplace l'icône.
pub fn menu_row(ui: &mut Ui, (g, c): (&str, Color32), label: &str, enabled: impl Into<crate::lock::Gate>) -> bool {
    let gate = enabled.into();
    let enabled = gate.ok();
    let g = if gate.open { g } else { crate::lock::padlock() };
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), MENU_H), if enabled { Sense::click() } else { Sense::hover() });
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    let p = ui.painter();
    if enabled && (resp.hovered() || resp.has_focus()) {
        p.rect_filled(r, 5.0, RAISED());
    }
    let (gc, tc) = if enabled { (c, TEXT()) } else { (FAINT(), FAINT()) };
    draw_glyph(p, Rect::from_min_size(r.min, vec2(26.0, MENU_H)), (g, gc), 14.0);
    left(p, r.with_min_x(r.left() + 22.0), label, reg(12.0), tc);
    if gate.open {
        resp.clicked()
    } else {
        resp.on_hover_text(crate::lock::why()).clicked()
    }
}

/// Icône et couleur, pour [`menu_row`].
pub fn tinted(ic: Icon) -> (&'static str, Color32) {
    (glyph(ic), icon_color(ic))
}

/// Point d'état suivi d'un nom et d'une valeur, sous forme de bouton.
pub fn pill(ui: &mut Ui, dot: Color32, name: &str, state: &str) -> Response {
    let g1 = ui.painter().layout_no_wrap(name.to_owned(), bold(12.0), TEXT());
    let g2 = ui.painter().layout_no_wrap(state.to_owned(), reg(11.5), MUTED());
    let w = 26.0 + g1.size().x + 8.0 + g2.size().x + 12.0;
    let (r, resp) = ui.allocate_exact_size(vec2(w, 34.0), Sense::click());
    let p = ui.painter();
    p.rect(r.shrink(0.5), 7.0, if resp.hovered() { RAISED_HOVER() } else { RAISED() }, Stroke::new(1.0_f32, EDGE()));
    p.circle_filled(pos2(r.left() + 14.0, r.center().y), 4.0, dot);
    let x = r.left() + 26.0;
    let w1 = g1.size().x;
    p.galley(pos2(x, r.center().y - g1.size().y / 2.0), g1, TEXT());
    p.galley(pos2(x + w1 + 8.0, r.center().y - g2.size().y / 2.0), g2, MUTED());
    resp
}

// ---------------------------------------------------------------- niveaux

/// Amplitude 0..1 en position sur l'échelle -20..0 dB.
pub fn db_pos(level: f32) -> f32 {
    if level <= 0.0 {
        0.0
    } else {
        ((20.0 * level.log10() + 20.0) / 20.0).clamp(0.0, 1.0)
    }
}

/// Amplitude 0..1 sur une échelle plus sensible (-42..0 dB) pour les entrées micro / ligne.
pub fn db_pos_input(level: f32) -> f32 {
    if level <= 0.0 {
        0.0
    } else {
        ((20.0 * level.log10() + 42.0) / 42.0).clamp(0.0, 1.0)
    }
}

/// Niveau stéréo. `levels` et `hold` vont de 0 (-20 dB) à 1 (0 dB).
pub fn meter(p: &Painter, r: Rect, title: &str, levels: [f32; 2], hold: [f32; 2]) {
    let (x0, x1) = (r.left() + 14.0, r.right());
    let at = |f: f32| x0 + (x1 - x0) * f.clamp(0.0, 1.0);
    p.text(r.left_top(), Align2::LEFT_TOP, title, reg(11.0), MUTED());
    // Voyant de crête.
    let peak = levels.iter().any(|l| *l > 0.965);
    p.text(pos2(r.right() - 12.0, r.top()), Align2::RIGHT_TOP, "PEAK", reg(9.5), if peak { BAD() } else { FAINT() });
    p.circle_filled(pos2(r.right() - 4.0, r.top() + 7.0), 3.5, if peak { REC_HOVER() } else { RAISED() });
    for (i, lab) in ["L", "R"].iter().enumerate() {
        let y = r.top() + 20.0 + i as f32 * 12.0;
        p.text(pos2(r.left(), y + 4.0), Align2::LEFT_CENTER, *lab, mono(9.5), FAINT());
        p.rect(Rect::from_x_y_ranges(x0..=x1, y..=(y + 8.0)), 2.0, FIELD(), Stroke::new(1.0_f32, RAISED()));
        // Vert jusqu'à -6 dB, ambre jusqu'à -3 dB, rouge au-dessus.
        for (from, to, col) in [(0.0, 0.7, OK()), (0.7, 0.85, CAUTION()), (0.85, 1.0, REC())] {
            if levels[i] > from {
                p.rect_filled(Rect::from_x_y_ranges(at(from)..=at(levels[i].min(to)), y..=(y + 8.0)), 1.0, col);
            }
        }
        if hold[i] > 0.01 {
            p.rect_filled(Rect::from_x_y_ranges((at(hold[i]) - 2.0).max(x0)..=at(hold[i]), y..=(y + 8.0)), 0.0, SOFT());
        }
    }
    let y = r.top() + 51.0;
    for (db, lab) in [(-20.0f32, "-20"), (-10.0, "-10"), (-6.0, "-6"), (-3.0, "-3"), (0.0, "0")] {
        let align = if db == -20.0 { Align2::LEFT_CENTER } else if db == 0.0 { Align2::RIGHT_CENTER } else { Align2::CENTER_CENTER };
        p.text(pos2(at((db + 20.0) / 20.0), y), align, lab, mono(9.0), FAINT());
    }
}

// ---------------------------------------------------------------- forme d'onde

/// Forme d'onde de `from` à `to` ; ce qui précède `played` prend la couleur `done`.
pub fn waveform(p: &Painter, r: Rect, peaks: &[f32], from: f64, to: f64, played: f64, done: Color32, todo: Color32) {
    if peaks.is_empty() || to <= from {
        return;
    }
    let dur = peaks.len() as f64 / crate::audio::PEAKS_PER_SEC;
    let cols = r.width().max(1.0) as usize;
    let mid = r.center().y;
    for x in 0..cols {
        let t0 = from + (to - from) * x as f64 / cols as f64;
        let t1 = from + (to - from) * (x + 1) as f64 / cols as f64;
        if t0 > dur {
            break;
        }
        let i0 = ((t0 * crate::audio::PEAKS_PER_SEC) as usize).min(peaks.len() - 1);
        let i1 = ((t1 * crate::audio::PEAKS_PER_SEC) as usize).clamp(i0 + 1, peaks.len());
        let v = peaks[i0..i1].iter().cloned().fold(0.0f32, f32::max);
        let h = (v * r.height() * 0.5).max(0.5);
        let xx = r.left() + x as f32 + 0.5;
        p.line_segment([pos2(xx, mid - h), pos2(xx, mid + h)], Stroke::new(1.0_f32, if t0 < played { done } else { todo }));
    }
}

// ---------------------------------------------------------------- grilles

#[derive(Clone, Copy, PartialEq)]
enum Face {
    Reg,
    Bold,
    Mono,
    Icon,
}

pub struct Cell {
    text: String,
    /// Interprète, en gras devant le texte.
    lead: String,
    fg: Color32,
    chip: Option<Color32>,
    align: Align2,
    face: Face,
    /// Étoile dorée devant le texte : chanson dans la Rotation Hits.
    star: bool,
}

impl Cell {
    pub fn new(t: impl Into<String>) -> Self {
        Cell { text: t.into(), lead: String::new(), fg: SOFT(), chip: None, align: Align2::LEFT_CENTER, face: Face::Reg, star: false }
    }
    pub fn empty() -> Self {
        Cell::new("")
    }
    /// Heure, durée ou nombre.
    pub fn num(t: impl Into<String>) -> Self {
        Cell { face: Face::Mono, ..Cell::new(t) }
    }
    pub fn icon((g, c): (&str, Color32)) -> Self {
        Cell { face: Face::Icon, fg: c, align: Align2::CENTER_CENTER, ..Cell::new(g) }
    }
    pub fn song(artist: impl Into<String>, title: impl Into<String>) -> Self {
        Cell { lead: artist.into(), ..Cell::new(title) }
    }
    /// Durée d'intro ou d'outro dans une pastille ; rien si elle est nulle.
    pub fn badge(sec: f64, (bg, fg): (Color32, Color32)) -> Self {
        let t = dur(sec);
        Cell { chip: if t.is_empty() { None } else { Some(bg) }, fg, align: Align2::CENTER_CENTER, ..Cell::num(t) }
    }
    /// La même pour une chanson : « 0:00 » quand la voix commence ou finit avec elle, rien si on ne le sait pas.
    pub fn voice(sec: Option<f64>, (bg, fg): (Color32, Color32)) -> Self {
        let Some(sec) = sec else { return Cell::empty() };
        Cell { chip: Some(bg), fg, align: Align2::CENTER_CENTER, ..Cell::num(hms(sec.round())) }
    }
    pub fn bold(mut self) -> Self {
        self.face = Face::Bold;
        self.fg = TEXT();
        self
    }
    pub fn fg(mut self, c: Color32) -> Self {
        self.fg = c;
        self
    }
    pub fn star(mut self, on: bool) -> Self {
        self.star = on;
        self
    }
    pub fn right(mut self) -> Self {
        self.align = Align2::RIGHT_CENTER;
        self
    }
    pub fn center(mut self) -> Self {
        self.align = Align2::CENTER_CENTER;
        self
    }
}

/// Largeurs de colonnes : >0 = fixe (px), <0 = part de l'espace restant.
pub fn col_widths(spec: &[f32], total: f32) -> Vec<f32> {
    let fixed: f32 = spec.iter().filter(|w| **w > 0.0).sum();
    let flex: f32 = spec.iter().filter(|w| **w < 0.0).map(|w| -w).sum();
    let rest = (total - fixed).max(0.0);
    spec.iter().map(|w| if *w > 0.0 { *w } else { rest * (-w) / flex.max(0.001) }).collect()
}

/// En-tête de grille ; un titre précédé de « ^ » est centré. `sort` = (colonne, croissant).
pub fn header_row(ui: &mut Ui, titles: &[&str], widths: &[f32], sort: Option<(usize, bool)>) -> Option<usize> {
    let (rect, _) = ui.allocate_exact_size(vec2(widths.iter().sum(), 26.0), Sense::hover());
    let p = ui.painter().clone();
    let mut x = rect.left();
    let mut clicked = None;
    for (i, (t, w)) in titles.iter().zip(widths).enumerate() {
        let cr = Rect::from_min_size(pos2(x, rect.top()), vec2(*w, rect.height()));
        x += w;
        let mut fg = MUTED();
        if sort.is_some() && !t.is_empty() {
            let resp = ui.interact(cr, ui.id().with(("hdr", i)), Sense::click());
            if resp.clicked() {
                clicked = Some(i);
            }
            if resp.hovered() {
                fg = TEXT();
            }
        }
        let name = t.trim_start_matches('^');
        let label = match sort {
            Some((c, asc)) if c == i => {
                fg = ACCENT_TEXT();
                format!("{} {}", name, if asc { G_UP } else { G_DOWN })
            }
            _ => name.to_string(),
        };
        cell(&p, cr, &label, reg(11.0), fg, if t.starts_with('^') { Align2::CENTER_CENTER } else { Align2::LEFT_CENTER });
    }
    p.line_segment([rect.left_bottom(), rect.right_bottom()], Stroke::new(1.0_f32, LINE()));
    clicked
}

/// Temps laissé entre les deux clics d'un double-clic. egui n'accorde que 0,3 s.
const DOUBLE_CLICK: f64 = 0.7;

/// Double-clic gauche sur `resp`, tolérant aux gestes lents. À appeler une fois par image et par
/// élément. Les deux clics doivent viser le même élément, sans Ctrl ni Maj (sélection multiple).
pub fn double_click(ui: &Ui, resp: &Response) -> bool {
    if !resp.clicked_by(egui::PointerButton::Primary) {
        return false;
    }
    let (now, plain) = ui.input(|i| (i.time, i.modifiers.is_none()));
    let key = egui::Id::new("double_click");
    let last = ui.data(|d| d.get_temp::<(egui::Id, f64)>(key));
    let double = plain && last.is_some_and(|(id, t)| id == resp.id && now - t <= DOUBLE_CLICK);
    ui.data_mut(|d| {
        if plain && !double {
            d.insert_temp(key, (resp.id, now));
        } else {
            d.remove::<(egui::Id, f64)>(key);
        }
    });
    double
}

pub const ROW_H: f32 = 30.0;

/// Ligne hors de l'écran, dans une longue liste défilée : sa place est comptée, et rien n'est à préparer pour elle.
pub fn far_row(ui: &mut Ui, h: f32) -> bool {
    let r = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), h));
    let far = !ui.is_rect_visible(r);
    if far {
        ui.allocate_exact_size(vec2(1.0, h), Sense::hover());
    }
    far
}

pub fn grid_row(ui: &mut Ui, cells: &[Cell], widths: &[f32], sel: bool, id: egui::Id) -> Response {
    grid_row_on(ui, cells, widths, sel, id, None)
}

/// Au passage de la souris sur une case trop étroite pour son texte : le texte entier, dans une bulle.
pub fn cut_tip(ui: &Ui, row: &Response, cells: &[Cell], widths: &[f32]) {
    if !row.hovered() {
        return;
    }
    let Some(q) = ui.input(|i| i.pointer.hover_pos()) else { return };
    let mut x = row.rect.left();
    for (c, w) in cells.iter().zip(widths) {
        if (x..x + w).contains(&q.x) {
            let font = match c.face {
                Face::Reg => reg(12.5),
                Face::Bold => bold(12.5),
                Face::Mono | Face::Icon => return,
            };
            let pad = if c.align == Align2::CENTER_CENTER { 2.0 } else { 12.0 };
            let wide = |t: &str, f| ui.painter().layout_no_wrap(t.to_string(), f, TEXT()).size().x;
            // Interprète et titre d'une chanson : les deux comptent.
            let (whole, len) = if c.lead.is_empty() {
                (c.text.to_string(), wide(&c.text, font))
            } else {
                (format!("{} - {}", c.lead, c.text), wide(&c.lead, bold(12.5)) + 12.0 + wide(&c.text, reg(12.5)))
            };
            if len > w - pad {
                egui::show_tooltip_at_pointer(ui.ctx(), ui.layer_id(), row.id.with("cut_tip"), |ui| {
                    ui.set_max_width(420.0);
                    ui.label(egui::RichText::new(whole).font(reg(12.0)).color(TEXT()));
                });
            }
            return;
        }
        x += w;
    }
}

/// Encre lisible sur un fond de couleur : claire ou sombre selon sa luminance.
pub(crate) fn ink_on(bg: Color32) -> Color32 {
    let [r, g, b, _] = egui::Rgba::from(bg).to_array();
    if 0.2126 * r + 0.7152 * g + 0.0722 * b > 0.2 {
        Color32::from_rgb(0x15, 0x16, 0x18)
    } else {
        Color32::from_rgb(0xf3, 0xf2, 0xee)
    }
}

/// Ligne de commentaire animateur : fond ambré discret, barre latérale et texte multiligne.
pub fn comment_row(
    ui: &mut Ui,
    time_str: &str,
    num_str: &str,
    text: &str,
    widths: &[f32],
    selected: bool,
    id: egui::Id,
) -> Response {
    let w: f32 = widths.iter().sum();
    let x_icon = 0.0;
    let x_time = widths[0];
    let x_num = x_time + widths[1];
    let x_text = x_num + widths[2];
    // La croix est l'avant-dernière colonne.
    let cross = widths.len() - 2;
    let x_eli = widths[..cross].iter().sum::<f32>();
    let text_w = (w - x_text - widths[cross] - 18.0).max(160.0);

    let shown = if text.trim().is_empty() {
        t!("(Commentaire vide — clic droit ou double-clic pour écrire)")
    } else {
        text.trim()
    };
    let galley = ui.painter().layout(shown.to_string(), reg(12.2), TEXT(), text_w);
    let h = (galley.size().y + 16.0).max(ROW_H + 8.0);

    let (r, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    let resp = ui.interact(r, id, Sense::click_and_drag());
    let rect = r.shrink2(vec2(0.0, 2.0));
    let p = ui.painter();

    let bg = if selected {
        CAUTION().gamma_multiply(0.22)
    } else if resp.hovered() {
        CAUTION().gamma_multiply(0.14)
    } else {
        CAUTION().gamma_multiply(0.09)
    };
    let border = if selected {
        Stroke::new(1.0_f32, CAUTION())
    } else {
        Stroke::new(1.0_f32, CAUTION().gamma_multiply(0.28))
    };
    p.rect(rect, 6.0, bg, border);
    p.rect_filled(
        Rect::from_min_size(rect.left_top() + vec2(0.0, 2.0), vec2(4.0, rect.height() - 4.0)),
        2.0,
        CAUTION(),
    );

    let icon_r = Rect::from_min_size(pos2(rect.left() + x_icon, rect.top()), vec2(widths[0], 28.0));
    draw_glyph(p, icon_r, (glyph(Icon::EditList), CAUTION()), 14.0);

    let time_r = Rect::from_min_size(pos2(rect.left() + x_time, rect.top()), vec2(widths[1], 28.0));
    left(p, time_r, time_str, mono(11.5), CAUTION());
    let num_r = Rect::from_min_size(pos2(rect.left() + x_num, rect.top()), vec2(widths[2], 28.0));
    center(p, num_r, num_str, mono(11.0), CAUTION());

    let text_pos = pos2(rect.left() + x_text + 6.0, rect.top() + 8.0);
    p.galley(text_pos, galley, if text.trim().is_empty() { MUTED() } else { TEXT() });

    let eli_r = Rect::from_min_size(pos2(rect.left() + x_eli, rect.top()), vec2(widths[cross], 28.0));
    center(p, eli_r, G_X, reg(12.0), FAINT());

    resp
}

/// Ligne de grille sur un fond choisi par la personne (Configuration, Personnalisation).
pub fn grid_row_on(ui: &mut Ui, cells: &[Cell], widths: &[f32], sel: bool, id: egui::Id, bg: Option<Color32>) -> Response {
    let (rect, _) = ui.allocate_exact_size(vec2(widths.iter().sum(), ROW_H), Sense::hover());
    let resp = ui.interact(rect, id, Sense::click_and_drag());
    // Hors de l'écran (longue liste défilée) : la place est comptée, rien n'est dessiné.
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let p = ui.painter();
    let ink = bg.map(ink_on);
    if let (Some(bg), Some(ink)) = (bg, ink) {
        p.rect_filled(rect, 0.0, bg);
        if sel {
            // La couleur reste visible : la sélection l'encadre, en clair puis en sombre pour
            // ressortir sur tous les fonds.
            p.rect_stroke(rect.shrink(3.0), 0.0, Stroke::new(2.0_f32, Color32::from_rgb(0x15, 0x16, 0x18)));
            p.rect_stroke(rect.shrink(1.0), 0.0, Stroke::new(2.0_f32, Color32::WHITE));
            p.rect_filled(Rect::from_min_size(rect.min, vec2(5.0, ROW_H)), 0.0, Color32::WHITE);
        } else if resp.hovered() {
            p.rect_filled(rect, 0.0, ink.gamma_multiply(0.1));
        }
    } else if sel {
        p.rect_filled(rect, 0.0, SEL_ROW());
        p.rect_filled(Rect::from_min_size(rect.min, vec2(3.0, ROW_H)), 0.0, ACCENT_TEXT());
    } else if resp.hovered() {
        p.rect_filled(rect, 0.0, HOVER());
    }
    p.line_segment([rect.left_bottom(), rect.right_bottom()], Stroke::new(1.0_f32, CARD()));
    let mut x = rect.left();
    for (c, w) in cells.iter().zip(widths) {
        let mut cr = Rect::from_min_size(pos2(x, rect.top()), vec2(*w, ROW_H));
        x += w;
        if c.star {
            p.text(pos2(cr.left() + 12.0, cr.center().y), Align2::CENTER_CENTER, G_STAR, icons(13.0), ink.unwrap_or(CAUTION()));
            cr.min.x += 15.0;
        }
        if let Some(bg) = c.chip {
            p.rect_filled(cr.shrink2(vec2(5.0, 5.5)), 5.0, bg);
        }
        let fg = match ink {
            // Les pastilles ont leur propre fond.
            Some(ink) if c.chip.is_none() => ink,
            _ if sel && c.fg == MUTED() => SOFT(),
            _ => c.fg,
        };
        if !c.lead.is_empty() {
            song_cell(p, cr, &c.lead, &c.text, ink.unwrap_or(if c.fg == FAINT() { FAINT() } else { TEXT() }), fg);
            continue;
        }
        let font = match c.face {
            Face::Reg => reg(12.5),
            Face::Bold => bold(12.5),
            Face::Mono => mono(12.0),
            Face::Icon => icons(16.0),
        };
        cell(p, cr, &c.text, font, fg, c.align);
    }
    resp
}

/// Ligne de liste sur deux niveaux : texte principal, détail, heure à droite.
pub fn list_row(ui: &mut Ui, id: egui::Id, sel: bool, ic: Option<(&str, Color32)>, texts: (&str, &str), sub: &str, right: &str) -> Response {
    list_row_warn(ui, id, sel, ic, texts, sub, right, "")
}

/// `list_row` avec, dessous, une ligne d'avertissement en rouge (rien si `warn` est vide).
#[allow(clippy::too_many_arguments)]
pub fn list_row_warn(ui: &mut Ui, id: egui::Id, sel: bool, ic: Option<(&str, Color32)>, texts: (&str, &str), sub: &str, right: &str, warn: &str) -> Response {
    let tags = if warn.is_empty() { vec![] } else { vec![(REC(), BAD(), warn)] };
    list_row_tags(ui, id, sel, ic, texts, sub, right, &tags)
}

/// `list_row` avec, dessous, une ou plusieurs lignes d'indicateurs colorés `(point, texte, libellé)`.
#[allow(clippy::too_many_arguments)]
pub fn list_row_tags(ui: &mut Ui, id: egui::Id, sel: bool, ic: Option<(&str, Color32)>, texts: (&str, &str), sub: &str, right: &str, tags: &[(Color32, Color32, &str)]) -> Response {
    list_row_ink(ui, id, sel, ic, texts, sub, right, tags, None)
}

/// `list_row_tags` dont le texte principal prend la couleur `ink`.
#[allow(clippy::too_many_arguments)]
pub fn list_row_ink(ui: &mut Ui, id: egui::Id, sel: bool, ic: Option<(&str, Color32)>, (lead, main): (&str, &str), sub: &str, right: &str, tags: &[(Color32, Color32, &str)], ink: Option<Color32>) -> Response {
    let h = if sub.is_empty() { 32.0 } else { 46.0 };
    let line_h = 18.0;
    let extra = tags.len() as f32 * line_h;
    let (full, _) = ui.allocate_exact_size(vec2(ui.available_width(), h + extra), Sense::hover());
    let rr = full.with_max_y(full.top() + h);
    let resp = ui.interact(full, id, Sense::click());
    if !ui.is_rect_visible(full) {
        return resp;
    }
    let p = ui.painter();
    if sel || resp.hovered() {
        p.rect_filled(full, 7.0, if sel { SEL_ROW() } else { CARD() });
    }
    let mut x0 = rr.left();
    if let Some(g) = ic {
        draw_glyph(p, Rect::from_min_size(rr.min, vec2(28.0, h)), g, 15.0);
        x0 += 24.0;
    }
    let rw = if right.is_empty() { 0.0 } else { 70.0 };
    if rw > 0.0 {
        p.text(pos2(rr.right() - 8.0, rr.center().y), Align2::RIGHT_CENTER, right, mono(11.0), if sel { TEXT() } else { MUTED() });
    }
    let (y1, y2) = if sub.is_empty() { (rr.top(), rr.bottom()) } else { (rr.top() + 5.0, rr.top() + 25.0) };
    let line = Rect::from_min_max(pos2(x0, y1), pos2(rr.right() - rw, y2));
    song_cell(p, line, lead, main, ink.unwrap_or(TEXT()), ink.unwrap_or(if lead.is_empty() { TEXT() } else { SOFT() }));
    if !sub.is_empty() {
        left(p, Rect::from_min_max(pos2(x0, y2 - 1.0), pos2(rr.right() - rw, rr.bottom() - 5.0)), sub, reg(11.0), MUTED());
    }
    for (i, &(dot, fg, label)) in tags.iter().enumerate() {
        let top = rr.bottom() - 4.0 + i as f32 * line_h;
        let wr = Rect::from_min_max(pos2(x0, top), pos2(full.right() - 4.0, top + line_h));
        p.circle_filled(wr.left_center() + vec2(12.0, 0.0), 3.5, dot);
        left(p, wr.with_min_x(wr.left() + 16.0), label, bold(11.0), fg);
    }
    resp
}

/// Ligne de playlist sous un fond sonore : le trait vient-il de la ligne d'avant, continue-t-il après elle ?
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BedLink {
    pub above: bool,
    pub below: bool,
}

/// Relie un fond sonore à tout ce qui passe dessus. `start(i)` : la ligne lance un fond ; `stop(i)` : elle l'arrête ;
/// `real(i)` : elle passe à l'antenne (ni commentaire, ni commande). `live` : un fond joue déjà au-dessus de la liste.
pub fn bed_links(n: usize, live: bool, start: impl Fn(usize) -> bool, stop: impl Fn(usize) -> bool, real: impl Fn(usize) -> bool) -> Vec<Option<BedLink>> {
    let mut out = vec![None; n];
    // Départ du trait (`None` : au-dessus de la liste), et dernière ligne qui passe sur ce fond.
    let mut open = live.then_some((None, None));
    let mut close = |open: Option<(Option<usize>, Option<usize>)>| {
        if let Some((from, Some(last))) = open {
            for i in from.unwrap_or(0)..=last {
                out[i] = Some(BedLink { above: from != Some(i), below: i < last });
            }
        }
    };
    for i in 0..n {
        if start(i) {
            close(open);
            open = Some((Some(i), None));
        } else if stop(i) {
            close(open);
            open = None;
        } else if let Some((_, last)) = open.as_mut().filter(|_| real(i)) {
            *last = Some(i);
        }
    }
    close(open);
    out
}

/// Avertissement rouge sur une ligne de playlist, à la place des colonnes Intro et Outro (4 et 5). Il passe sur la fin d'un titre trop long.
pub fn row_alert(p: &egui::Painter, row: Rect, widths: &[f32], text: &str) {
    let g = p.layout_no_wrap(text.into(), reg(11.5), BAD());
    let right = row.left() + widths[..6].iter().sum::<f32>() - 6.0;
    let r = Rect::from_min_max(pos2(right - g.size().x - 14.0, row.center().y - 10.0), pos2(right, row.center().y + 10.0));
    p.rect(r, 5.0, INTRO().0, Stroke::new(1.0_f32, BAD()));
    p.galley(pos2(r.left() + 7.0, r.center().y - g.size().y / 2.0), g, BAD());
}

/// Trace ce trait entre l'icône et l'heure.
pub fn paint_bed_link(p: &egui::Painter, row: Rect, l: Option<BedLink>) {
    let Some(l) = l else { return };
    let (x, y, stroke) = (row.left() + 32.0, row.center().y, Stroke::new(2.0_f32, K_AUDIO()));
    let end = row.bottom() - 6.0;
    p.vline(x, if l.above { row.top() } else { y }..=if l.below { row.bottom() } else { end }, stroke);
    if !l.above {
        p.hline((x - 5.0)..=(x + 1.0), y, stroke);
    }
    if !l.below {
        p.hline((x - 1.0)..=(x + 6.0), end, stroke);
    }
}

/// Relie les éléments consécutifs partageant le même identifiant de groupe (`Some(id)`).
pub fn group_links(n: usize, group: impl Fn(usize) -> Option<u64>) -> Vec<Option<BedLink>> {
    let mut out = vec![None; n];
    let mut i = 0;
    while i < n {
        if let Some(gid) = group(i) {
            let mut last = i;
            while last + 1 < n && group(last + 1) == Some(gid) {
                last += 1;
            }
            for k in i..=last {
                out[k] = Some(BedLink { above: k > i, below: k < last });
            }
            i = last + 1;
        } else {
            i += 1;
        }
    }
    out
}

/// Trace un trait de liaison vertical entre l'icône et l'heure avec la couleur et le décalage `dx` donnés.
pub fn paint_group_link(p: &egui::Painter, row: Rect, l: Option<BedLink>, dx: f32, color: Color32) {
    let Some(l) = l else { return };
    let (x, y, stroke) = (row.left() + dx, row.center().y, Stroke::new(2.0_f32, color));
    let end = row.bottom() - 6.0;
    p.vline(x, if l.above { row.top() } else { y }..=if l.below { row.bottom() } else { end }, stroke);
    if !l.above {
        p.hline((x - 5.0)..=(x + 1.0), y, stroke);
    }
    if !l.below {
        p.hline((x - 1.0)..=(x + 6.0), end, stroke);
    }
}

/// Rend une ligne déplaçable au bouton gauche ; vrai quand le glisser commence.
/// Clic et glisser partagent la même zone : une zone de glisser posée par-dessus capterait
/// aussi le clic droit, et le menu contextuel ne s'ouvrirait jamais.
pub fn draggable(resp: Response) -> (Response, bool) {
    let resp = resp.interact(Sense::click_and_drag());
    let started = resp.drag_started_by(egui::PointerButton::Primary);
    (resp, started)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, PointerButton};

    /// Appuie sur une ligne, déplace la souris jusqu'à `to`, relâche.
    /// Renvoie (menu ouvert, glisser commencé).
    fn geste(button: PointerButton, to: egui::Pos2) -> (bool, bool) {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let from = pos2(100.0, 20.0);
        let press = |pos, pressed| Event::PointerButton { pos, button, pressed, modifiers: Default::default() };
        let frames = [
            vec![],
            vec![Event::PointerMoved(from)],
            vec![press(from, true)],
            vec![Event::PointerMoved(to)],
            vec![press(to, false)],
            vec![],
            vec![],
        ];
        let (mut menu, mut drag) = (false, false);
        for (k, events) in frames.into_iter().enumerate() {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 300.0))),
                time: Some(k as f64 * 0.05),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        let resp = list_row(ui, egui::Id::new("ligne"), false, None, ("A", "B"), "infos", "12:00");
                        let (resp, started) = draggable(resp);
                        drag |= started;
                        resp.context_menu(|_| menu = true);
                    });
                });
            });
        }
        (menu, drag)
    }

    #[test]
    fn clic_droit_ouvre_le_menu_et_clic_gauche_deplace() {
        let (ici, loin) = (pos2(100.0, 20.0), pos2(200.0, 150.0));
        assert_eq!(geste(PointerButton::Secondary, ici), (true, false));
        assert!(!geste(PointerButton::Secondary, loin).1);
        assert_eq!(geste(PointerButton::Primary, ici), (false, false));
        assert_eq!(geste(PointerButton::Primary, loin), (false, true));
    }
}
