//! Apparence commune à MB Live et MB Remote : palette, polices, icônes et boutons.
//!
//! Règle de la palette, dans le thème sombre : les surfaces sont en graphite neutre, le mauve veut dire « sélectionné /
//! action principale », le rouge « micro ouvert, enregistrement, intro, suppression », et les
//! autres teintes ne servent qu'à reconnaître le type d'une ligne de playlist.

use egui::{pos2, vec2, Align2, Color32, FontFamily, FontId, Rect, Response, RichText, Sense, Stroke, Ui, Vec2};

/// Couleurs d'un thème. Chacune se lit par la fonction du même nom, en majuscules.
pub struct Palette {
    /// Surfaces, de l'arrière vers l'avant.
    bg: Color32,
    panel: Color32,
    card: Color32,
    raised: Color32,
    raised_hover: Color32,
    field: Color32,
    line: Color32,
    /// Voile translucide posé sur la ligne survolée.
    hover: Color32,
    /// Texte, du plus fort au plus discret.
    text: Color32,
    soft: Color32,
    muted: Color32,
    faint: Color32,
    /// Couleur dominante : fonds de boutons, cases cochées, curseurs. Texte blanc par-dessus.
    accent: Color32,
    accent_hover: Color32,
    on_accent: Color32,
    /// La même, lisible en texte, icône ou trait fin sur les surfaces.
    accent_text: Color32,
    sel_row: Color32,
    /// Avertissement : pause, attente, niveau proche de la saturation.
    caution: Color32,
    /// Texte posé sur une étiquette de couleur.
    ink: Color32,
    rec: Color32,
    rec_hover: Color32,
    bad: Color32,
    ok: Color32,
    warn: Color32,
    /// Pastilles Intro (rouge) et Outro (vert) : fond puis texte.
    intro: (Color32, Color32),
    outro: (Color32, Color32),
    /// Types de ligne.
    k_song: Color32,
    k_random: Color32,
    k_jingle: Color32,
    k_voice: Color32,
    /// Événements : icônes, listes, et bouton à côté d'AUTOMATIQUE.
    k_event: Color32,
    k_audio: Color32,
    /// Bord des boutons, sélection dans un texte, et couleur des fondus.
    edge: Color32,
    select: Color32,
    fade: Color32,
}

macro_rules! colors {
    ($($name:ident $field:ident $t:ty),* $(,)?) => {
        $(#[allow(non_snake_case)]
        #[inline]
        pub fn $name() -> $t {
            now().$field
        })*
    };
}

colors! {
    BG bg Color32,
    PANEL panel Color32,
    CARD card Color32,
    RAISED raised Color32,
    RAISED_HOVER raised_hover Color32,
    FIELD field Color32,
    LINE line Color32,
    HOVER hover Color32,
    TEXT text Color32,
    SOFT soft Color32,
    MUTED muted Color32,
    FAINT faint Color32,
    ACCENT accent Color32,
    ACCENT_HOVER accent_hover Color32,
    ON_ACCENT on_accent Color32,
    ACCENT_TEXT accent_text Color32,
    SEL_ROW sel_row Color32,
    CAUTION caution Color32,
    INK ink Color32,
    REC rec Color32,
    REC_HOVER rec_hover Color32,
    BAD bad Color32,
    OK ok Color32,
    WARN warn Color32,
    INTRO intro (Color32, Color32),
    OUTRO outro (Color32, Color32),
    K_SONG k_song Color32,
    K_RANDOM k_random Color32,
    K_JINGLE k_jingle Color32,
    K_VOICE k_voice Color32,
    K_EVENT k_event Color32,
    K_AUDIO k_audio Color32,
    EDGE edge Color32,
    SELECT select Color32,
    FADE fade Color32,
}

/// Thèmes, dans l'ordre où ils sont proposés. Le premier sert par défaut.
static THEMES: [(&str, Palette); 4] = [
    ("dark", Palette {
        bg: Color32::from_rgb(0x15, 0x16, 0x18),
        panel: Color32::from_rgb(0x1d, 0x1f, 0x21),
        card: Color32::from_rgb(0x26, 0x28, 0x2b),
        raised: Color32::from_rgb(0x33, 0x36, 0x3a),
        raised_hover: Color32::from_rgb(0x41, 0x45, 0x4a),
        field: Color32::from_rgb(0x11, 0x12, 0x13),
        line: Color32::from_rgb(0x36, 0x39, 0x3d),
        text: Color32::from_rgb(0xf3, 0xf2, 0xee),
        soft: Color32::from_rgb(0xc8, 0xc8, 0xc4),
        muted: Color32::from_rgb(0x98, 0x9a, 0x9f),
        faint: Color32::from_rgb(0x62, 0x65, 0x6a),
        accent: Color32::from_rgb(0x4b, 0x4b, 0xdd),
        accent_hover: Color32::from_rgb(0x5f, 0x5f, 0xec),
        accent_text: Color32::from_rgb(0xa2, 0xa2, 0xff),
        sel_row: Color32::from_rgb(0x2b, 0x2b, 0x62),
        caution: Color32::from_rgb(0xf5, 0xc0, 0x43),
        ink: Color32::from_rgb(0x15, 0x16, 0x18),
        rec: Color32::from_rgb(0xd9, 0x3a, 0x40),
        rec_hover: Color32::from_rgb(0xea, 0x50, 0x55),
        bad: Color32::from_rgb(0xff, 0x8a, 0x85),
        ok: Color32::from_rgb(0x6f, 0xcf, 0x8b),
        warn: Color32::from_rgb(0xf0, 0x95, 0x5a),
        k_song: Color32::from_rgb(0x7f, 0xb0, 0xf5),
        k_random: Color32::from_rgb(0xb7, 0x9b, 0xf2),
        k_jingle: Color32::from_rgb(0x4f, 0xc3, 0xb5),
        k_voice: Color32::from_rgb(0xf2, 0x86, 0xb0),
        k_event: Color32::from_rgb(0x60, 0xa5, 0xfa),
        k_audio: Color32::from_rgb(0x7f, 0xd0, 0xe8),
        edge: Color32::from_rgb(0x4c, 0x50, 0x55),
        select: Color32::from_rgb(0x3b, 0x3b, 0xa8),
        fade: Color32::from_rgb(0xf5, 0x9e, 0x0b),
        hover: Color32::from_rgba_premultiplied(14, 14, 14, 14),
        on_accent: Color32::WHITE,
        intro: (Color32::from_rgb(0x4d, 0x20, 0x24), Color32::from_rgb(0xff, 0xb0, 0xab)),
        outro: (Color32::from_rgb(0x1f, 0x42, 0x2b), Color32::from_rgb(0xa5, 0xe6, 0xb8)),
    }),
    ("light", Palette {
        bg: Color32::from_rgb(0xe4, 0xe7, 0xec),
        panel: Color32::from_rgb(0xf4, 0xf5, 0xf8),
        card: Color32::from_rgb(0xff, 0xff, 0xff),
        raised: Color32::from_rgb(0xd9, 0xdd, 0xe5),
        raised_hover: Color32::from_rgb(0xc8, 0xce, 0xdA),
        field: Color32::from_rgb(0xff, 0xff, 0xff),
        line: Color32::from_rgb(0xc5, 0xca, 0xd4),
        text: Color32::from_rgb(0x17, 0x19, 0x1d),
        soft: Color32::from_rgb(0x3b, 0x40, 0x49),
        muted: Color32::from_rgb(0x5d, 0x64, 0x70),
        faint: Color32::from_rgb(0x8d, 0x95, 0xa3),
        accent: Color32::from_rgb(0x4b, 0x4b, 0xdd),
        accent_hover: Color32::from_rgb(0x3a, 0x3a, 0xc2),
        accent_text: Color32::from_rgb(0x3f, 0x3f, 0xc9),
        sel_row: Color32::from_rgb(0xd2, 0xd5, 0xfb),
        caution: Color32::from_rgb(0x8f, 0x5b, 0x00),
        ink: Color32::from_rgb(0xff, 0xff, 0xff),
        rec: Color32::from_rgb(0xcf, 0x2f, 0x37),
        rec_hover: Color32::from_rgb(0xb3, 0x24, 0x2c),
        bad: Color32::from_rgb(0xbd, 0x22, 0x29),
        ok: Color32::from_rgb(0x1a, 0x77, 0x3c),
        warn: Color32::from_rgb(0xab, 0x4c, 0x0b),
        k_song: Color32::from_rgb(0x23, 0x5f, 0xc0),
        k_random: Color32::from_rgb(0x6c, 0x3f, 0xce),
        k_jingle: Color32::from_rgb(0x0d, 0x76, 0x6c),
        k_voice: Color32::from_rgb(0xb8, 0x27, 0x6a),
        k_event: Color32::from_rgb(0x1b, 0x68, 0xcf),
        k_audio: Color32::from_rgb(0x0c, 0x6c, 0x89),
        edge: Color32::from_rgb(0xb4, 0xba, 0xc6),
        select: Color32::from_rgb(0xc3, 0xc6, 0xf7),
        fade: Color32::from_rgb(0xb4, 0x5f, 0x06),
        hover: Color32::from_black_alpha(14),
        on_accent: Color32::WHITE,
        intro: (Color32::from_rgb(0xf8, 0xd0, 0xcf), Color32::from_rgb(0x8f, 0x17, 0x1d)),
        outro: (Color32::from_rgb(0xc6, 0xea, 0xd1), Color32::from_rgb(0x13, 0x60, 0x2f)),
    }),
    ("funky", Palette {
        bg: Color32::from_rgb(0x1a, 0x0a, 0x2e),
        panel: Color32::from_rgb(0x25, 0x10, 0x3f),
        card: Color32::from_rgb(0x33, 0x17, 0x57),
        raised: Color32::from_rgb(0x4a, 0x24, 0x78),
        raised_hover: Color32::from_rgb(0x60, 0x30, 0x9a),
        field: Color32::from_rgb(0x11, 0x05, 0x20),
        line: Color32::from_rgb(0x58, 0x31, 0x90),
        text: Color32::from_rgb(0xff, 0xf4, 0xff),
        soft: Color32::from_rgb(0xe6, 0xcf, 0xfa),
        muted: Color32::from_rgb(0xbb, 0x9d, 0xdd),
        faint: Color32::from_rgb(0x84, 0x68, 0xad),
        accent: Color32::from_rgb(0xd8, 0x1b, 0x84),
        accent_hover: Color32::from_rgb(0xf0, 0x36, 0x9c),
        accent_text: Color32::from_rgb(0xff, 0x85, 0xcb),
        sel_row: Color32::from_rgb(0x7c, 0x1c, 0x6c),
        caution: Color32::from_rgb(0xff, 0xd2, 0x3f),
        ink: Color32::from_rgb(0x1a, 0x0a, 0x2e),
        rec: Color32::from_rgb(0xe8, 0x26, 0x2f),
        rec_hover: Color32::from_rgb(0xff, 0x4d, 0x55),
        bad: Color32::from_rgb(0xff, 0x92, 0x92),
        ok: Color32::from_rgb(0x5d, 0xff, 0xb0),
        warn: Color32::from_rgb(0xff, 0xa0, 0x4a),
        k_song: Color32::from_rgb(0x62, 0xcc, 0xff),
        k_random: Color32::from_rgb(0xcb, 0x9f, 0xff),
        k_jingle: Color32::from_rgb(0x2f, 0xf0, 0xc8),
        k_voice: Color32::from_rgb(0xff, 0x7a, 0xb8),
        k_event: Color32::from_rgb(0x4f, 0xb4, 0xff),
        k_audio: Color32::from_rgb(0x7c, 0xf2, 0xff),
        edge: Color32::from_rgb(0x74, 0x46, 0xad),
        select: Color32::from_rgb(0xa0, 0x18, 0x78),
        fade: Color32::from_rgb(0xff, 0x9d, 0x2e),
        hover: Color32::from_rgba_premultiplied(14, 14, 14, 14),
        on_accent: Color32::WHITE,
        intro: (Color32::from_rgb(0x6b, 0x12, 0x36), Color32::from_rgb(0xff, 0xb3, 0xcf)),
        outro: (Color32::from_rgb(0x0f, 0x5a, 0x4c), Color32::from_rgb(0x9d, 0xff, 0xdc)),
    }),
    ("ocean", Palette {
        bg: Color32::from_rgb(0x0c, 0x18, 0x22),
        panel: Color32::from_rgb(0x12, 0x23, 0x31),
        card: Color32::from_rgb(0x1a, 0x30, 0x42),
        raised: Color32::from_rgb(0x24, 0x42, 0x5a),
        raised_hover: Color32::from_rgb(0x30, 0x56, 0x72),
        field: Color32::from_rgb(0x08, 0x11, 0x19),
        line: Color32::from_rgb(0x28, 0x46, 0x5e),
        text: Color32::from_rgb(0xee, 0xf6, 0xfb),
        soft: Color32::from_rgb(0xbf, 0xd3, 0xe0),
        muted: Color32::from_rgb(0x8a, 0xa5, 0xb8),
        faint: Color32::from_rgb(0x57, 0x73, 0x88),
        accent: Color32::from_rgb(0x0b, 0x72, 0x85),
        accent_hover: Color32::from_rgb(0x0e, 0x8a, 0x9f),
        accent_text: Color32::from_rgb(0x66, 0xd9, 0xe8),
        sel_row: Color32::from_rgb(0x11, 0x48, 0x5c),
        caution: Color32::from_rgb(0xff, 0xc8, 0x57),
        ink: Color32::from_rgb(0x0c, 0x18, 0x22),
        rec: Color32::from_rgb(0xd9, 0x3a, 0x40),
        rec_hover: Color32::from_rgb(0xea, 0x50, 0x55),
        bad: Color32::from_rgb(0xff, 0x90, 0x89),
        ok: Color32::from_rgb(0x69, 0xdb, 0xa0),
        warn: Color32::from_rgb(0xff, 0x9e, 0x66),
        k_song: Color32::from_rgb(0x74, 0xc0, 0xfc),
        k_random: Color32::from_rgb(0xb8, 0xa5, 0xff),
        k_jingle: Color32::from_rgb(0x4f, 0xd6, 0xc0),
        k_voice: Color32::from_rgb(0xff, 0x8f, 0xb8),
        k_event: Color32::from_rgb(0x5c, 0xb0, 0xff),
        k_audio: Color32::from_rgb(0x8b, 0xe9, 0xfd),
        edge: Color32::from_rgb(0x3c, 0x61, 0x7d),
        select: Color32::from_rgb(0x0a, 0x5a, 0x6b),
        fade: Color32::from_rgb(0xf7, 0xa5, 0x31),
        hover: Color32::from_rgba_premultiplied(14, 14, 14, 14),
        on_accent: Color32::WHITE,
        intro: (Color32::from_rgb(0x4d, 0x22, 0x30), Color32::from_rgb(0xff, 0xb3, 0xb3)),
        outro: (Color32::from_rgb(0x16, 0x4a, 0x3c), Color32::from_rgb(0xa0, 0xec, 0xc8)),
    }),
];

static CURRENT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn now() -> &'static Palette {
    &THEMES[CURRENT.load(std::sync::atomic::Ordering::Relaxed)].1
}

/// Fond clair, texte sombre ?
pub fn is_light() -> bool {
    BG().r() > 128
}

fn theme_label(id: &str) -> &'static str {
    match id {
        "light" => t!("Clair"),
        "funky" => t!("Funky"),
        "ocean" => t!("Océan"),
        _ => t!("Sombre"),
    }
}

/// Met les couleurs de ce thème ; un nom inconnu donne le thème sombre. Sans effet s'il est déjà là.
pub fn set_theme(ctx: &egui::Context, id: &str) {
    let i = THEMES.iter().position(|t| t.0 == id).unwrap_or(0);
    if CURRENT.swap(i, std::sync::atomic::Ordering::Relaxed) != i {
        paint(ctx);
        ctx.request_repaint();
    }
}

/// Choix du thème, chacun montré dans ses propres couleurs. Vrai si un autre est choisi.
pub fn theme_picker(ui: &mut Ui, cur: &mut String) -> bool {
    let on = THEMES.iter().position(|t| t.0 == *cur).unwrap_or(0);
    let mut picked = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
        for (i, (id, t)) in THEMES.iter().enumerate() {
            let (r, resp) = ui.allocate_exact_size(vec2(138.0, 92.0), Sense::click());
            resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, i == on, theme_label(id)));
            let p = ui.painter();
            let edge = if i == on { (2.5_f32, t.accent_text) } else if resp.hovered() { (1.5, t.muted) } else { (1.0, t.line) };
            p.rect(r.shrink(1.0), 9.0, t.bg, Stroke::new(edge.0, edge.1));
            let c = Rect::from_min_max(r.min + vec2(9.0, 9.0), pos2(r.right() - 9.0, r.top() + 58.0));
            p.rect_filled(c, 5.0, t.panel);
            for (k, (color, w)) in [(t.k_song, 0.75), (t.k_jingle, 0.5), (t.k_voice, 0.62)].into_iter().enumerate() {
                let y = c.top() + 10.0 + 12.0 * k as f32;
                p.circle_filled(pos2(c.left() + 9.0, y), 3.0, color);
                p.rect_filled(Rect::from_min_size(pos2(c.left() + 17.0, y - 2.0), vec2((c.width() - 24.0) * w, 4.0)), 2.0, t.soft);
            }
            p.rect_filled(Rect::from_min_size(pos2(c.right() - 28.0, c.bottom() - 12.0), vec2(22.0, 7.0)), 3.0, t.accent);
            center(p, Rect::from_min_max(pos2(r.left(), r.top() + 61.0), r.max - vec2(0.0, 7.0)), theme_label(id), bold(12.5), t.text);
            if resp.clicked() && i != on {
                picked = Some(*id);
            }
        }
    });
    if let Some(id) = picked {
        *cur = id.into();
    }
    picked.is_some()
}

// Icônes Phosphor utilisables au milieu d'un texte.
pub const G_X: &str = "\u{e4f6}";
pub const G_DOWN: &str = "\u{e136}";
pub const G_UP: &str = "\u{e13c}";
pub const G_LEFT: &str = "\u{e138}";
pub const G_RIGHT: &str = "\u{e13a}";
pub const G_PLUS: &str = "\u{e3d4}";
pub const G_TRASH: &str = "\u{e4a6}";
pub const G_BROADCAST: &str = "\u{e0f2}";
pub const G_FOLDER: &str = "\u{e256}";
pub const G_SEARCH: &str = "\u{e30c}";
pub const G_ZOOM_IN: &str = "\u{e310}";
pub const G_ZOOM_OUT: &str = "\u{e30e}";
pub const G_NOTES: &str = "\u{e340}";
pub const G_DICE: &str = "\u{e1ee}";
pub const G_WAND: &str = "\u{e6b6}";
pub const G_PLAY: &str = "\u{e3d0}";
pub const G_PAUSE: &str = "\u{e39e}";
pub const G_STOP: &str = "\u{e46c}";
pub const G_RECORD: &str = "\u{e3ee}";
pub const G_PLAYLIST: &str = "\u{e6aa}";
pub const G_TOP: &str = "\u{e066}";
pub const G_APPEND: &str = "\u{e05c}";
pub const G_INSERT: &str = "\u{e064}";
pub const G_CARTS: &str = "\u{e464}";
pub const G_GEAR: &str = "\u{e270}";
pub const G_BROOM: &str = "\u{ec54}";
pub const G_SAVE: &str = "\u{e248}";
pub const G_COPY: &str = "\u{e1ca}";
pub const G_CSV: &str = "\u{eb1c}";
pub const G_NEW: &str = "\u{e236}";
pub const G_IMPORT: &str = "\u{e20c}";
pub const G_PROPS: &str = "\u{e434}";
pub const G_CALENDAR: &str = "\u{e712}";
pub const G_USERS: &str = "\u{e4d6}";
pub const G_STAR: &str = "\u{e46a}";
pub const G_REFRESH: &str = "\u{e094}";
pub const G_UNDO: &str = "\u{e038}";
pub const G_MARK: &str = "\u{e1d6}";
pub const G_CHECK: &str = "\u{e182}";
pub const G_WARNING: &str = "\u{e4e0}";
pub const G_HEADPHONES: &str = "\u{e2a6}";

pub fn bold(size: f32) -> FontId {
    FontId::new(size * 1.12, FontFamily::Name("bold".into()))
}
pub fn reg(size: f32) -> FontId {
    FontId::proportional(size * 1.12)
}
/// Icônes pleines.
pub fn icons(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("icons".into()))
}
/// Heures et nombres : les colonnes de chiffres restent alignées.
pub fn mono(size: f32) -> FontId {
    FontId::monospace(size)
}

/// Taille et descente de la police japonaise : ses kanji, plus grands, sont centrés sur les majuscules de Barlow.
const JP_SCALE: f32 = 0.95;
const JP_DOWN: f32 = -0.02;

pub fn install(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let mut add = |name: &str, bytes: &'static [u8], y: f32| {
        let tweak = egui::FontTweak { y_offset_factor: y, ..Default::default() };
        fonts.font_data.insert(name.into(), egui::FontData::from_static(bytes).tweak(tweak));
    };
    add("barlow", include_bytes!("../assets/Barlow-Regular.ttf"), 0.0);
    add("barlow-sb", include_bytes!("../assets/Barlow-SemiBold.ttf"), 0.0);
    add("plex-mono", include_bytes!("../assets/PlexMono-Medium.ttf"), 0.0);
    // Phosphor est posé un peu haut à côté de Barlow, d'où le décalage.
    add("phosphor", include_bytes!("../assets/Phosphor-Bold.ttf"), 0.09);
    add("phosphor-fill", include_bytes!("../assets/Phosphor-Fill.ttf"), 0.0);
    // Arial ne sert qu'aux caractères absents des polices livrées (grec, cyrillique...).
    let arial = std::fs::read("C:\\Windows\\Fonts\\arial.ttf").or_else(|_| std::fs::read("/System/Library/Fonts/Supplemental/Arial.ttf")).ok();
    let has_arial = arial.is_some();
    if let Some(b) = arial {
        fonts.font_data.insert("arial".into(), egui::FontData::from_owned(b));
    }
    // Kana et kanji. Livrée avec le programme : les polices japonaises de Windows sont des `.ttc`, absentes d'un Windows
    // français, et Linux n'en a pas toujours. Noto écrit ses kanji plus haut et plus grands que Barlow.
    for (name, bytes) in [("noto-jp", &include_bytes!("../assets/NotoSansJP-Regular.otf")[..]), ("noto-jp-bold", &include_bytes!("../assets/NotoSansJP-Bold.otf")[..])] {
        let tweak = egui::FontTweak { scale: JP_SCALE, y_offset_factor: JP_DOWN, ..Default::default() };
        fonts.font_data.insert(name.into(), egui::FontData::from_static(bytes).tweak(tweak));
    }
    let rest = fonts.families[&FontFamily::Proportional].clone();
    let chain = |first: &str, jp: &str| {
        let mut v = vec![first.to_string(), "phosphor".to_string()];
        if has_arial {
            v.push("arial".into());
        }
        v.push(jp.into());
        v.extend(rest.iter().cloned());
        v
    };
    let (r, b, m) = (chain("barlow", "noto-jp"), chain("barlow-sb", "noto-jp-bold"), chain("plex-mono", "noto-jp"));
    fonts.families.insert(FontFamily::Proportional, r);
    fonts.families.insert(FontFamily::Name("bold".into()), b);
    fonts.families.insert(FontFamily::Monospace, m);
    fonts.families.insert(FontFamily::Name("icons".into()), vec!["phosphor-fill".into()]);
    ctx.set_fonts(fonts);
    paint(ctx);
}

/// Style d'egui aux couleurs du thème.
fn paint(ctx: &egui::Context) {
    // Fond clair : ombres et textes grisés prévus pour.
    let mut v = if is_light() { egui::Visuals::light() } else { egui::Visuals::dark() };
    v.panel_fill = BG();
    v.window_fill = PANEL();
    v.window_stroke = Stroke::new(1.0_f32, LINE());
    v.window_rounding = 12.0.into();
    v.menu_rounding = 8.0.into();
    v.extreme_bg_color = FIELD();
    v.faint_bg_color = CARD();
    v.selection.bg_fill = SELECT();
    v.selection.stroke = Stroke::new(1.0_f32, ACCENT_TEXT());
    v.hyperlink_color = ACCENT_TEXT();
    v.slider_trailing_fill = true;
    let w = &mut v.widgets;
    for (s, fill, line, text) in [
        (&mut w.inactive, RAISED(), EDGE(), TEXT()),
        (&mut w.hovered, RAISED_HOVER(), FAINT(), TEXT()),
        (&mut w.active, RAISED_HOVER(), ACCENT_TEXT(), TEXT()),
        (&mut w.open, CARD(), FAINT(), TEXT()),
        (&mut w.noninteractive, PANEL(), LINE(), SOFT()),
    ] {
        s.rounding = 6.0.into();
        s.bg_fill = fill;
        s.weak_bg_fill = fill;
        s.bg_stroke = Stroke::new(1.0_f32, line);
        s.fg_stroke = Stroke::new(1.2_f32, text);
        s.expansion = 0.0;
    }
    ctx.options_mut(|o| o.theme_preference = egui::ThemePreference::Dark);
    let mut style = egui::Style { visuals: v, ..Default::default() };
    {
        use egui::TextStyle::*;
        style.text_styles = [(Heading, bold(14.0)), (Body, reg(12.5)), (Button, reg(12.5)), (Small, reg(11.0)), (Monospace, mono(12.0))].into();
    }
    style.spacing.item_spacing = vec2(8.0, 6.0);
    style.spacing.button_padding = vec2(10.0, 5.0);
    style.spacing.interact_size.y = 26.0;
    style.spacing.icon_spacing = 8.0;
    style.spacing.menu_margin = egui::Margin::same(8.0);
    style.spacing.scroll = egui::style::ScrollStyle::solid();
    style.spacing.scroll.bar_width = 8.0;
    ctx.set_style_of(egui::Theme::Dark, style.clone());
    ctx.set_style_of(egui::Theme::Light, style);
}

// ---------------------------------------------------------------- texte

/// Écrit `s` dans `r`, centré verticalement ; un texte trop long se termine par « … ».
pub fn cell(p: &egui::Painter, r: Rect, s: &str, font: FontId, c: Color32, align: Align2) {
    let mut job = egui::text::LayoutJob::simple_singleline(s.to_owned(), font, c);
    let pad = if align == Align2::CENTER_CENTER { 1.0 } else { 6.0 };
    job.wrap = egui::text::TextWrapping::truncate_at_width((r.width() - 2.0 * pad).max(0.0));
    job_in(p, r, job, pad, align, c);
}

pub fn left(p: &egui::Painter, r: Rect, s: &str, font: FontId, c: Color32) {
    cell(p, r, s, font, c, Align2::LEFT_CENTER);
}
pub fn center(p: &egui::Painter, r: Rect, s: &str, font: FontId, c: Color32) {
    cell(p, r, s, font, c, Align2::CENTER_CENTER);
}

/// L'interprète ressort en gras, le titre suit en maigre.
pub fn song_cell(p: &egui::Painter, r: Rect, artist: &str, title: &str, strong: Color32, soft: Color32) {
    let mut job = egui::text::LayoutJob::default();
    let f = |font, color| egui::TextFormat { font_id: font, color, valign: egui::Align::Center, ..Default::default() };
    job.append(artist, 0.0, f(bold(12.5), strong));
    if !title.is_empty() {
        job.append(title, if artist.is_empty() { 0.0 } else { 9.0 }, f(reg(12.5), soft));
    }
    job.break_on_newline = false;
    job.wrap = egui::text::TextWrapping::truncate_at_width((r.width() - 12.0).max(0.0));
    job_in(p, r, job, 6.0, Align2::LEFT_CENTER, strong);
}

fn job_in(p: &egui::Painter, r: Rect, job: egui::text::LayoutJob, pad: f32, align: Align2, c: Color32) {
    let g = p.layout_job(job);
    let x = match align {
        Align2::CENTER_CENTER => r.center().x - g.size().x / 2.0,
        Align2::RIGHT_CENTER => r.right() - pad - g.size().x,
        _ => r.left() + pad,
    };
    let cp = p.with_clip_rect(r.intersect(p.clip_rect()));
    cp.galley(pos2(x, r.center().y - g.size().y / 2.0), g, c);
}

/// Secondes en « 3:40 » ou « 1:02:03 ».
pub fn hms(sec: f64) -> String {
    let s = sec.max(0.0) as i64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// Durée arrondie, vide si nulle (colonnes Intro, Outro, Durée).
pub fn dur(sec: f64) -> String {
    if sec <= 0.0 {
        String::new()
    } else {
        hms(sec.round())
    }
}

/// Sépare « fichier.mp3 - Interprète - Titre 2011 » en (interprète, titre).
/// Un nom sans interprète revient entier dans la seconde partie.
pub fn names(s: &str) -> (String, String) {
    let low = s.to_ascii_lowercase();
    let mut body = s;
    for ext in [".mp3 - ", ".wav - ", ".flac - ", ".ogg - ", ".m4a - ", ".aac - ", ".mp4 - ", ".opus - "] {
        if let Some(i) = low.find(ext) {
            body = &s[i + ext.len()..];
            break;
        }
    }
    let had_file = body.len() != s.len();
    // « 1982 - Interprète - Titre » : le numéro en tête n'est pas un interprète.
    if let Some((n, rest)) = body.split_once(" - ").filter(|_| had_file) {
        if !n.trim().is_empty() && n.trim().chars().all(|c| c.is_ascii_digit()) && rest.contains(" - ") {
            body = rest;
        }
    }
    match body.split_once(" - ") {
        Some((a, t)) if had_file => (a.trim().to_string(), t.trim().trim_start_matches("- ").trim_start_matches('-').trim().to_string()),
        _ => (String::new(), body.trim().trim_start_matches("- ").to_string()),
    }
}

// ---------------------------------------------------------------- boutons et champs

#[derive(Clone, Copy, PartialEq)]
pub enum Look {
    Primary,
    Neutral,
    Ghost,
    Danger,
}

/// Le bouton de l'application. `min` à zéro : la largeur suit le libellé.
/// Sans la permission (voir `lock`), il est grisé, porte un cadenas et dit pourquoi au survol.
pub fn btn(ui: &mut Ui, look: Look, label: &str, min: Vec2, enabled: impl Into<crate::lock::Gate>) -> Response {
    let gate = enabled.into();
    let enabled = gate.ok();
    let own;
    let label = if gate.open {
        label
    } else {
        own = crate::lock::locked_label(label);
        &own
    };
    // Une action principale désactivée ne garde pas une couleur délavée.
    let look = if !enabled && look != Look::Ghost { Look::Neutral } else { look };
    let (fill, hover, text) = match look {
        Look::Primary => (ACCENT(), ACCENT_HOVER(), ON_ACCENT()),
        Look::Neutral => (RAISED(), RAISED_HOVER(), TEXT()),
        Look::Ghost => (Color32::TRANSPARENT, RAISED(), SOFT()),
        Look::Danger => (REC(), REC_HOVER(), Color32::WHITE),
    };
    let text = if enabled { text } else { FAINT() };
    let g = ui.painter().layout_no_wrap(label.to_owned(), bold(12.0), text);
    let pad = if min.x > 0.0 { 6.0 } else { 12.0 };
    let size = vec2((g.size().x + 2.0 * pad).max(min.x), min.y.max(26.0));
    let (r, resp) = ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    if ui.is_rect_visible(r) {
        let f = if !enabled && look != Look::Ghost { CARD() } else if resp.hovered() && enabled { hover } else { fill };
        ui.painter().rect_filled(r, 7.0, f);
        if resp.has_focus() {
            ui.painter().rect_stroke(r.shrink(0.75), 7.0, Stroke::new(1.5_f32, ACCENT_TEXT()));
        }
        ui.painter().galley(r.center() - g.size() / 2.0, g, text);
    }
    if gate.open {
        resp
    } else {
        resp.on_hover_text(crate::lock::why())
    }
}

/// Bouton neutre courant : vrai si cliqué.
pub fn push(ui: &mut Ui, label: &str) -> bool {
    btn(ui, Look::Neutral, label, vec2(0.0, 30.0), true).clicked()
}
/// Petit bouton carré portant une icône.
pub fn mini(ui: &mut Ui, glyph: &str, tip: &str) -> bool {
    mini_if(ui, glyph, tip, true)
}
pub fn mini_if(ui: &mut Ui, glyph: &str, tip: &str, enabled: impl Into<crate::lock::Gate>) -> bool {
    btn(ui, Look::Ghost, glyph, vec2(26.0, 26.0), enabled).on_hover_text(tip).clicked()
}
/// Pastille à bascule (jours, heures).
pub fn chip(ui: &mut Ui, label: &str, on: bool, min: Vec2) -> bool {
    btn(ui, if on { Look::Primary } else { Look::Neutral }, label, min, true).clicked()
}

/// Case à cocher carrée, pour ne pas la confondre avec un choix exclusif.
pub fn check(ui: &mut Ui, on: &mut bool, label: &str) -> Response {
    let room = (ui.available_width() - 26.0).max(20.0);
    let g = ui.painter().layout(label.to_owned(), reg(12.5), TEXT(), room);
    let (r, mut resp) = ui.allocate_exact_size(vec2(26.0 + g.size().x, g.size().y.max(18.0) + 6.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, *on, label));
    let p = ui.painter();
    let b = Rect::from_center_size(egui::pos2(r.left() + 9.0, r.center().y), vec2(17.0, 17.0));
    let hot = resp.hovered() || resp.has_focus();
    let (fill, line) = if *on { (if hot { ACCENT_HOVER() } else { ACCENT() }, ACCENT()) } else { (FIELD(), if hot { MUTED() } else { FAINT() }) };
    p.rect(b, 4.0, fill, Stroke::new(1.0_f32, line));
    if *on {
        p.text(b.center(), Align2::CENTER_CENTER, G_CHECK, bold(12.0), ON_ACCENT());
    }
    p.galley(egui::pos2(r.left() + 26.0, r.center().y - g.size().y / 2.0), g, TEXT());
    resp
}

pub fn field(ui: &mut Ui, s: &mut String, w: f32, hint: &str, password: bool) -> Response {
    ui.add(
        egui::TextEdit::singleline(s)
            .desired_width(w - 16.0)
            .text_color(TEXT())
            .font(reg(12.5))
            .hint_text(RichText::new(hint).color(FAINT()))
            .margin(egui::Margin::symmetric(8.0, 5.0))
            .password(password),
    )
}

pub fn small_label(ui: &mut Ui, s: &str) {
    ui.label(RichText::new(s).font(reg(11.0)).color(MUTED()));
}
/// Explication en petit, qui revient à la ligne.
pub fn note(ui: &mut Ui, s: &str) {
    ui.add(egui::Label::new(RichText::new(s).font(reg(11.5)).color(MUTED())).wrap());
}
static HINTS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Montre ou masque les textes qui expliquent les fonctions (`hint`, `small_hint`).
pub fn show_hints(on: bool) {
    HINTS.store(on, std::sync::atomic::Ordering::Relaxed);
}
pub fn hints() -> bool {
    HINTS.load(std::sync::atomic::Ordering::Relaxed)
}
/// `note` qui explique une fonction : l'utilisateur peut la masquer. Un état, une erreur ou un avertissement reste en `note`.
pub fn hint(ui: &mut Ui, s: &str) {
    if hints() {
        note(ui, s);
    }
}
/// `small_label` qui explique une fonction, masqué comme `hint`.
pub fn small_hint(ui: &mut Ui, s: &str) {
    if hints() {
        small_label(ui, s);
    }
}
/// Choix d'afficher ou non les explications, sous les couleurs de l'interface.
pub fn hints_picker(ui: &mut Ui, hide: &mut bool) {
    check(ui, hide, t!("Masquer les explications des fonctions"));
    small_hint(ui, t!("Une fois le logiciel connu. Les fonctions, les alertes et les bulles au survol restent."));
}
pub fn heading(ui: &mut Ui, s: &str) {
    ui.label(RichText::new(s).font(bold(13.5)).color(TEXT()));
}
/// Titre d'une vue.
pub fn title(ui: &mut Ui, s: &str) {
    ui.label(RichText::new(s).font(bold(18.0)).color(TEXT()));
}
/// Un libellé au-dessus de son réglage.
pub fn form<R>(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        small_label(ui, label);
        add(ui)
    })
    .inner
}

/// Sélecteur en pastille entre quelques vues. Vrai si le choix a changé.
pub fn segmented<T: PartialEq + Copy>(ui: &mut Ui, items: &[(T, &str)], cur: &mut T, w: f32, per_row: usize) -> bool {
    let rows = items.len().div_ceil(per_row);
    let (r, _) = ui.allocate_exact_size(vec2(w, 6.0 + 28.0 * rows as f32), Sense::hover());
    ui.painter().rect_filled(r, 8.0, FIELD());
    segments(ui, r, items, cur, per_row)
}

/// `segmented` sur une ligne, avec une icône au bout du même bloc : (choix, icône, explication).
pub fn segmented_icon<T: PartialEq + Copy>(ui: &mut Ui, items: &[(T, &str)], (last, glyph, tip): (T, &str, &str), cur: &mut T, w: f32) -> bool {
    const ICON: f32 = 30.0;
    let (r, _) = ui.allocate_exact_size(vec2(w, 34.0), Sense::hover());
    ui.painter().rect_filled(r, 8.0, FIELD());
    let changed = segments(ui, r.with_max_x(r.right() - ICON), items, cur, items.len());
    let cr = Rect::from_min_max(pos2(r.right() - ICON - 3.0, r.top() + 3.0), r.max - vec2(3.0, 3.0));
    let resp = ui.interact(cr, ui.id().with(("seg_icon", r.min.x as i32, r.min.y as i32)), Sense::click()).on_hover_text(tip);
    let hit = resp.clicked() && *cur != last;
    if hit {
        *cur = last;
    }
    let sel = *cur == last;
    if sel {
        ui.painter().rect_filled(cr, 6.0, RAISED());
    }
    center(ui.painter(), cr, glyph, bold(13.0), if sel { TEXT() } else if resp.hovered() { SOFT() } else { MUTED() });
    changed || hit
}

fn segments<T: PartialEq + Copy>(ui: &mut Ui, r: Rect, items: &[(T, &str)], cur: &mut T, per_row: usize) -> bool {
    let cw = (r.width() - 6.0) / per_row as f32;
    let mut changed = false;
    for (k, (t, label)) in items.iter().enumerate() {
        let min = pos2(r.left() + 3.0 + (k % per_row) as f32 * cw, r.top() + 3.0 + (k / per_row) as f32 * 28.0);
        let cr = Rect::from_min_size(min, vec2(cw, 28.0));
        let resp = ui.interact(cr, ui.id().with(("seg", r.min.x as i32, r.min.y as i32, k)), Sense::click());
        if resp.clicked() && *cur != *t {
            *cur = *t;
            changed = true;
        }
        let sel = *cur == *t;
        if sel {
            ui.painter().rect_filled(cr, 6.0, RAISED());
        }
        // Un libellé plus long dans une autre langue s'écrit plus petit plutôt que coupé.
        let fits = |z: &f32| ui.painter().layout_no_wrap(label.to_string(), bold(*z), TEXT()).size().x <= cr.width() - 2.0;
        let size = [12.0, 11.0, 10.0].into_iter().find(fits).unwrap_or(9.0);
        center(ui.painter(), cr, label, bold(size), if sel { TEXT() } else if resp.hovered() { SOFT() } else { MUTED() });
    }
    changed
}

pub fn window_frame() -> egui::Frame {
    egui::Frame::none()
        .fill(PANEL())
        .stroke(Stroke::new(1.0_f32, LINE()))
        .rounding(12.0)
        .shadow(egui::Shadow { offset: vec2(0.0, 10.0), blur: 32.0, spread: 0.0, color: Color32::from_black_alpha(150) })
        .inner_margin(egui::Margin::same(16.0))
}

/// Bloc de réglages à l'intérieur d'une vue.
pub fn card() -> egui::Frame {
    egui::Frame::none().fill(PANEL()).rounding(10.0).inner_margin(egui::Margin::same(14.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Aucun carré blanc : chaque caractère de chaque langue a son dessin, dans chaque police, et une ligne en japonais
    /// n'est pas plus haute qu'une autre.
    #[test]
    fn toutes_les_langues_se_dessinent() {
        let ctx = egui::Context::default();
        install(&ctx);
        let _ = ctx.run(Default::default(), |_| {});
        let mut all: std::collections::BTreeSet<char> = "宇多田ヒカル 髙橋﨑 ｶﾞﾝﾀﾞﾑ ＡＢＣ１２３ ～〜ー々〆ヶ♪☆①㈱「」『』【】…".chars().filter(|c| *c != ' ').collect();
        for (_, name, json) in crate::i18n::LANGS {
            all.extend(name.chars());
            let texts: std::collections::HashMap<String, String> = serde_json::from_str(json.trim_start_matches('\u{feff}')).unwrap();
            all.extend(texts.values().flat_map(|t| t.chars()).filter(|c| !c.is_whitespace() && !c.is_control()));
        }
        for f in [reg(12.5), bold(12.5), mono(12.0)] {
            let missing: String = all.iter().filter(|c| !ctx.fonts(|x| x.has_glyph(&f, **c))).collect();
            assert!(missing.is_empty(), "{f:?} : {missing}");
            let high = |s: &str| ctx.fonts(|x| x.layout_no_wrap(s.into(), f.clone(), TEXT()).size().y);
            assert_eq!(high("Suivant"), high("次の曲へ進む"));
        }
    }
    #[test]
    fn names_split_artist_and_title() {
        let n = |s: &str| names(s);
        assert_eq!(n("03. A.mp3 - Sunset Parade - Blue Horizon 2011"), ("Sunset Parade".into(), "Blue Horizon 2011".into()));
        assert_eq!(n("x.MP3 -  - Sans interprète"), (String::new(), "Sans interprète".into()));
        assert_eq!(n("a.mp3 - 1982 - Hall & Oates - Maneater"), ("Hall & Oates".into(), "Maneater".into()));
        assert_eq!(n("a.mp3 - 1975 - Chocolate"), ("1975".into(), "Chocolate".into()));
        assert_eq!(n("a.mp3 - Aneka - - Japanese Boy"), ("Aneka".into(), "Japanese Boy".into()));
        assert_eq!(n("Jingle Pub Début"), (String::new(), "Jingle Pub Début".into()));
        assert_eq!(n("VoiceTrack 261224.wav"), (String::new(), "VoiceTrack 261224.wav".into()));
        assert_eq!(n("Evénement : Top - 7h"), (String::new(), "Evénement : Top - 7h".into()));
    }
    #[test]
    fn durations() {
        assert_eq!(dur(0.0), "");
        assert_eq!(dur(200.6), "3:21");
        assert_eq!(hms(3723.0), "1:02:03");
    }
}
