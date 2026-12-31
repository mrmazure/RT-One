//! Éditeur de mix, présenté comme un DAW.
//!
//! Un seul bloc, une seule échelle de temps : chaque fichier a sa piste, l'une au-dessus de l'autre,
//! et la dernière reçoit les fonds sonores. Les points se tirent à la souris ; tirer un clip le cale
//! sur le précédent, c'est-à-dire déplace le point Outro de celui-ci. Un fichier tiré depuis la
//! colonne de gauche s'intercale et décale la suite.
//!
//! Les points ne valent que pour ce passage : ils sont appliqués aux objets de la file d'attente
//! (ou à celui qui est à l'antenne). La fiche de la chanson ne change que sur demande, au clic droit.
//!
//! Un fond sonore de la playlist démarre avec l'objet qui le suit et tourne en boucle jusqu'au prochain
//! élément qui n'est ni une voix ni une superposition (ou marqué « Stoppe le fond sonore ») : ses deux
//! bords se calent donc sur des débuts de clip. S'il a un point Intro, il joue d'abord ce début tout seul,
//! à plein volume, et le clip qui le suit part à ce point.

use crate::i18n::tr;
use crate::lock::Key;
use crate::app::{item_key, App};
use crate::audio::{Analyzer, Audio, Loading, Ram};
use crate::dialog::dialog;
use crate::editors::{action, right, mark_colors, MARK_NAMES};
use crate::mix_lib::{MixLib, LIB_W};
use crate::model::{fade_in_gain, fmt_mmss_cent, fmt_ms, Command, Database, FadeCurve, ItemKind, Jingle, Marks, MixMode, PlaylistItem, Settings, Song};
use crate::theme::*;
use crate::widgets::{self, compact_menu, kind_icon, menu_row, tinted, Icon};
use egui::{pos2, vec2, Align2, Color32, Rect, RichText, Sense, Stroke, Ui};
use rodio::Sink;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

/// Une piste est préparée ce temps avant son entrée.
const PRELOAD: f64 = 3.0;
/// Passage d'un son à l'autre quand une piste en cours de lecture est déplacée.
const SWAP: f32 = 0.06;

/// Bandeau de titre d'un clip, règle de temps en haut, piste des fonds sonores en bas.
const STRIP_H: f32 = 18.0;
const RULER_H: f32 = 24.0;
const BED_H: f32 = 70.0;
/// En dessous, les pistes défilent au lieu de rétrécir.
const TRACK_MIN: f32 = 60.0;
/// Clips gardés en mémoire de chaque côté du clip choisi.
const NEAR: usize = 4;
/// Hauteur des pistes des clips : à l'ouverture, au minimum, au maximum.
pub(crate) const TRACKS_H: f32 = 340.0;
pub(crate) const TRACKS_MIN: f32 = 4.0 * TRACK_MIN;
pub(crate) const TRACKS_MAX: f32 = 1200.0;
/// Hauteur de la timeline en plus des pistes des clips.
pub(crate) const TIMELINE_H: f32 = RULER_H + BED_H;
/// Hauteur prise par tout ce qui n'est pas la timeline.
const CHROME_H: f32 = 192.0;
/// Réglages de l'enchaînement choisi, espacement compris.
const JOINT_H: f32 = 86.0;

/// Ce qui se tire à la souris.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Part {
    Start,
    Intro,
    /// Point où démarre la piste suivante.
    Outro,
    End,
    /// Moment où la piste se tait : bord droit du clip.
    Fade,
    /// Fin du fondu d'entrée, qui part du Début.
    FadeIn,
    /// La piste entière : cale l'Outro de la piste précédente.
    Track,
    /// Point Intro d'un fond sonore : la voix commence là.
    BedIntro,
    /// Bords, corps ou poignée de fondu d'un fond sonore.
    BedFrom,
    BedTo,
    BedTrack,
    BedFade,
}

/// Où poser un fichier ; les nombres sont des rangs de clip.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Drop {
    Insert(usize),
    Replace(usize),
    Bed(usize),
}

/// Fond sonore, du début du clip `from` au début du clip `to`.
#[derive(Clone)]
struct BedClip {
    item: PlaylistItem,
    fresh: bool,
    from: usize,
    /// Le nombre de clips : jusqu'à la fin du dernier.
    to: usize,
    /// Arrêté plus tôt que prévu, au début du clip `to`.
    cut: bool,
    /// Déjà à l'antenne : il ne peut plus être déplacé ni retiré.
    live: bool,
    /// Point Intro à l'ouverture, pour « Rétablir ».
    intro0: f64,
    /// Durée personnalisée du fondu de sortie (s) ; 0 = durée par défaut (`bg_fade`).
    fade_len: f64,
    /// Rien ne l'arrête dans la partie affichée : il continue après, comme avant l'ouverture.
    endless: bool,
    peaks: Vec<f32>,
}

impl BedClip {
    fn new(item: PlaylistItem, from: usize) -> Self {
        let (intro0, fade_len) = (item.marks.intro, item.fade_out.max(0.0));
        BedClip { item, fresh: false, from, to: from, cut: false, live: false, intro0, fade_len, endless: true, peaks: vec![] }
    }
    /// Durée de son début, joué seul à plein volume avant le clip `from`.
    fn lead(&self) -> f64 {
        self.item.intro_len()
    }
    fn set_intro(&mut self, v: f64) {
        let m = &mut self.item.marks;
        m.intro = v.max(m.start + 0.1).min(m.end.max(m.start + 0.1));
    }
    /// Fondu de sortie, à partir du moment où il s'arrête.
    fn fade(&self, bg_fade: f64) -> f64 {
        if self.fade_len > 0.05 { self.fade_len } else { bg_fade.max(0.6) }
    }
}

/// Points affichés, avec leur rang dans `MARK_NAMES` et `mark_colors()`.
const POINTS: [(Part, usize); 4] = [(Part::Start, 0), (Part::Intro, 1), (Part::Outro, 4), (Part::End, 5)];

/// Ce que contient une piste.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Slot {
    /// Objet de la playlist, ou voix déjà enregistrée.
    Ready,
    /// Voix à enregistrer.
    Empty,
    /// Voix en cours d'enregistrement.
    Live,
}

/// Une piste ; toutes les positions sont en secondes d'écoute dans le fichier : un fichier accéléré y est plus court.
#[derive(Clone)]
pub(crate) struct MixRow {
    pub uid: u64,
    /// Place dans la playlist à l'ouverture.
    pub idx: usize,
    pub on_air: bool,
    /// Pas encore dans la playlist.
    pub fresh: bool,
    pub slot: Slot,
    pub item: PlaylistItem,
    /// Vitesse de lecture, comme à l'antenne.
    speed: f64,
    /// Longueur du fichier.
    pub file: f64,
    pub start: f64,
    /// Zéro : pas de point Intro.
    pub intro: f64,
    /// Zéro : pas de point Outro (repère où le chanteur s'arrête / zone de voice track).
    pub outro: f64,
    pub end: f64,
    pub fade: f64,
    /// Durée du fondu d'entrée, à partir du Début ; zéro : départ net.
    pub rise: f64,
    /// Sur une voix : son retard sur la chanson suivante, partie avant elle (`PlaylistItem::late`).
    late: f64,
    /// Début, Intro, Outro, Next, fondus (sortie, entrée) et retard à l'ouverture, pour « Rétablir ».
    orig: [f64; 7],
}

impl MixRow {
    pub fn new(item: PlaylistItem, idx: usize, on_air: bool) -> Self {
        let speed = if item.speed.is_finite() && item.speed > 0.0 { item.speed.clamp(0.25, 4.0) } else { 1.0 };
        let end = item.marks.end.max(1.0) / speed;
        let start = (item.marks.start.max(0.0) / speed).min(end - 0.1);
        let fade = item.fade_out.max(0.0) / speed;
        let rise = item.marks.fade_in.max(0.0) / speed;
        let (intro, outro) = (item.marks.intro / speed, item.marks.outro / speed);
        MixRow {
            orig: [start, intro, outro, end, fade, rise, item.late],
            speed,
            uid: item.uid,
            idx,
            on_air,
            fresh: false,
            slot: Slot::Ready,
            file: end,
            start,
            intro,
            outro,
            end,
            fade,
            rise,
            late: item.late,
            item,
        }
    }

    /// La même piste, comptée en secondes de fichier comme les points des fiches.
    fn in_file(&self) -> MixRow {
        let v = self.speed;
        let [a, b, c, d, e, f, late] = self.orig;
        MixRow {
            speed: 1.0,
            file: self.file * v,
            start: self.start * v,
            intro: self.intro * v,
            outro: self.outro * v,
            end: self.end * v,
            fade: self.fade * v,
            rise: self.rise * v,
            orig: [a * v, b * v, c * v, d * v, e * v, f * v, late],
            ..self.clone()
        }
    }

    fn has_outro(&self) -> bool {
        self.outro > self.start && self.outro < self.end
    }

    /// Départ d'un élément suivant (non-voix) : uniquement au point Next (`end`) pour une chanson.
    /// Sur une voix, Outro reste le repère de calage de l'intro suivante.
    fn next(&self) -> f64 {
        if self.item.kind.is_voice() && self.has_outro() && self.item.mix != MixMode::NoMix {
            self.outro
        } else {
            self.end
        }
    }

    /// Départ d'un Voice Track / Voice Outro sur cette piste.
    fn voice_point(&self) -> f64 {
        if self.has_outro() && self.item.mix != MixMode::NoMix {
            self.outro
        } else {
            self.end
        }
    }

    /// La piste continue-t-elle après le départ de la suivante ? Seul un objet « sans mix » s'arrête
    /// à son Next.
    fn overlaps(&self) -> bool {
        self.item.mix != MixMode::NoMix
    }

    /// Durée du fondu d'entrée, qui tient toujours dans la piste ; zéro s'il n'y en a pas.
    fn rise_len(&self) -> f64 {
        if self.rise > 0.05 { self.rise.min((self.end - self.start).max(0.0)) } else { 0.0 }
    }

    /// Position d'un point, zéro s'il n'existe pas.
    pub fn get(&self, part: Part) -> f64 {
        match part {
            Part::Start => self.start,
            Part::Intro if self.intro > self.start && self.intro < self.end => self.intro,
            Part::Outro if self.has_outro() => self.outro,
            Part::Intro | Part::Outro | Part::Fade | Part::FadeIn | Part::Track | Part::BedIntro | Part::BedFrom | Part::BedTo | Part::BedTrack | Part::BedFade => 0.0,
            Part::End => self.end,
        }
    }

    fn set(&mut self, part: Part, v: f64) {
        match part {
            // L'Outro garde sa place entre Début et Next, l'Intro aussi.
            Part::Start => self.start = v.min(if self.has_outro() { self.outro } else { self.end } - 0.1).max(0.0),
            Part::Intro => self.intro = v.min(self.end - 0.1).max(self.start + 0.1),
            Part::Outro => {
                let v = v.max(self.start + 0.1);
                self.outro = if v >= self.end { 0.0 } else { v };
            }
            Part::End => self.end = v.min(self.file).max(self.start + 0.5),
            Part::Fade | Part::FadeIn | Part::Track | Part::BedIntro | Part::BedFrom | Part::BedTo | Part::BedTrack | Part::BedFade => {}
        }
    }

    fn clear(&mut self, part: Part) {
        match part {
            Part::Intro => self.intro = 0.0,
            Part::Outro => self.outro = 0.0,
            _ => {}
        }
    }

    /// Reporte les points sur un objet de playlist. Vrai si la fin a changé.
    fn write(&self, item: &mut PlaylistItem) -> bool {
        if self.speed != 1.0 {
            return self.in_file().write(item);
        }
        // Découpé ici sur son refrain.
        if self.item.refrain && !item.refrain {
            item.to_refrain((self.item.marks.start, self.item.marks.end));
        }
        if spot_like(item.kind) && spot_like(self.item.kind) {
            item.kind = self.item.kind;
        }
        item.over_bed = self.item.over_bed;
        item.marks.start = self.start;
        // Dans une piste raccourcie, il monte jusqu'au bout, comme à l'écoute.
        item.marks.fade_in = self.rise_len();
        item.marks.intro = self.get(Part::Intro);
        // Une voix qui se cale seule garde ce calage tant que son point n'est pas touché.
        let own = crate::voice_track::auto(item);
        let kept = |v: f64, i: usize| own && (v - self.orig[i]).abs() < 0.005;
        if !(kept(self.outro, 2) && kept(self.late, 6)) {
            item.marks.outro = self.get(Part::Outro);
            item.late = self.late;
        }
        item.fade_out = self.fade;
        item.speech_end = self.item.speech_end;
        // Mix réglé ici : le calcul automatique n'y touche plus.
        let now = [self.start, self.intro, self.outro, self.end, self.fade, self.rise, self.late];
        if now.iter().zip(&self.orig).any(|(a, b)| (a - b).abs() > 0.005) {
            item.points = crate::automix::Points::Done;
        }
        // La fin n'est écrite que si elle a changé : certains objets n'ont pas de durée.
        let moved = (self.end - self.item.marks.end.max(1.0)).abs() > 0.005;
        if moved {
            item.marks.end = self.end;
        }
        moved
    }

    /// Points et fondu à inscrire dans la fiche, à partir de ceux qu'elle contient. Le refrain, qui
    /// ne se règle pas ici, est conservé.
    fn sheet(&self, old: &Marks, old_fade: f64) -> (Marks, f64) {
        if self.speed != 1.0 {
            return self.in_file().sheet(old, old_fade);
        }
        let same = |a: f64, b: f64| (a - b).abs() < 0.005;
        let [start, intro, outro, end, _, rise, _] = self.orig;
        // À l'antenne, « Refrain » et « Passer l'Intro » déplacent les points pour ce passage : ceux
        // qu'on n'a pas retouchés restent alors tels quels dans la fiche.
        let refrain = self.on_air && old.refrain_out > old.refrain_in && same(start, old.refrain_in) && same(end, old.refrain_out);
        let skipped = self.on_air && old.intro > old.start && same(start, old.intro);
        let mut m = old.clone();
        if !((refrain || skipped) && same(self.start, start)) {
            m.start = self.start;
        }
        if !((refrain || skipped) && same(self.rise, rise)) && !same(self.rise, old.fade_in) {
            m.fade_in = self.rise_len();
        }
        // L'Intro rejointe par un Début déplacé par « Passer l'Intro » n'a pas disparu.
        if !((refrain || skipped) && same(self.intro, intro)) {
            m.intro = self.get(Part::Intro);
        }
        if !(refrain && same(self.outro, outro)) {
            m.outro = self.get(Part::Outro);
        }
        // Certains objets n'ont pas de durée : leur fin n'est écrite que si on l'a placée.
        if !(same(self.end, end) && (refrain || self.item.marks.end <= 0.0)) {
            m.end = self.end;
        }
        (m, if same(self.fade, old_fade) { old_fade } else { self.fade })
    }
}

/// Fichiers dont on choisit s'ils coupent le fond sonore ou passent par-dessus.
fn spot_like(k: ItemKind) -> bool {
    matches!(k, ItemKind::File | ItemKind::Jingle | ItemKind::Overlay)
}

/// Passe sur le fond sonore sans l'arrêter.
fn over_bed(it: &PlaylistItem) -> bool {
    it.kind.is_voice() || it.on_bed()
}

/// Fiche d'un clip dans la base : rang de la chanson, ou du jingle.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Sheet {
    Song(usize),
    Jingle(usize),
    Spot(usize),
}

fn sheet_of(db: &Database, r: &MixRow) -> Option<Sheet> {
    // Une chanson aléatoire n'est pas encore choisie ; les bornes d'un refrain ne sont pas celles de la chanson.
    if r.slot != Slot::Ready || r.item.undecided() || r.item.refrain {
        return None;
    }
    let path = r.item.path.trim();
    let is = |p: &str| !path.is_empty() && p.eq_ignore_ascii_case(path);
    match (r.item.kind, r.item.song_id) {
        (_, Some(id)) => db.songs.iter().position(|s| s.id == id).map(Sheet::Song),
        (ItemKind::Song | ItemKind::File, None) => db.songs.iter().position(|s| is(&s.path)).map(Sheet::Song),
        (ItemKind::Jingle, None) => db.jingles.iter().position(|j| is(&j.path)).map(Sheet::Jingle),
        (ItemKind::Spot, None) => db.spots.iter().position(|s| is(&s.path)).map(Sheet::Spot),
        _ => None,
    }
}

/// Points et fondu actuels d'une fiche.
fn sheet_points(db: &Database, s: Sheet) -> (&Marks, f64) {
    match s {
        Sheet::Song(i) => (&db.songs[i].marks, db.songs[i].fade_out),
        Sheet::Jingle(i) => (&db.jingles[i].marks, db.jingles[i].fade_out),
        Sheet::Spot(i) => (&db.spots[i].marks, db.spots[i].fade_out),
    }
}

/// La fiche d'un clip a-t-elle d'autres points que lui ? `None` : il n'a pas de fiche.
fn sheet_differs(db: &Database, r: &MixRow) -> Option<bool> {
    let (old, fade) = sheet_points(db, sheet_of(db, r)?);
    let (m, f) = r.sheet(old, fade);
    let far = |a: f64, b: f64| (a - b).abs() >= 0.005;
    Some(far(m.start, old.start) || far(m.intro, old.intro) || far(m.outro, old.outro) || far(m.end, old.end) || far(m.fade_in, old.fade_in) || far(f, fade))
}

/// Remplace les points de la fiche par ceux du clip. Les autres passages prévus suivent s'ils ont
/// encore les anciens points de la fiche ; ceux du mix (`keep`) attendent « Appliquer ».
fn update_sheet(db: &mut Database, r: &MixRow, keep: &[u64], may: crate::model::May) -> Option<(Sheet, Marks, f64)> {
    let sheet = sheet_of(db, r)?;
    let (old, old_fade) = sheet_points(db, sheet);
    let old = old.clone();
    let (marks, fade) = r.sheet(&old, old_fade);
    let (id, path) = match sheet {
        Sheet::Song(i) => {
            let s = &mut db.songs[i];
            (s.marks, s.fade_out) = (marks.clone(), fade);
            s.points = crate::automix::Points::Done;
            (Some(s.id), String::new())
        }
        Sheet::Jingle(i) => {
            let j = &mut db.jingles[i];
            (j.marks, j.fade_out) = (marks.clone(), fade);
            j.points = crate::automix::Points::Done;
            (None, j.path.clone())
        }
        Sheet::Spot(i) => {
            let s = &mut db.spots[i];
            (s.marks, s.fade_out) = (marks.clone(), fade);
            s.points = crate::automix::Points::Done;
            (None, s.path.clone())
        }
    };
    db.sync_preset(&r.item.path, &marks, fade);
    // Le même fichier rangé ailleurs (habillage, publicités...) a les mêmes points.
    db.share_points(&PlaylistItem { kind: ItemKind::File, path: r.item.path.clone(), marks: marks.clone(), fade_out: fade, ..Default::default() }, may);
    for it in db.queue.iter_mut().filter(|it| !keep.contains(&it.uid) && it.marks == old && it.fade_out == old_fade) {
        let same = match id {
            Some(id) => it.song_id == Some(id),
            None => it.kind == r.item.kind && it.path.eq_ignore_ascii_case(&path),
        };
        if same {
            (it.marks, it.fade_out) = (marks.clone(), fade);
        }
    }
    Some((sheet, marks, fade))
}

/// Contenu du mix à un moment, pour y revenir.
#[derive(Clone)]
struct Step {
    rows: Vec<MixRow>,
    beds: Vec<BedClip>,
    removed: Vec<u64>,
    absorbed: Vec<u64>,
}

/// Suite de la playlist à ajouter au mix : la partie à parcourir, et le rang des clips.
struct Beyond {
    span: std::ops::Range<usize>,
    rows: Vec<usize>,
    /// L'objet à l'antenne, qui n'est plus dans la playlist.
    air: Option<u64>,
}

/// Fin de chaque fond sonore, comme à l'antenne : le prochain clip qui n'est ni une voix ni une superposition,
/// ou le fond sonore suivant. Il peut être arrêté avant (`cut`), jamais après.
fn fit(rows: &[MixRow], beds: &mut [BedClip]) {
    let n = rows.len();
    let from: Vec<usize> = beds.iter().map(|b| b.from).collect();
    for b in beds {
        let next = from.iter().copied().filter(|f| *f > b.from).min();
        let stop = (b.from..n).find(|k| rows[*k].item.ends_bed()).into_iter().chain(next).min();
        let most = stop.unwrap_or(n);
        b.cut &= b.to > b.from && (b.to < most || (b.to == n && stop.is_none()));
        if !b.cut {
            b.to = most;
        }
        b.endless = !b.cut && stop.is_none();
    }
}

impl Step {
    /// Relève les fonds sonores de cette partie de la playlist, et ce qui les arrête. Les clips avant `base` n'en viennent pas.
    fn adopt(&mut self, items: &[PlaylistItem], span: std::ops::Range<usize>, base: usize) {
        for (i, it) in items.iter().enumerate().take(span.end).skip(span.start) {
            if self.removed.contains(&it.uid) || self.absorbed.contains(&it.uid) || self.beds.iter().any(|b| !b.fresh && !b.live && b.item.uid == it.uid) {
                continue;
            }
            // Premier clip à partir de cet objet ; la voix se place avant l'objet de même rang.
            let rank = self.rows.iter().skip(base).position(|r| !r.on_air && if r.uid == VOICE_UID { r.idx > i } else { r.idx >= i });
            let Some(k) = rank.map(|k| k + base) else { break };
            let mut closed = false;
            let hidden = !timed(it) && it.kind != ItemKind::Bed && (it.ends_bed() || it.kind == ItemKind::Template);
            if it.stop_bed || it.command == Some(Command::StopBed) || hidden {
                for b in self.beds.iter_mut().filter(|b| !b.cut && b.endless && b.from < k) {
                    b.to = k;
                    b.cut = true;
                    closed = true;
                }
                if closed && it.kind == ItemKind::Command && it.on_start.is_empty() {
                    self.absorbed.push(it.uid);
                } else if closed && self.rows[k].uid == it.uid {
                    self.rows[k].item.stop_bed = false;
                }
            }
            if it.kind == ItemKind::Bed {
                let item = PlaylistItem { stop_bed: it.stop_bed && !closed, ..it.clone() };
                self.beds.push(BedClip::new(item, k));
            }
        }
        fit(&self.rows, &mut self.beds);
    }

    /// Ajoute des clips de la playlist au début ou à la fin, avec leurs fonds sonores.
    fn join(&mut self, new: &[MixRow], items: &[PlaylistItem], span: std::ops::Range<usize>, live: Option<&PlaylistItem>, front: bool) {
        // La playlist a pu avancer depuis l'ouverture : une voix à placer suit l'objet qui la précède.
        let mut moved = 0;
        for r in self.rows.iter_mut().filter(|r| !r.on_air) {
            if !r.fresh {
                let now = locate(items, r).unwrap_or(0);
                moved = now as isize - r.idx as isize;
                r.idx = now;
            } else if r.idx > 0 {
                r.idx = r.idx.saturating_add_signed(moved);
            }
        }
        if !front {
            let base = self.rows.len();
            self.rows.extend_from_slice(new);
            return self.adopt(items, span, base);
        }
        let n = new.len();
        for b in &mut self.beds {
            b.from += n;
            b.to += n;
        }
        self.rows.splice(0..0, new.iter().cloned());
        if let Some(it) = live.filter(|_| span.start == 0 && !self.beds.iter().any(|b| b.live)) {
            let mut b = BedClip { live: true, ..BedClip::new(it.clone(), 0) };
            if self.rows[0].on_air {
                b.item.marks.intro = 0.0;
            }
            self.beds.push(b);
        }
        self.adopt(items, span, 0);
    }

    /// Ce qui compte comme un changement : ni la longueur mesurée d'un fichier, ni sa forme d'onde.
    fn same(&self, o: &MixEditorState) -> bool {
        let near = |a: f64, b: f64| (a - b).abs() < 0.0005;
        self.rows.len() == o.rows.len()
            && self.beds.len() == o.beds.len()
            && self.removed == o.removed
            && self.rows.iter().zip(&o.rows).all(|(a, b)| {
                let v = |r: &MixRow| [r.start, r.intro, r.outro, r.end, r.fade, r.rise, r.late];
                let n = |r: &MixRow| (r.fresh, r.item.kind, r.item.refrain, r.item.stop_bed, r.item.over_bed, r.item.volume);
                a.item.path == b.item.path && n(a) == n(b) && v(a).iter().zip(v(b)).all(|(x, y)| near(*x, y))
            })
            && self.beds.iter().zip(&o.beds).all(|(a, b)| {
                a.item.path == b.item.path && (a.from, a.to, a.cut, a.item.volume) == (b.from, b.to, b.cut, b.item.volume) && near(a.item.marks.intro, b.item.marks.intro) && near(a.fade_len, b.fade_len)
            })
    }
}

#[derive(Clone, Copy)]
struct Drag {
    k: usize,
    part: Part,
    /// Instant de la timeline où la souris a pris la poignée.
    from: f64,
    /// Valeur au même moment.
    value: f64,
    /// Place du fichier sur la timeline au même moment.
    origin: f64,
    /// La voix partait après la chanson suivante : elles se déplacent l'une sans l'autre.
    loose: bool,
}

/// Poignée dessinée : piste, point, abscisse et étiquette.
struct Handle {
    k: usize,
    part: Part,
    x: f32,
    label: Rect,
}

/// Son d'une piste, prêt ou en train de jouer.
struct Clip {
    /// Rien si le fichier est illisible ou absent.
    sink: Option<Sink>,
    /// Place du fichier sur la timeline pour laquelle il a été préparé.
    origin: f64,
    /// Position dans le fichier où il attend, en pause.
    held: Option<f64>,
    /// Montée du volume, quand il en remplace un autre.
    ramp: Option<Instant>,
}

/// Lecture d'une piste pendant l'écoute du mix.
#[derive(Default)]
struct Voice {
    clip: Option<Clip>,
    /// Remplaçant en préparation : place du fichier, et position d'attente s'il est en pause.
    load: Option<(Loading, f64, Option<f64>)>,
    vol: f32,
    /// Baisse sous une voix : 0 au volume normal, 1 au volume de fond.
    duck: f64,
}

impl Voice {
    fn sounding(&self) -> bool {
        self.clip.as_ref().is_some_and(|c| c.sink.is_some() && c.held.is_none())
    }

    /// Libère la piste ; ce qu'elle jouait s'éteint avec `old`.
    fn retire(&mut self, old: &mut Vec<Fading>) {
        self.load = None;
        if let Some(Clip { sink: Some(sink), held: None, .. }) = self.clip.take() {
            old.push(Fading { sink, vol: self.vol, since: Instant::now() });
        }
    }

    /// Prend le remplaçant dès qu'il est prêt.
    fn swap(&mut self, old: &mut Vec<Fading>) {
        let Some(sink) = self.load.as_ref().and_then(|l| l.0.poll()) else { return };
        let (_, origin, held) = self.load.take().unwrap();
        let ramp = (held.is_none() && self.sounding()).then(Instant::now);
        self.retire(old);
        self.clip = Some(Clip { sink, origin, held, ramp });
    }

    fn set_volume(&mut self, vol: f64) {
        self.vol = vol as f32;
        if let Some(c) = &self.clip {
            if let Some(s) = &c.sink {
                s.set_volume(self.vol * c.ramp.map_or(1.0, |t| (t.elapsed().as_secs_f32() / SWAP).min(1.0)));
            }
        }
    }
}

/// Son remplacé, qui s'éteint.
struct Fading {
    sink: Sink,
    vol: f32,
    since: Instant,
}

/// Place d'une piste telle qu'on l'entend.
#[derive(Clone, Copy, Default)]
struct Spot {
    origin: f64,
    start: f64,
    /// Fin de la parole, pour une voix : la musique reste baissée jusque-là.
    talk: f64,
    /// Fondu : son départ et sa durée ; puis le moment où la piste se tait.
    fade_from: f64,
    fade: f64,
    silent: f64,
    /// Durée du fondu d'entrée.
    rise: f64,
}

/// Place d'un fond sonore telle qu'on l'entend : début, arrêt, et fin de son intro.
#[derive(Clone, Copy, Default)]
struct BedSpot {
    from: f64,
    to: f64,
    intro: f64,
}

#[derive(Clone, Default)]
struct Layout {
    tracks: Vec<Spot>,
    beds: Vec<BedSpot>,
}

/// Voix à enregistrer, demandée depuis le mix : son rang, et l'endroit de la piste précédente où
/// elle commence (sinon à son Outro ou à son Next).
#[derive(Clone, Copy)]
pub(crate) struct RecAsk {
    pub at: usize,
    pub from: Option<f64>,
}

pub struct MixEditorState {
    pub(crate) rows: Vec<MixRow>,
    /// Clip choisi.
    pub(crate) focus: usize,
    /// Défilement vertical des pistes, et demande d'y amener le clip choisi.
    scroll: f32,
    to_focus: bool,
    /// Partie visible de la timeline.
    pub(crate) view: (f64, f64),
    follow: bool,
    autoplay: bool,
    drag: Option<Drag>,
    pub(crate) playhead: f64,
    /// Rien ne se déplace à la souris pendant un enregistrement.
    pub(crate) locked: bool,
    /// Nombre de pistes jouées pendant l'écoute.
    pub(crate) audible: usize,
    pub playing: bool,
    since: Option<Instant>,
    play_from: f64,
    /// Fin de l'écoute d'un seul enchaînement.
    stop_at: Option<f64>,
    /// Clip en train de passer à l'antenne, et position dans son fichier.
    air: Option<(usize, f64)>,
    voices: Vec<Voice>,
    /// Fichiers du mix, ouverts d'avance pour être joués de n'importe où sans attendre.
    ram: HashMap<String, Arc<Ram>>,
    /// Sons remplacés, le temps qu'ils s'éteignent.
    old: Vec<Fading>,
    /// Mise en place telle qu'on l'entend : figée pendant qu'on tire à la souris.
    heard: Layout,
    /// La lecture attend que ses pistes soient prêtes.
    cue: bool,
    /// Enregistrement demandé, et possible ou non en ce moment.
    pub(crate) ask: Option<RecAsk>,
    pub(crate) can_rec: bool,
    /// La playlist continue-t-elle avant et après les clips affichés ? Et la suite demandée : vrai pour ce qui précède.
    wider: (bool, bool),
    more: Option<bool>,
    /// Pour chaque clip : `None` sans fiche dans la base, sinon ses points diffèrent-ils de la fiche ?
    /// Vide dans l'enregistreur, qui change des points pour un seul passage.
    pub(crate) sheets: Vec<Option<bool>>,
    /// Pour chaque clip : le refrain de sa chanson, s'il est placé. Vide dans l'enregistreur.
    pub(crate) refrains: Vec<Option<(f64, f64)>>,
    /// Clip dont les points doivent remplacer ceux de la fiche, et compte rendu.
    to_sheet: Option<usize>,
    /// Par clip : sa fiche peut-elle être changée sur ce poste ?
    sheet_keys: Vec<Key>,
    note: Option<String>,
    /// Contenus d'avant chaque changement, et celui d'après le dernier.
    past: Vec<Step>,
    /// Fermeture demandée avec des changements : la question est posée.
    asking: bool,
    last: Option<Step>,
    curve: FadeCurve,
    default_fade: f64,
    beds: Vec<BedClip>,
    bed_voices: Vec<Voice>,
    /// Réglages retenus pour chaque fichier de fond sonore, s'il est posé ici.
    pub(crate) presets: std::collections::BTreeMap<String, crate::model::BedPreset>,
    /// Objets à retirer de la playlist, et ordres d'arrêt remplacés par le bord d'un fond sonore.
    removed: Vec<u64>,
    absorbed: Vec<u64>,
    /// Place de repli si les voisins ont quitté la playlist.
    pub(crate) at: usize,
    /// Vrai quand l'éditeur de mix travaille sur la playlist en cours d'édition (et non à l'antenne).
    pub(crate) to_editor: bool,
    /// La playlist est verrouillée : on ne peut rien en retirer.
    pub(crate) keep_all: bool,
    /// Une voix seule, sans autre clip ni fond : la colonne « Fichiers » ne sert pas.
    pub(crate) solo: bool,
    /// Baisse de la musique sous une voix : volume, durée, courbe et avancement.
    bg: f64,
    bg_fade: f64,
    duck_curve: FadeCurve,
    /// Volume visé par la normalisation, si elle est en marche.
    lufs: Option<f32>,
}

impl MixEditorState {
    pub(crate) fn new(rows: Vec<MixRow>, focus: usize, st: &Settings) -> Self {
        MixEditorState {
            focus: focus.min(rows.len() - 1),
            rows,
            scroll: 0.0,
            to_focus: true,
            view: (0.0, 10.0),
            follow: false,
            autoplay: true,
            drag: None,
            playhead: 0.0,
            locked: false,
            audible: usize::MAX,
            playing: false,
            since: None,
            play_from: 0.0,
            stop_at: None,
            air: None,
            voices: vec![],
            ram: HashMap::new(),
            old: vec![],
            heard: Layout::default(),
            cue: false,
            ask: None,
            can_rec: false,
            wider: (false, false),
            more: None,
            sheets: vec![],
            refrains: vec![],
            to_sheet: None,
            sheet_keys: vec![],
            note: None,
            past: vec![],
            asking: false,
            last: None,
            curve: st.fade_curve,
            default_fade: st.default_fade.max(0.05),
            beds: vec![],
            bed_voices: vec![],
            presets: Default::default(),
            removed: vec![],
            absorbed: vec![],
            at: 0,
            to_editor: false,
            keep_all: false,
            solo: false,
            bg: st.bg_volume as f64 / 100.0,
            bg_fade: st.bg_fade.max(0.05),
            duck_curve: st.duck_curve,
            lufs: st.normalize_enabled.then_some(st.normalize_lufs),
        }
    }

    /// Retient le contenu d'avant un changement, une fois la souris relâchée.
    pub(crate) fn remember(&mut self) {
        if self.drag.is_some() || self.last.as_ref().is_some_and(|l| l.same(self)) {
            return;
        }
        let now = Step { rows: self.rows.clone(), beds: self.beds.clone(), removed: self.removed.clone(), absorbed: self.absorbed.clone() };
        if let Some(before) = self.last.replace(now) {
            self.past.push(before);
            if self.past.len() > 100 {
                self.past.remove(0);
            }
        }
    }

    /// Revient au contenu d'avant le dernier changement.
    fn undo(&mut self, audio: &Audio) {
        let Some(s) = self.past.pop().filter(|_| self.drag.is_none()) else { return };
        let (playing, ph) = (self.playing, self.playhead);
        self.stop_preview();
        (self.rows, self.beds, self.removed, self.absorbed) = (s.rows.clone(), s.beds.clone(), s.removed.clone(), s.absorbed.clone());
        self.last = Some(s);
        self.focus = self.focus.min(self.rows.len() - 1);
        self.note = None;
        if playing {
            self.play(audio, ph);
        }
    }

    /// Premier rang modifiable : rien ne passe avant ce qui est à l'antenne.
    fn first(&self) -> usize {
        self.rows[0].on_air as usize
    }

    fn can_remove(&self, k: usize) -> bool {
        self.rows.get(k).is_some_and(|r| !r.on_air && r.uid != VOICE_UID && (r.fresh || !self.keep_all)) && self.rows.len() > 1
    }

    pub(crate) fn can_replace(&self) -> bool {
        self.can_remove(self.focus) || (self.rows.len() == 1 && !self.rows[0].on_air && self.rows[0].uid != VOICE_UID && !self.keep_all)
    }

    /// Pose un fichier dans le mix.
    pub(crate) fn put(&mut self, audio: &Audio, item: PlaylistItem, to: Drop) {
        match to {
            Drop::Bed(k) => self.put_bed(item, k),
            Drop::Insert(k) => self.insert(item, k),
            Drop::Replace(k) => {
                let old = &self.rows[k];
                if !old.fresh {
                    self.removed.push(old.uid);
                }
                let stop = old.item.stop_bed;
                let mut r = MixRow::new(item, 0, false);
                r.fresh = true;
                r.item.stop_bed = stop;
                r.item.keep_over(&old.item);
                self.rows[k] = r;
                if let Some(v) = self.voices.get_mut(k) {
                    v.retire(&mut self.old);
                }
                self.focus = k;
            }
        }
        self.reveal();
        self.replay(audio);
    }

    pub(crate) fn insert(&mut self, item: PlaylistItem, k: usize) {
        self.insert_at(item, k, true);
    }

    /// `join` : une voix posée au bord d'un fond sonore passe dessus.
    pub(crate) fn insert_at(&mut self, mut item: PlaylistItem, k: usize, join: bool) {
        let k = k.max(self.first()).min(self.rows.len());
        // Un fichier posé au milieu d'un fond sonore est une virgule : il ne le coupe pas.
        if item.kind == ItemKind::File && self.beds.iter().any(|b| b.from < k && k < b.to) {
            item.kind = ItemKind::Overlay;
        }
        let over = join && over_bed(&item);
        let at_end = over && k > 0 && over_bed(&self.rows[k - 1].item);
        let voice = join && item.kind.is_voice();
        let mut r = MixRow::new(item, 0, false);
        r.fresh = true;
        self.rows.insert(k, r);
        if self.playing {
            // Les autres pistes continuent.
            self.voices.insert(k, Voice::default());
            self.heard.tracks.insert(k, Spot::default());
        }
        for b in &mut self.beds {
            let first = b.from == k && voice && (b.lead() > 0.0 || b.to > b.from);
            if b.from >= k && !first {
                b.from += 1;
                b.to += 1;
            } else if b.to > k || b.endless || first || (b.to == k && at_end) {
                b.to += 1;
            }
        }
        self.fit_beds();
        self.focus = k;
    }

    /// Réduit le clip `k` à son refrain.
    fn cut_refrain(&mut self, k: usize, at: (f64, f64)) {
        let old = &self.rows[k];
        let mut item = old.item.clone();
        item.to_refrain(at);
        let mut r = MixRow::new(item, old.idx, false);
        // Le reste du fichier est toujours là : ses bords se tirent.
        (r.fresh, r.file) = (old.fresh, r.file.max(old.file * old.speed));
        self.rows[k] = r;
        if let Some(v) = self.voices.get_mut(k) {
            v.retire(&mut self.old);
        }
        self.fit_beds();
        self.focus = k;
        self.reveal();
    }

    /// Ajoute, juste avant le clip `k`, le refrain de sa chanson.
    fn add_refrain(&mut self, k: usize, at: (f64, f64)) {
        let len = self.rows[k].file * self.rows[k].speed;
        self.insert(crate::refrain::before(&self.rows[k].item, at), k);
        let r = &mut self.rows[k];
        r.file = r.file.max(len);
        self.reveal();
    }

    fn remove(&mut self, k: usize) {
        if !self.can_remove(k) {
            return;
        }
        let r = self.rows.remove(k);
        if self.playing {
            self.voices.remove(k).retire(&mut self.old);
            self.heard.tracks.remove(k);
        }
        if !r.fresh {
            self.removed.push(r.uid);
        }
        if let Some(n) = self.rows.get_mut(k).filter(|_| r.item.stop_bed) {
            n.item.stop_bed = true;
        }
        for b in &mut self.beds {
            if b.from > k {
                b.from -= 1;
            }
            if b.to > k {
                b.to -= 1;
            }
        }
        for i in (0..self.beds.len()).rev() {
            if self.beds[i].from >= self.rows.len() {
                self.remove_bed(i);
            }
        }
        self.fit_beds();
        self.focus = self.focus.min(self.rows.len() - 1);
    }

    fn put_bed(&mut self, mut item: PlaylistItem, k: usize) {
        // Il tourne sous une voix ou une superposition : une chanson l'arrêterait aussitôt.
        let Some(k) = (k.max(self.first())..self.rows.len()).find(|k| over_bed(&self.rows[*k].item)) else {
            self.note = Some(t!("Un fond sonore se pose sous une voix : ajoutez d'abord la voix.").into());
            return;
        };
        if self.beds.iter().any(|b| b.live && b.from == k) {
            return;
        }
        // Un seul fond sonore à la fois : celui qui était là s'arrête, ou laisse sa place.
        while let Some(i) = self.beds.iter().position(|b| b.from == k) {
            self.remove_bed(i);
        }
        item.kind = ItemKind::Bed;
        item.song_id = None;
        item.marks = crate::model::Marks { end: item.marks.end, ..Default::default() };
        item.fade_out = 0.0;
        item.stop_bed = false;
        if let Some(p) = crate::model::find_preset(&self.presets, &item.path, item.marks.end) {
            (item.marks, item.fade_out, item.volume) = (p.marks.clone(), p.fade_out, p.volume);
        }
        self.beds.push(BedClip { fresh: true, ..BedClip::new(item, k) });
        self.fit_beds();
        if self.playing {
            self.bed_voices.push(Voice::default());
        }
    }

    fn remove_bed(&mut self, i: usize) {
        if i < self.beds.len() {
            let b = self.beds.remove(i);
            if self.playing {
                self.bed_voices.remove(i).retire(&mut self.old);
            }
            if !b.fresh {
                self.removed.push(b.item.uid);
            }
        }
    }

    /// Relève les fonds sonores déjà présents entre les clips affichés.
    /// `live` : celui qui passe déjà à l'antenne.
    pub(crate) fn adopt_beds(&mut self, items: &[PlaylistItem], live: Option<&PlaylistItem>) {
        let first = &self.rows[0];
        let lo = if first.on_air || first.uid == VOICE_UID {
            0
        } else {
            // Un fond sonore placé juste avant le premier clip part avec lui.
            items.iter().take(first.idx).rposition(timed).map_or(0, |i| i + 1)
        };
        if let Some(it) = live.filter(|_| lo == 0) {
            let mut b = BedClip { live: true, ..BedClip::new(it.clone(), 0) };
            if first.on_air {
                b.item.marks.intro = 0.0;
            }
            self.beds.push(b);
        }
        let hi = self.rows.iter().filter(|r| !r.on_air).map(|r| if r.uid == VOICE_UID { r.idx } else { r.idx + 1 }).max().unwrap_or(0);
        self.each_step(false, |s| s.adopt(items, lo..hi, 0));
    }

    fn fit_beds(&mut self) {
        fit(&self.rows, &mut self.beds);
    }

    /// Applique `f` au contenu du mix et, avec `past`, à ceux d'avant chaque changement.
    fn each_step(&mut self, past: bool, f: impl Fn(&mut Step)) {
        let mut now = Step { rows: std::mem::take(&mut self.rows), beds: std::mem::take(&mut self.beds), removed: std::mem::take(&mut self.removed), absorbed: std::mem::take(&mut self.absorbed) };
        f(&mut now);
        (self.rows, self.beds, self.removed, self.absorbed) = (now.rows, now.beds, now.removed, now.absorbed);
        if past {
            self.past.iter_mut().chain(&mut self.last).for_each(f);
        }
    }

    /// Ce qui se trouve dans la playlist juste avant le premier clip (`front`) ou juste après le dernier.
    /// `air` : l'objet à l'antenne, si on travaille sur sa playlist.
    fn beyond(&self, items: &[PlaylistItem], air: Option<&PlaylistItem>, front: bool) -> Option<Beyond> {
        let mut known = self.rows.iter().filter(|r| !r.fresh);
        let end = if front { known.next() } else { known.next_back() }?;
        let here = if end.on_air { None } else { locate(items, end) };
        let free = |i: &usize| timed(&items[*i]) && !self.removed.contains(&items[*i].uid) && !self.rows.iter().any(|r| !r.fresh && r.uid == items[*i].uid);
        if front {
            let here = here?;
            let Some(prev) = (0..here).rev().find(free) else {
                // En tête de playlist : ce qui passe à l'antenne.
                let air = air.filter(|a| !matches!(a.kind, ItemKind::Stream | ItemKind::Bed) && !self.rows.iter().any(|r| r.uid == a.uid))?;
                return Some(Beyond { span: 0..here, rows: vec![], air: Some(air.uid) });
            };
            let from = whole_bed(items, prev, 1).0;
            let lo = items[..from].iter().rposition(timed).map_or(0, |i| i + 1);
            return Some(Beyond { span: lo..here, rows: (from..here).filter(free).collect(), air: None });
        }
        // Le dernier clip passe à l'antenne : la suite est en tête de playlist.
        let from = here.map(|i| i + 1).or(air.filter(|a| a.uid == end.uid).map(|_| 0))?;
        let next = (from..items.len()).find(free)?;
        let (a, n) = whole_bed(items, next, 1);
        let last = (a..items.len()).filter(|i| timed(&items[*i])).nth(n.max(1) - 1).unwrap_or(next).max(next);
        Some(Beyond { span: from..last + 1, rows: (next..=last).filter(free).collect(), air: None })
    }

    /// Ajoute aux pistes la suite, ou ce qui précède. Ce n'est pas un changement du mix : « Défaire » ne la retire pas.
    fn extend(&mut self, items: &[PlaylistItem], air: Option<&PlaylistItem>, live: Option<&PlaylistItem>, front: bool) -> usize {
        let Some(more) = self.beyond(items, air, front) else { return 0 };
        let mut rows: Vec<MixRow> = more.rows.iter().map(|i| MixRow::new(crate::voice_track::resolved(&items[*i], &items[*i + 1..]), *i, false)).collect();
        if let Some(a) = air.filter(|a| more.air == Some(a.uid)) {
            rows.push(MixRow::new(a.clone(), 0, true));
        }
        let n = rows.len();
        self.stop_preview();
        self.each_step(true, |s| s.join(&rows, items, more.span.clone(), live, front));
        if front {
            // Le temps se compte depuis le premier clip.
            let d = self.origins()[n];
            self.playhead += d;
            self.view = (self.view.0 + d, self.view.1 + d);
            self.focus += n;
        }
        n
    }

    /// Début de fond sonore, joué seul, qui retarde la piste `k` : le rang du fond, et cette durée.
    fn bed_before(&self, k: usize) -> Option<(usize, f64)> {
        self.beds.iter().enumerate().find(|(_, b)| b.from == k && b.lead() > 0.0).map(|(i, b)| (i, b.lead()))
    }

    fn lead(&self, k: usize) -> f64 {
        self.bed_before(k).map_or(0.0, |b| b.1)
    }

    /// Début et fin d'un fond sonore sur la timeline.
    fn bed_span(&self, b: &BedClip, o: &[f64]) -> (f64, f64) {
        let last = self.rows.len() - 1;
        // Remplacé par un autre, il s'arrête quand celui-ci commence.
        let to = if b.to <= last { o[b.to] + self.rows[b.to].start - if b.to > b.from { self.lead(b.to) } else { 0.0 } } else { o[last] + self.rows[last].next() };
        let from = o[b.from] + self.rows[b.from].start - b.lead();
        (from, to.max(from + 0.1))
    }

    /// Choisit le moment où démarre un fond sonore, compté dans le fichier de la piste d'avant.
    fn set_bed_join(&mut self, i: usize, v: f64) {
        let k = self.beds[i].from;
        if k == 0 || self.beds[i].live {
            return;
        }
        if self.beds[i].lead() <= 0.0 {
            return self.set_join(k, v);
        }
        let p = &self.rows[k - 1];
        let part = if p.item.kind.is_voice() && p.has_outro() { Part::Outro } else { Part::End };
        self.set_point(k - 1, part, v);
    }

    /// Place le point Intro d'un fond sonore à l'instant `t` de la timeline ; son début ne bouge pas.
    fn set_bed_intro(&mut self, i: usize, t: f64) {
        let from = self.bed_span(&self.beds[i], &self.origins()).0;
        let b = &mut self.beds[i];
        b.set_intro(b.item.marks.start + t - from);
    }

    /// Cale un bord de fond sonore sur le début de clip le plus proche de `t`.
    fn move_bed(&mut self, i: usize, part: Part, t: f64) {
        let o = self.origins();
        let n = self.rows.len();
        let at = |k: usize| if k < n { o[k] + self.rows[k].start } else { o[n - 1] + self.rows[n - 1].next() };
        let (from, to) = (self.beds[i].from, self.beds[i].to);
        if self.beds[i].live && part == Part::BedFrom {
            return;
        }
        let others = || self.beds.iter().enumerate().filter(move |(j, _)| *j != i).map(|(_, b)| b);
        let near = |lo: usize, hi: usize| (lo..=hi).min_by(|a, b| (at(*a) - t).abs().total_cmp(&(at(*b) - t).abs()));
        if part == Part::BedFrom {
            let lo = others().filter(|b| b.from < from).map(|b| b.to).max().unwrap_or(0).max(self.first());
            // Jamais sous la chanson d'avant : elle l'arrêterait.
            let lo = (lo..from).rev().find(|k| !over_bed(&self.rows[*k].item)).map_or(lo, |k| k + 1);
            if let Some(k) = near(lo, to.max(from + 1) - 1) {
                self.beds[i].from = k;
            }
        } else {
            let hi = others().filter(|b| b.from > from).map(|b| b.from).min().unwrap_or(n);
            if let Some(k) = near(from + 1, hi.max(from + 1).min(n)) {
                self.beds[i].to = k;
                self.beds[i].cut = true;
            }
        }
        self.fit_beds();
        let (from, to) = (self.beds[i].from, self.beds[i].to);
        for r in self.rows.iter_mut().take(to).skip(from + 1) {
            r.item.stop_bed = false;
        }
    }

    /// Amène le clip choisi dans la vue.
    fn reveal(&mut self) {
        self.to_focus = true;
        let (o, r) = (self.origins()[self.focus], &self.rows[self.focus]);
        let (from, to) = (o + r.start, o + r.end);
        let (a, b) = self.view;
        if from < a || from > b - (b - a) * 0.1 {
            let mid = (from + to.min(from + (b - a) * 0.5)) / 2.0;
            self.show_range(mid - (b - a) / 2.0, mid + (b - a) / 2.0);
        }
    }

    /// Position, dans la piste `k`, où démarre la suivante : c'est là que son fondu commence. Celui
    /// d'une voix attend son Next, même si l'intro suivante est déjà partie dessous.
    fn fade_from(&self, k: usize) -> f64 {
        if self.rows[k].item.kind.is_voice() {
            self.rows[k].end
        } else if self.lead(k + 1) > 0.0 {
            self.rows[k].next()
        } else if self.rows.get(k + 1).is_some_and(|v| (v.item.fit || self.rows[k].item.refrain) && matches!(v.item.kind, ItemKind::VoiceTrack | ItemKind::VoiceOutro)) {
            // Sous une voix calée, et toujours pour un refrain, la musique va jusqu'à son Next, ou jusqu'au départ de la suivante.
            if self.late(k + 1) > 0.0 {
                return self.join_at(k + 1) - self.late(k + 1);
            }
            let mut v = k + 1;
            let mut at = self.join_at(v);
            // Une autre voix à la suite n'éteint pas un refrain.
            while self.rows[k].item.refrain && v + 1 < self.rows.len() && self.on_outro(v + 1) {
                at += self.join_at(v + 1) - self.rows[v].start;
                v += 1;
            }
            // Un autre fond sonore peut commencer avant la piste suivante.
            let next = if v + 1 < self.rows.len() { at + self.rows[v].next() - self.rows[v].start } else { f64::INFINITY };
            self.rows[k].end.min(next)
        } else if k + 1 < self.rows.len() {
            self.join_at(k + 1) - self.late(k + 1)
        } else {
            self.rows[k].next()
        }
    }

    /// Fondu de sortie d'une piste et moment où elle se tait, comme à l'antenne : le fondu part au
    /// départ de la piste suivante ; sans fondu, la piste va au bout de son fichier, même sous une voix.
    fn tail(&self, k: usize) -> (f64, f64) {
        let r = &self.rows[k];
        if !r.overlaps() {
            return (0.0, r.end);
        }
        let from = self.fade_from(k);
        if r.fade <= 0.05 {
            return (0.0, r.file.max(r.end));
        }
        (r.fade, (from + r.fade).min(r.file.max(from)))
    }

    /// Volume d'une piste à la position `pos` de son fichier, fondu compris.
    fn gain_at(&self, k: usize, pos: f64) -> f64 {
        let (fade, silent) = self.tail(k);
        let r = &self.rows[k];
        if pos < r.start || pos >= silent {
            return 0.0;
        }
        let out = if fade > 0.0 { self.curve.gain((pos - self.fade_from(k)) / fade) } else { 1.0 };
        out * fade_in_gain(pos - r.start, r.rise_len())
    }

    /// Déplace un point. Ce qui est à l'antenne ne peut pas s'enchaîner dans le passé.
    fn set_point(&mut self, k: usize, part: Part, v: f64) {
        if part == Part::Fade {
            // Même pas et même maximum que dans les propriétés de la chanson.
            let room = (self.rows[k].file - self.fade_from(k)).min(15.0);
            if self.rows[k].overlaps() && room >= 0.1 {
                self.rows[k].fade = ((v * 10.0).round() / 10.0).max(0.1).min(room);
            }
            return;
        }
        if part == Part::FadeIn {
            // Déjà partie : son entrée est passée.
            let r = &mut self.rows[k];
            let room = (r.end - r.start).min(15.0);
            if !r.on_air && room >= 0.1 {
                r.rise = ((v * 10.0).round() / 10.0).max(0.1).min(room);
            }
            return;
        }
        if part == Part::Outro && self.late(k) > 0.0 && k + 1 < self.rows.len() && self.lead(k + 1) <= 0.0 {
            return self.set_join(k + 1, v);
        }
        let air = self.air.filter(|a| a.0 == k && matches!(part, Part::Outro | Part::End));
        self.rows[k].set(part, air.map_or(v, |a| v.max(a.1 + 1.0)));
    }

    /// Choisit le moment où démarre la piste `k`, compté dans le fichier de la précédente.
    fn set_join(&mut self, k: usize, v: f64) {
        let voice = self.rows[k].item.kind.is_voice();
        // Entre une voix et la chanson suivante, l'une ou l'autre peut partir la première.
        let i = if voice { k } else { k - 1 };
        let loose = self.late(i) > 0.0 || self.drag.is_some_and(|d| d.loose);
        if self.can_wait(i) {
            let (now, start) = (if i > 0 { self.join_at(i) } else { 0.0 }, self.rows[i].start);
            if !voice && (loose || v < start) {
                return self.place(i, now, now + v - start);
            }
            if voice && loose {
                let song = if k + 1 < self.rows.len() { now + self.join_at(k + 1) - start } else { now - self.late(k) };
                return self.place(i, v, song);
            }
        }
        // Après le début d'un fond sonore joué seul, c'est son point Intro qui fait partir la piste.
        if self.lead(k) > 0.0 {
            return self.set_base(k, v);
        }
        self.set_point(k - 1, self.join_part(k), v);
    }

    /// La piste `k` part-elle à l'Outro de celle d'avant, ou à son Next ?
    fn on_outro(&self, k: usize) -> bool {
        matches!(self.rows[k].item.kind, ItemKind::VoiceTrack | ItemKind::VoiceOutro)
    }

    /// Point de la piste d'avant qui fait partir la piste `k`.
    fn join_part(&self, k: usize) -> Part {
        // Une voix qui en suit une autre part aussi à son Outro.
        let after_voice = self.rows[k - 1].get(Part::Outro) > 0.0 && self.rows[k - 1].item.kind.is_voice();
        if self.on_outro(k) || after_voice { Part::Outro } else { Part::End }
    }

    /// Point de la piste d'avant, ou fin de l'intro du fond sonore, où part la piste `k` sans compter son retard.
    fn base(&self, k: usize) -> f64 {
        let prev = &self.rows[k - 1];
        match self.lead(k) {
            l if l > 0.0 => prev.next() + l,
            _ if self.on_outro(k) => prev.voice_point(),
            _ => prev.next(),
        }
    }

    fn set_base(&mut self, k: usize, v: f64) {
        match self.bed_before(k) {
            Some((i, _)) => {
                let v = v - self.rows[k - 1].next();
                let b = &mut self.beds[i];
                b.set_intro(b.item.marks.start + v);
            }
            None => self.set_point(k - 1, self.join_part(k), v),
        }
    }

    /// La voix `i` peut-elle partir après la chanson qui la suit ?
    fn can_wait(&self, i: usize) -> bool {
        if self.lead(i + 1) > 0.0 {
            return false;
        }
        let (r, next) = (&self.rows[i], self.rows.get(i + 1));
        // Dernière du mix, elle garde son retard sur une suite qu'on ne voit pas.
        let next = next.map(|n| n.item.kind).or((r.late > 0.0).then_some(ItemKind::Song));
        !r.on_air && r.slot == Slot::Ready && crate::voice_track::can_wait(&r.item, next)
    }

    /// Retard de la piste `i`, si c'est une voix, sur la chanson suivante.
    fn late(&self, i: usize) -> f64 {
        if self.rows[i].late > 0.0 && self.can_wait(i) { self.rows[i].late } else { 0.0 }
    }

    /// Place la voix `i` et la chanson suivante, comptées dans le fichier de la piste d'avant, qui
    /// s'enchaîne avec la première des deux.
    fn place(&mut self, i: usize, voice: f64, song: f64) {
        let mut first = voice.min(song);
        if i > 0 {
            if (first - self.base(i)).abs() > 0.0005 {
                self.set_base(i, first);
            }
            // Le point a pu être retenu par le début de la piste ou par l'antenne.
            first = self.base(i);
        }
        let r = &mut self.rows[i];
        r.late = if song < voice && voice - first > 0.005 { voice - first } else { 0.0 };
        let lead = (song - voice).max(0.01);
        r.outro = if r.late > 0.0 || r.start + lead >= r.end { 0.0 } else { r.start + lead };
    }

    /// Fin d'un déplacement. Après une voix, la chanson dont on a tiré le Début reste où on la voit :
    /// ce qu'on fait réapparaître la fait partir plus tôt.
    fn drop_drag(&mut self) -> bool {
        let Some(d) = self.drag else { return false };
        if d.part == Part::Start && d.k > 0 && self.can_wait(d.k - 1) {
            let at = d.origin + self.rows[d.k].start - self.origins()[d.k - 1];
            if (at - self.join_at(d.k)).abs() > 0.005 {
                self.set_join(d.k, at);
            }
        }
        self.drag = None;
        true
    }

    /// Clip d'arrivée de l'enchaînement choisi, s'il y en a un.
    fn joint(&self) -> Option<usize> {
        (self.rows.len() > 1).then(|| self.focus.max(1).min(self.rows.len() - 1))
    }

    /// Départ de l'enchaînement choisi, et fin de son écoute : la piste sortante s'est tue.
    fn joint_span(&self) -> Option<(f64, f64)> {
        let k = self.joint()?;
        let o = self.origins();
        let t = o[k] + self.rows[k].start;
        // Une piste sans fondu peut durer : on n'attend pas toujours sa fin.
        let quiet = (o[k - 1] + self.tail(k - 1).1).min(t + 20.0);
        Some((t, quiet.max(t + 3.0) + 2.0))
    }

    /// Écoute l'enchaînement choisi, depuis un peu avant.
    fn play_joint(&mut self, audio: &Audio) {
        let Some((t, end)) = self.joint_span() else { return };
        self.play(audio, t - 5.0);
        self.stop_at = Some(end);
    }

    /// Passe à l'arrivée du clip `k` ; `listen` : l'écouter tout de suite.
    fn go_to(&mut self, k: usize, listen: bool, audio: &Audio) {
        self.focus = k;
        self.to_focus = true;
        self.show_transition();
        self.playhead = self.origins()[k] + self.rows[k].start - 5.0;
        if listen {
            self.play_joint(audio);
        } else if self.playing {
            self.stop_preview();
        }
    }

    /// Remet les points de l'enchaînement choisi comme à l'ouverture.
    fn restore_joint(&mut self) {
        let Some(k) = self.joint() else { return };
        let a = &mut self.rows[k - 1];
        [a.outro, a.end, a.fade] = [a.orig[2], a.orig[3], a.orig[4]];
        if let Some((i, _)) = self.bed_before(k) {
            self.beds[i].item.marks.intro = self.beds[i].intro0;
        }
        let b = &mut self.rows[k];
        [b.start, b.intro, b.rise] = [b.orig[0], b.orig[1], b.orig[5]];
        // Une voix passée derrière la chanson tient aussi à la piste d'avant.
        for v in [k - 1, k] {
            if (self.rows[v].late - self.rows[v].orig[6]).abs() > 0.0005 {
                (self.rows[v].late, self.rows[v].outro) = (self.rows[v].orig[6], self.rows[v].orig[2]);
                if v > 0 {
                    self.rows[v - 1].outro = self.rows[v - 1].orig[2];
                }
            }
        }
    }

    /// Point (relatif au début du fichier `k - 1`) où démarre la piste `k`.
    /// Un Voice Track / Voice Outro peut démarrer à l'Outro ; tout autre élément démarre au point Next.
    fn join_at(&self, k: usize) -> f64 {
        let prev = &self.rows[k - 1];
        if self.lead(k) > 0.0 || self.on_outro(k) {
            self.base(k) + self.late(k)
        } else if self.late(k - 1) > 0.0 {
            prev.start - self.late(k - 1)
        } else {
            prev.next() + self.late(k)
        }
    }

    /// Place du début de chaque fichier sur la timeline ; le premier est à zéro.
    pub(crate) fn origins(&self) -> Vec<f64> {
        let mut o = vec![0.0; self.rows.len()];
        for k in 1..self.rows.len() {
            o[k] = match self.drag {
                // Pendant qu'on tire le Début, la forme d'onde ne bouge pas : la piste se recale
                // sur la précédente au relâchement.
                Some(d) if d.part == Part::Start && d.k == k => d.origin,
                _ => o[k - 1] + self.join_at(k) - self.rows[k].start,
            };
        }
        o
    }

    fn extent(&self) -> (f64, f64) {
        let o = self.origins();
        let beds = self.beds.iter().map(|b| self.bed_span(b, &o).0);
        let lo = o.iter().zip(&self.rows).map(|(o, r)| o + r.start).chain(beds).fold(f64::INFINITY, f64::min);
        let hi = (0..self.rows.len()).map(|k| o[k] + self.rows[k].end.max(self.tail(k).1)).fold(lo + 10.0, f64::max);
        // Un peu de place après le dernier clip, pour y déposer un fichier.
        (lo, hi + (hi - lo) * 0.04)
    }

    pub(crate) fn show_range(&mut self, a: f64, b: f64) {
        let (lo, hi) = self.extent();
        let span = (b - a).max(2.0).min(hi - lo);
        let a = a.min(hi - span).max(lo);
        self.view = (a, a + span);
    }

    fn zoom(&mut self, at: f64, factor: f64) {
        let (a, b) = self.view;
        let f = (at - a) / (b - a).max(0.01);
        let span = ((b - a) * factor).max(2.0);
        self.show_range(at - f * span, at - f * span + span);
    }

    /// Toute la piste choisie.
    fn show_track(&mut self) {
        let (o, r) = (self.origins()[self.focus], &self.rows[self.focus]);
        let pad = ((r.end - r.start) * 0.1).clamp(3.0, 8.0);
        let (a, b) = (o + r.start - pad, o + r.end + pad);
        self.show_range(a, b);
    }

    /// Passage de la piste précédente à la piste choisie (ou à la suivante pour la première).
    fn show_transition(&mut self) {
        let k = self.focus.max(1).min(self.rows.len() - 1);
        let t = self.origins()[k] + self.rows[k].start;
        self.show_range(t - 20.0, t + 25.0);
    }

    pub fn stop_preview(&mut self) {
        self.playing = false;
        self.cue = false;
        self.stop_at = None;
        self.since = None;
        self.voices.clear();
        self.bed_voices.clear();
        self.old.clear();
    }

    /// Lance l'écoute. Ce qui jouait continue jusqu'à ce que les nouvelles pistes soient prêtes.
    pub(crate) fn play(&mut self, audio: &Audio, from: f64) {
        let mut old = std::mem::take(&mut self.old);
        for v in self.voices.iter_mut().chain(&mut self.bed_voices) {
            v.retire(&mut old);
        }
        self.stop_preview();
        self.old = old;
        let (lo, hi) = self.extent();
        self.playhead = from.max(lo).min(hi);
        self.play_from = self.playhead;
        self.voices = self.rows.iter().map(|_| Voice::default()).collect();
        self.bed_voices = self.beds.iter().map(|_| Voice::default()).collect();
        self.playing = true;
        self.cue = true;
        self.tick(audio);
    }

    /// Fait entendre une modification sans interrompre l'écoute : `tick` ne remplace que les pistes
    /// dont le son change.
    fn replay(&mut self, audio: &Audio) {
        if !self.playing {
            return;
        }
        let now = self.layout();
        if !self.cue && now.tracks.len() == self.heard.tracks.len() {
            // Tout ce qu'on entend a bougé d'un bloc : la tête de lecture suit, le son continue.
            let ph = self.playhead;
            let moved: Vec<f64> = (0..now.tracks.len())
                .filter(|k| self.voices[*k].sounding())
                .filter(|k| (self.heard.tracks[*k].start..self.heard.tracks[*k].silent).contains(&(ph - self.heard.tracks[*k].origin)))
                .map(|k| now.tracks[k].origin - self.heard.tracks[k].origin)
                .collect();
            if let Some(d) = moved.first().copied().filter(|d| d.abs() > 0.001 && moved.iter().all(|m| (m - d).abs() < 0.001)) {
                self.play_from += d;
                self.playhead += d;
                for v in &mut self.voices {
                    if v.sounding() {
                        v.clip.as_mut().unwrap().origin += d;
                    }
                }
            }
        }
        self.heard = now;
        if self.stop_at.is_some() {
            match self.joint_span() {
                // Le passage n'est pas encore arrivé : on va l'entendre tel qu'il est maintenant.
                Some((t, end)) if self.playhead < t - 0.2 => self.stop_at = Some(end),
                _ => self.play_joint(audio),
            }
        }
    }

    fn layout(&self) -> Layout {
        let o = self.origins();
        let live = self.rows.iter().position(|r| r.slot == Slot::Live);
        let tracks = (0..self.rows.len())
            .map(|k| {
                let (r, (fade, silent)) = (&self.rows[k], self.tail(k));
                Spot { origin: o[k], start: r.start, talk: r.end.max(r.item.speech_end / r.speed), fade_from: self.fade_from(k), fade, silent, rise: r.rise_len() }
            })
            .collect();
        let beds = self
            .beds
            .iter()
            .map(|b| {
                let (t0, t1) = self.bed_span(b, &o);
                // Sous une voix en cours, la fin n'est pas encore connue.
                BedSpot { from: t0, to: if live.is_some_and(|v| b.to > v) { f64::INFINITY } else { t1 }, intro: b.lead() }
            })
            .collect();
        Layout { tracks, beds }
    }

    /// Volume d'un objet, avec la normalisation de l'antenne.
    fn volume(&self, it: &PlaylistItem) -> f64 {
        it.volume as f64 / 100.0 * self.lufs.map_or(1.0, |t| crate::loudness::compute_gain(t, it.lufs, it.peak) as f64)
    }

    /// Position dans un fond sonore, qui tourne en boucle.
    fn bed_pos(&self, i: usize, t: f64) -> f64 {
        let b = &self.beds[i];
        let len = if b.peaks.is_empty() { b.item.marks.end } else { b.peaks.len() as f64 / crate::audio::PEAKS_PER_SEC };
        crate::model::loop_pos(b.item.marks.start + t.max(0.0), len.max(1.0), b.item.loop_back())
    }

    /// Prépare ce qui doit jouer dès le départ de l'écoute. Vrai quand tout est prêt.
    fn cued(&mut self, audio: &Audio, bed_fade: f64) -> bool {
        let ph = self.play_from;
        let mut asked = false;
        for k in 0..self.rows.len().min(self.audible) {
            let (t, v) = (self.heard.tracks[k], &mut self.voices[k]);
            let pos = ph - t.origin;
            if v.clip.is_none() && v.load.is_none() && (t.start..t.silent).contains(&pos) {
                v.load = Some((audio.load(&self.rows[k].item.path, pos, self.rows[k].speed, None, None, self.ram.get(&self.rows[k].item.path).cloned()), t.origin, Some(pos)));
                asked = true;
            }
        }
        for i in 0..self.beds.len() {
            let BedSpot { from: t0, to: t1, .. } = self.heard.beds[i];
            let bed_fade = self.beds[i].fade(bed_fade);
            let pos = self.bed_pos(i, ph - t0);
            let v = &mut self.bed_voices[i];
            if v.clip.is_none() && v.load.is_none() && self.beds[i].from <= self.audible && (t0..t1 + bed_fade).contains(&ph) {
                v.load = Some((audio.load(&self.beds[i].item.path, pos, 1.0, Some(self.beds[i].item.loop_back()), None, self.ram.get(&self.beds[i].item.path).cloned()), t0, Some(pos)));
                asked = true;
            }
        }
        // Presque toujours prêt en quelques millisecondes : autant partir dès cette image.
        let until = Instant::now() + std::time::Duration::from_millis(if asked { 25 } else { 0 });
        loop {
            let mut ready = true;
            for v in self.voices.iter_mut().chain(&mut self.bed_voices) {
                v.swap(&mut self.old);
                ready &= v.load.is_none();
            }
            if ready || Instant::now() >= until {
                return ready;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    pub(crate) fn tick(&mut self, audio: &Audio) {
        if !self.playing {
            return;
        }
        // Pendant qu'on tire, on continue d'entendre le mix d'avant ; il change au relâchement.
        if self.drag.is_none() || self.heard.tracks.len() != self.rows.len() || self.heard.beds.len() != self.beds.len() {
            self.heard = self.layout();
        }
        let bed_fade = self.bg_fade.max(0.3);
        let launch = self.cue;
        if self.cue {
            if !self.cued(audio, bed_fade) {
                return;
            }
            // Toutes les pistes partent ensemble, et l'ancien son s'éteint.
            self.cue = false;
            let now = Instant::now();
            self.since = Some(now);
            for c in self.voices.iter_mut().chain(&mut self.bed_voices).filter_map(|v| v.clip.as_mut()) {
                c.held = None;
                if let Some(s) = &c.sink {
                    s.play();
                }
            }
            for f in &mut self.old {
                f.since = now;
            }
        }
        let Some(since) = self.since else { return };
        let ph = self.play_from + since.elapsed().as_secs_f64();
        let dt = (ph - self.playhead).max(0.0);
        self.playhead = ph;
        if self.stop_at.is_some_and(|t| ph >= t) {
            self.stop_preview();
            self.playhead = self.play_from;
            return;
        }
        self.old.retain(|f| {
            let g = 1.0 - f.since.elapsed().as_secs_f32() / SWAP;
            f.sink.set_volume(f.vol * g.max(0.0));
            g > 0.0
        });

        // La musique baisse pendant une voix, avec les réglages de l'antenne.
        let voice = self.rows.iter().zip(&self.heard.tracks).any(|(r, t)| {
            let on = r.slot == Slot::Live || (r.slot == Slot::Ready && ph >= t.origin + t.start && ph < t.origin + t.talk);
            r.item.kind.is_voice() && on
        });
        let target = if voice { 1.0 } else { 0.0 };
        let step = dt / self.bg_fade;

        // Début et fin de chaque voix, pour une écoute lancée après elle.
        let spoken: Vec<(f64, f64)> = self
            .rows
            .iter()
            .zip(&self.heard.tracks)
            .filter(|(r, _)| r.item.kind.is_voice() && r.slot == Slot::Ready)
            .map(|(_, t)| (t.origin + t.start, t.origin + t.talk))
            .collect();

        let mut playing = false;
        for k in 0..self.rows.len().min(self.audible) {
            let volume = self.volume(&self.rows[k].item);
            let (t, r, v) = (self.heard.tracks[k], &self.rows[k], &mut self.voices[k]);
            let pos = ph - t.origin;
            // Une chanson qui finit reste baissée après la voix : elle ne remonte pas sur la suivante.
            let ending = |at: f64| at > t.origin + t.fade_from;
            let stays = ending(ph) && if launch { spoken.iter().any(|(a, b)| *a <= ph && ending(*b)) } else { v.duck > 0.0 };
            let target = if stays { 1.0 } else { target };
            v.duck = if launch {
                target
            } else if v.duck < target {
                (v.duck + step).min(1.0)
            } else {
                (v.duck - step).max(target)
            };
            if pos >= t.silent {
                v.retire(&mut self.old);
                continue;
            }
            playing = true;
            v.swap(&mut self.old);
            let same = |origin: f64| (origin - t.origin).abs() < 0.001;
            if pos < t.start {
                // Pas encore entrée : prête en pause à son Début, pour partir à l'heure.
                if v.sounding() {
                    v.retire(&mut self.old);
                }
                let ok = |origin: f64, held: Option<f64>| same(origin) && held.is_some_and(|h| (h - t.start).abs() < 0.001);
                if pos > t.start - PRELOAD && !v.clip.as_ref().is_some_and(|c| ok(c.origin, c.held)) && !v.load.as_ref().is_some_and(|l| ok(l.1, l.2)) {
                    v.load = Some((audio.load(&r.item.path, t.start, r.speed, None, None, self.ram.get(&r.item.path).cloned()), t.origin, Some(t.start)));
                }
                continue;
            }
            let ok = |origin: f64, held: Option<f64>| same(origin) && held.is_none_or(|h| (-0.01..0.1).contains(&(pos - h)));
            if v.clip.as_ref().is_some_and(|c| ok(c.origin, c.held)) {
                v.load = None;
                let c = v.clip.as_mut().unwrap();
                if let (Some(_), Some(s)) = (c.held.take(), &c.sink) {
                    s.play();
                }
            } else if !v.load.as_ref().is_some_and(|l| ok(l.1, l.2)) {
                // En attendant, l'ancien son de la piste continue.
                v.load = Some((audio.load(&r.item.path, pos, r.speed, None, Some(Instant::now()), self.ram.get(&r.item.path).cloned()), t.origin, None));
            }
            if v.sounding() {
                let mut gain = if t.fade > 0.0 { self.curve.gain((pos - t.fade_from) / t.fade) } else { 1.0 } * fade_in_gain(pos - t.start, t.rise);
                if !r.item.kind.is_voice() {
                    gain *= self.bg + (1.0 - self.bg) * self.duck_curve.gain(v.duck);
                }
                v.set_volume(gain * volume);
            }
        }
        for i in 0..self.beds.len() {
            let BedSpot { from: t0, to: t1, intro } = self.heard.beds[i];
            let fade = self.beds[i].fade(bed_fade);
            let pos = self.bed_pos(i, ph - t0);
            let volume = self.volume(&self.beds[i].item);
            let (b, v) = (&self.beds[i], &mut self.bed_voices[i]);
            if b.from > self.audible || ph >= t1 + fade {
                v.retire(&mut self.old);
                continue;
            }
            playing = true;
            if ph < t0 {
                v.retire(&mut self.old);
                continue;
            }
            // Déjà lancé, il continue même si ses bords bougent.
            if v.clip.is_none() && v.load.is_none() {
                v.load = Some((audio.load(&b.item.path, pos, 1.0, Some(b.item.loop_back()), Some(Instant::now()), self.ram.get(&b.item.path).cloned()), t0, None));
            }
            v.swap(&mut self.old);
            // Comme à l'antenne : le fondu part au démarrage du clip qui l'arrête.
            let out = if ph > t1 { self.curve.gain(((ph - t1) / fade).min(1.0)) } else { 1.0 } * fade_in_gain(ph - t0, b.item.marks.fade_in);
            // Plein volume jusqu'à son point Intro, puis volume de fond.
            v.set_volume(out * bed_gain(ph - t0, intro, (self.bg, self.bg_fade, self.duck_curve)) * volume);
        }
        if !playing {
            self.stop_preview();
        }
    }

    /// Fait d'une voix enregistrée un clip comme les autres.
    pub(crate) fn settle(&mut self, k: usize) {
        let r = &mut self.rows[k];
        r.uid = 0;
        r.item.uid = 0;
        r.orig = [r.start, r.intro, r.outro, r.end, r.fade, r.rise, r.late];
        self.focus = k;
        self.to_focus = true;
    }

    /// Comme `settle`, pour un mix ouvert par l'enregistreur : « Défaire » saura revenir au mix sans cette voix.
    pub(crate) fn settle_first(&mut self, k: usize) {
        if self.last.is_none() && self.rows.len() > 1 {
            let (rows, beds) = (self.rows.clone(), self.beds.clone());
            self.abandon(k, None);
            self.remember();
            (self.rows, self.beds) = (rows, beds);
        }
        self.settle(k);
        self.remember();
    }

    /// Retire la voix qu'on renonce à enregistrer, et rend son Outro à la piste précédente si on ne
    /// l'a pas retouché : `outro` donne sa valeur pendant l'enregistrement, puis celle d'avant.
    pub(crate) fn abandon(&mut self, k: usize, outro: Option<(f64, f64)>) {
        self.rows[k].uid = 0;
        self.remove(k);
        if let (Some(p), Some((set, before))) = (k.checked_sub(1), outro) {
            if (self.rows[p].outro - set).abs() < 0.001 {
                self.rows[p].outro = before;
            }
        }
        self.focus = k.min(self.rows.len() - 1);
        self.to_focus = true;
    }

    /// Fait commencer la voix de rang `v` à la position `t` de la piste précédente. Rend l'Outro
    /// obtenu et celui d'avant.
    pub(crate) fn voice_from(&mut self, v: usize, t: f64) -> (f64, f64) {
        let before = self.rows[v - 1].outro;
        self.set_point(v - 1, Part::Outro, t);
        (self.rows[v - 1].outro, before)
    }

    /// Position dans son fichier de ce qui passe à l'antenne, s'il est dans le mix.
    pub(crate) fn track_air(&mut self, engine: &crate::engine::Engine) {
        self.air = engine.current().and_then(|d| {
            let k = self.rows.iter().position(|r| r.uid == d.item.uid)?;
            Some((k, d.pos() / self.rows[k].speed))
        });
    }

    /// Une voix peut-elle commencer à la position `t` de la piste `k` ?
    fn voice_here(&self, k: usize, t: f64) -> bool {
        let r = &self.rows[k];
        let from = r.start.max(r.intro).max(self.air.filter(|a| a.0 == k).map_or(0.0, |a| a.1 + 1.0));
        r.slot == Slot::Ready && !r.item.undecided() && r.item.mix != MixMode::NoMix && t > from + 0.5 && t < r.end
    }

    /// Lignes de menu pour enregistrer une voix autour de la piste `k`, ou dedans à la position `t`.
    fn rec_menu(&mut self, ui: &mut Ui, k: usize, t: Option<f64>) {
        // La voix qui reste à enregistrer n'est pas un repère : REC la remplit.
        if self.rows[k].slot != Slot::Ready {
            return small_label(ui, t!("REC : la voix commence ici"));
        }
        let mic = (widgets::glyph(Icon::Mic), REC_HOVER());
        let mut ask = None;
        if let Some(t) = t {
            if menu_row(ui, mic, t!("Enregistrer une voix ici"), self.can_rec && self.voice_here(k, t)) {
                ask = Some(RecAsk { at: k + 1, from: Some(t) });
            }
        }
        if menu_row(ui, mic, t!("Enregistrer une voix avant ce clip"), self.can_rec && k >= self.first()) {
            ask = Some(RecAsk { at: k, from: None });
        }
        if menu_row(ui, mic, t!("Enregistrer une voix après ce clip"), self.can_rec) {
            ask = Some(RecAsk { at: k + 1, from: None });
        }
        if ask.is_some() {
            self.ask = ask;
            ui.close_menu();
        }
    }

    /// Ouvre d'avance les fichiers du mix, et libère ceux qui n'y sont plus.
    fn preopen(&mut self) {
        // Un titre décodé pèse lourd : seuls ceux autour du clip choisi et de la lecture restent en mémoire.
        let o = self.origins();
        let at = (0..self.rows.len()).rev().find(|k| o[*k] + self.rows[*k].start <= self.playhead).unwrap_or(0);
        let near = |k: usize| k.abs_diff(self.focus) <= NEAR || k.abs_diff(at) <= 2;
        let rows = self.rows.iter().enumerate().filter(|(k, r)| r.slot == Slot::Ready && near(*k)).map(|(_, r)| &r.item.path);
        let beds = self.beds.iter().filter(|b| (b.from..=b.to).any(near)).map(|b| &b.item.path);
        let paths: Vec<&String> = rows.chain(beds).filter(|p| !p.is_empty()).collect();
        self.ram.retain(|p, _| paths.contains(&p));
        for p in paths {
            if !self.ram.contains_key(p) {
                self.ram.insert(p.clone(), Ram::prepare(p));
            }
        }
    }

    /// Formes d'onde des pistes ; allonge au passage les fichiers dont la vraie durée est connue.
    pub(crate) fn waves(&mut self, analyzer: &mut Analyzer) -> Vec<Vec<f32>> {
        self.preopen();
        let mut out = vec![];
        for r in &mut self.rows {
            if r.slot != Slot::Ready {
                out.push(vec![]);
                continue;
            }
            let a = analyzer.get(&item_key(&r.item), r.file);
            if let Some(a) = &a {
                r.file = r.file.max(a.duration / r.speed);
                if a.real && r.item.kind.is_voice() && r.item.speech_end <= 0.0 {
                    r.item.speech_end = crate::audio::speech_end(&a.peaks, a.duration);
                }
            }
            out.push(a.map(|a| at_speed(a.peaks, r.speed)).unwrap_or_default());
        }
        for b in self.beds.iter_mut().filter(|b| b.peaks.is_empty()) {
            if let Some(a) = analyzer.get(&item_key(&b.item), b.item.marks.end.max(1.0)) {
                b.peaks = a.peaks;
            }
        }
        out
    }
}

/// Forme d'onde d'un fichier joué plus vite ou plus lentement, au même nombre de crêtes par seconde.
fn at_speed(peaks: Vec<f32>, speed: f64) -> Vec<f32> {
    if speed == 1.0 {
        return peaks;
    }
    let at = |i: usize| ((i as f64 * speed) as usize).min(peaks.len());
    (0..(peaks.len() as f64 / speed) as usize).map(|i| peaks[at(i).min(peaks.len() - 1)..at(i + 1).max(at(i) + 1).min(peaks.len())].iter().copied().fold(0.0, f32::max)).collect()
}

/// Taille de la fenêtre à l'ouverture, et au minimum.
pub(crate) fn window_size() -> (egui::Vec2, egui::Vec2) {
    let h = CHROME_H + JOINT_H + TIMELINE_H + 32.0;
    (vec2(1392.0, h + TRACKS_H), vec2(1046.0, h + TRACKS_MIN))
}

/// Volume d'un fond sonore `t` secondes après son départ : plein pendant son intro, puis volume de fond.
fn bed_gain(t: f64, intro: f64, (bg, dur, curve): (f64, f64, FadeCurve)) -> f64 {
    let down = if intro > 0.0 { ((t - intro) / dur).clamp(0.0, 1.0) } else { 1.0 };
    bg + (1.0 - bg) * curve.gain(down)
}

/// Première place à montrer autour de `at`, et nombre de clips à partir de là, pour voir un fond sonore en
/// entier avec ses voix et ses superpositions. `after` : nombre voulu à partir de `at`.
fn whole_bed(items: &[PlaylistItem], at: usize, after: usize) -> (usize, usize) {
    /// Au-delà, les pistes seraient trop nombreuses.
    const MOST: usize = 24;
    let at = at.min(items.len());
    let start = items[..at].iter().rposition(|i| i.kind == ItemKind::Bed || (timed(i) && !over_bed(i))).filter(|i| items[*i].kind == ItemKind::Bed);
    let from = start.filter(|s| items[*s..at].iter().filter(|i| timed(i)).count() + after <= MOST).unwrap_or(at);
    let mut n = items[from..at].iter().filter(|i| timed(i)).count() + after;
    // Le dernier fond sonore montré va jusqu'au clip qui l'arrête.
    let clips: Vec<usize> = (from..items.len()).filter(|i| timed(&items[*i])).take(MOST).collect();
    if let Some(last) = clips.get(n.saturating_sub(1)) {
        if let Some(b) = items[from..*last].iter().rposition(|i| i.kind == ItemKind::Bed) {
            let stop = clips.iter().position(|i| *i > from + b && !over_bed(&items[*i])).map_or(clips.len(), |p| p + 1);
            n = n.max(stop);
        }
    }
    (from, n)
}

/// Vrai pour un objet qui occupe du temps : repères, commandes et fonds sonores n'en prennent pas.
fn timed(it: &PlaylistItem) -> bool {
    !matches!(it.kind, ItemKind::SequenceMarker | ItemKind::Command | ItemKind::Bed | ItemKind::Stream | ItemKind::Template | ItemKind::Comment) && it.mix != MixMode::Superpose
}

impl App {
    /// Clips autour de la position `at` : celui d'avant, ou celui qui est à l'antenne, puis `after`
    /// suivants. Rend aussi le nombre de clips placés avant `at`.
    pub(crate) fn mix_rows(&self, at: usize, after: usize, to_editor: bool) -> (Vec<MixRow>, usize) {
        let items = if to_editor { &self.w.ple.edit.items } else { &self.db.queue };
        let asked = at.min(items.len());
        let (at, after) = whole_bed(items, asked, after);
        let mut rows = vec![];
        if let Some(i) = (0..at).rev().find(|i| timed(&items[*i])) {
            rows.push(MixRow::new(crate::voice_track::resolved(&items[i], &items[i + 1..]), i, false));
        } else if let (false, Some(d)) = (to_editor, self.engine.current().filter(|d| !matches!(d.item.kind, ItemKind::Stream | ItemKind::Bed))) {
            rows.push(MixRow::new(d.item.clone(), 0, true));
        }
        let first = rows.len();
        rows.extend(items.iter().enumerate().skip(at).filter(|(_, it)| timed(it)).take(after).map(|(i, it)| MixRow::new(crate::voice_track::resolved(it, &items[i + 1..]), i, false)));
        let before = rows[first..].iter().position(|r| r.idx >= asked).map_or(rows.len(), |p| first + p);
        (rows, before)
    }

    pub fn open_mix_editor(&mut self, at: usize) {
        self.open_mix_editor_in(at, false);
    }

    pub fn open_mix_editor_in(&mut self, at: usize, to_editor: bool) {
        if self.w.rec_mix.as_ref().is_some_and(|m| m.nested()) {
            self.status = t!("Une voix est en cours d'enregistrement dans l'éditeur de mix").into();
            return;
        }
        let (rows, focus) = self.mix_rows(at, 3, to_editor);
        if rows.is_empty() {
            return;
        }
        let focus = focus.min(rows.len() - 1);
        let mut st = MixEditorState::new(rows, focus, &self.db.settings);
        st.at = at;
        st.to_editor = to_editor;
        st.presets = self.db.shared_points(true);
        self.w.mix_lib.points = self.db.shared_points(false);
        st.adopt_beds(if to_editor { &self.w.ple.edit.items } else { &self.db.queue }, self.engine.music_bed().filter(|_| !to_editor));
        st.show_transition();
        // L'écoute part un peu avant l'entrée du clip choisi.
        let entry = st.origins()[st.focus] + st.rows[st.focus].start;
        st.playhead = if st.focus > 0 { (entry - 10.0).max(st.rows[0].start) } else { entry };
        self.w.mix_editor = Some(st);
    }

    pub fn mix_editor_window(&mut self, ctx: &egui::Context) {
        let Some(mut st) = self.w.mix_editor.take() else { return };
        let mut open = true;
        let mut close = false;
        let mut apply = false;

        st.keep_all = !st.to_editor && self.engine.block;
        if !st.to_editor {
            st.track_air(&self.engine);
        }
        st.can_rec = self.w.rec_mix.is_none() && !self.recorder.is_recording();
        st.sheets = st.rows.iter().map(|r| sheet_differs(&self.db, r)).collect();
        st.sheet_keys = st.rows.iter().map(|r| self.sheet_key(r)).collect();
        st.refrains = st.rows.iter().map(|r| crate::refrain::of(&self.db, &r.item)).collect();
        let items: &[PlaylistItem] = if st.to_editor { &self.w.ple.edit.items } else { &self.db.queue };
        let on_air = self.engine.current().map(|d| &d.item).filter(|_| !st.to_editor);
        st.wider = (st.beyond(items, on_air, true).is_some(), st.beyond(items, on_air, false).is_some());
        let apply_key = self.target_key(st.to_editor);
        self.w.mix_lib.measure(&mut self.analyzer);
        let waves = st.waves(&mut self.analyzer);
        let audio = &self.monitor;
        st.tick(audio);
        if st.follow && st.playing {
            let (a, b) = st.view;
            if st.playhead < a || st.playhead > b {
                let from = st.playhead - (b - a) * 0.1;
                st.show_range(from, from + b - a);
            }
        }

        let (size, min) = window_size();
        let mix_title = st
            .rows
            .get(st.focus)
            .map(|r| r.item.title.trim())
            .filter(|t| !t.is_empty())
            .map(|t| tf!("RT One - Éditeur de mix : {t}"))
            .unwrap_or_else(|| t!("RT One - Éditeur de mix").to_string());
        dialog(&mix_title, size).id(egui::Id::new("mix_editor")).resizable(min).open(&mut open).show(ctx, |ui| {
            if ui.input(|i| i.key_pressed(egui::Key::Space)) && !ui.ctx().wants_keyboard_input() {
                if st.playing {
                    st.stop_preview();
                } else {
                    let ph = st.playhead;
                    st.play(audio, ph);
                }
            }
            let undo = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Z);
            if !ui.ctx().wants_keyboard_input() && !st.locked && ui.input_mut(|i| i.consume_shortcut(&undo)) {
                st.undo(audio);
            }
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            let w = ui.available_width().max(1000.0);
            let wave_h = (ui.available_height() - CHROME_H - JOINT_H - TIMELINE_H).clamp(TRACKS_MIN, TRACKS_MAX);
            header(ui, &mut st, audio, w);
            toolbar(ui, &mut st, &mut self.w.mix_lib);
            if let Some(e) = &audio.error {
                ui.colored_label(BAD(), e);
            }
            joint_bar(ui, &mut st, audio, w);
            workspace(ui, &mut st, &mut self.w.mix_lib, (&self.db.songs, &self.db.jingles), &waves, audio, w, wave_h);
            ui.horizontal(|ui| {
                match &st.note {
                    Some(n) => small_label(ui, n),
                    None => small_hint(ui, t!("Valable pour ce passage uniquement. Clic droit sur un clip pour corriger aussi la fiche de la chanson.")),
                };
                right(ui, |ui| {
                    if action(ui, Look::Primary, G_CHECK, t!("Appliquer"), apply_key) {
                        apply = true;
                        close = true;
                    }
                    if btn(ui, Look::Ghost, t!("Annuler"), vec2(0.0, 34.0), true).clicked() {
                        close = true;
                    }
                    if btn(ui, Look::Ghost, G_UNDO, vec2(34.0, 34.0), !st.past.is_empty()).on_hover_text(t!("Défaire le dernier changement (Ctrl+Z)")).clicked() {
                        st.undo(audio);
                    }
                });
            });
        });

        st.remember();
        if let Some(front) = st.more.take() {
            let items: &[PlaylistItem] = if st.to_editor { &self.w.ple.edit.items } else { &self.db.queue };
            let on_air = self.engine.current().map(|d| &d.item).filter(|_| !st.to_editor);
            let live = self.engine.music_bed().filter(|_| !st.to_editor);
            let (k, listen) = (st.joint().unwrap_or(0), st.stop_at.is_some());
            let n = st.extend(items, on_air, live, front);
            if n > 0 {
                st.go_to(if front { k + n - 1 } else { k + 1 }, listen, &self.monitor);
            }
        }
        if let Some(k) = st.to_sheet.take() {
            st.note = Some(tf!("{}  ·  « Appliquer » pour ce passage aussi.", self.mix_to_sheet(&st, k)));
        }
        if apply && self.lock_says(apply_key) {
            let missed = self.apply_mix(&st, st.to_editor);
            if !st.to_editor {
                self.save();
            }
            self.status = if missed == 0 {
                if st.to_editor {
                    t!("Mix appliqué à la playlist en cours d'édition").into()
                } else {
                    t!("Mix appliqué à la playlist").into()
                }
            } else {
                tf!("Mix appliqué, sauf {missed} élément(s) déjà passé(s) ou retiré(s) de la playlist")
            };
        }
        // La croix ou « Annuler » après des réglages : on demande avant de tout perdre.
        if !apply && (!open || close) && !st.past.is_empty() {
            st.asking = true;
        }
        if st.asking {
            match crate::dialog::ask_discard(ctx, "mix_editor", t!("Les réglages de ce mix n'ont pas été appliqués : ils seront perdus.")) {
                Some(true) => (open, close) = (false, true),
                answer => {
                    st.asking = answer.is_none();
                    (open, close) = (true, false);
                }
            }
        }
        if open && !close {
            match st.ask.take() {
                Some(ask) => self.record_in_mix(st, ask),
                None => self.w.mix_editor = Some(st),
            }
        } else {
            self.w.mix_lib.carry = None;
        }
    }

    fn sheet_key(&self, r: &MixRow) -> Key {
        match sheet_of(&self.db, r) {
            Some(Sheet::Song(i)) => self.can_on(self.db.songs[i].id, |l| l.songs).edit,
            Some(Sheet::Jingle(i)) => self.can_on(self.db.jingles[i].id, |l| l.jingles).edit,
            Some(Sheet::Spot(i)) => self.can_on(self.db.spots[i].id, |l| l.ads).edit,
            None => Key(true),
        }
    }

    /// Remplace les points de la fiche par ceux du clip `k`, et sauvegarde. Rend le compte rendu.
    fn mix_to_sheet(&mut self, st: &MixEditorState, k: usize) -> String {
        if st.rows.get(k).is_some_and(|r| !self.sheet_key(r).0) {
            return crate::lock::why().into();
        }
        let keep: Vec<u64> = st.rows.iter().map(|r| r.uid).collect();
        let may = self.may();
        let Some((sheet, marks, fade)) = st.rows.get(k).and_then(|r| update_sheet(&mut self.db, r, &keep, may)) else {
            return t!("Ce fichier n'a pas de fiche dans la base : rien n'a été modifié").into();
        };
        let (id, name, jingle) = match sheet {
            Sheet::Song(i) => (self.db.songs[i].id, self.db.songs[i].display(), false),
            Sheet::Jingle(i) => (self.db.jingles[i].id, self.db.jingles[i].title.clone(), true),
            Sheet::Spot(i) => (self.db.spots[i].id, self.db.spots[i].title.clone(), false),
        };
        // Propriétés ouvertes sur la même fiche : les sauver ne doit pas ramener les anciens points.
        if let Some(ps) = self.w.props.as_mut().filter(|ps| ps.is_jingle == jingle && ps.song.id == id) {
            (ps.song.marks, ps.song.fade_out) = (marks, fade);
        }
        // L'écriture se fait en arrière-plan : si elle échoue, `App::update` le dira.
        self.save();
        self.status = tf!("Points de mix de la fiche remplacés : {name}");
        self.status.clone()
    }

    /// Reporte le mix dans la playlist (à l'antenne ou en cours d'édition) et sur l'objet qui est à
    /// l'antenne : clips retirés, points, clips ajoutés, puis fonds sonores. Un objet déjà passé est
    /// laissé tel quel. Rend le nombre d'éléments introuvables.
    pub(crate) fn apply_mix(&mut self, st: &MixEditorState, to_editor: bool) -> usize {
        let mut items = std::mem::take(if to_editor { &mut self.w.ple.edit.items } else { &mut self.db.queue });
        let before = items.clone();
        let mut missed = 0;
        for uid in &st.removed {
            match items.iter().position(|it| it.uid == *uid) {
                Some(i) => {
                    items.remove(i);
                }
                None => missed += 1,
            }
        }
        items.retain(|it| !st.absorbed.contains(&it.uid));
        // Les fonds sonores déjà en place sont repris, puis remis au bon endroit. Celui qui n'y est
        // plus est en train de passer.
        let beds: Vec<&BedClip> = st
            .beds
            .iter()
            .filter(|b| {
                b.fresh
                    || items.iter().position(|it| it.uid == b.item.uid).is_some_and(|i| {
                        items.remove(i);
                        true
                    })
            })
            .collect();
        let ends = |k: usize| st.beds.iter().any(|b| b.cut && b.to == k && b.to > b.from);
        let starts = |k: usize| st.beds.iter().any(|b| b.from == k);

        let mut uids = vec![0u64; st.rows.len()];
        // Place juste après le dernier clip retrouvé.
        let mut pos: Option<usize> = None;
        let mut added = None;
        for (k, r) in st.rows.iter().enumerate() {
            // Un arrêt au moment où un autre fond commence est porté par ce dernier.
            let stop = (r.item.stop_bed || ends(k)) && !starts(k);
            if r.fresh {
                if r.slot != Slot::Ready {
                    continue;
                }
                let later = st.rows[k + 1..].iter().filter(|n| !n.fresh).find_map(|n| locate(&items, n));
                // La voix garde sa place parmi les repères et commandes qui la séparent du clip d'avant.
                let skip = match k.checked_sub(1).map(|p| &st.rows[p]) {
                    Some(p) if p.on_air => r.idx,
                    Some(p) if !p.fresh => r.idx.saturating_sub(p.idx + 1),
                    _ => 0,
                };
                let at = pos.map(|p| p + skip).or(later).unwrap_or(st.at).min(later.unwrap_or(items.len())).min(items.len());
                let mut item = r.item.clone();
                item.uid = self.db.new_id();
                item.stop_bed = stop;
                r.write(&mut item);
                // Points changés depuis la dépose.
                self.db.learn_points(&[PlaylistItem { uid: item.uid, ..r.item.clone() }], std::slice::from_ref(&item));
                uids[k] = item.uid;
                added = Some(item.uid);
                items.insert(at, item);
                pos = Some(at + 1);
                continue;
            }
            if let Some(d) = self.engine.decks.iter_mut().find(|d| !to_editor && d.current && d.item.uid == r.uid) {
                // Next déjà franchi pendant l'édition : l'appliquer couperait l'antenne sur-le-champ.
                let end = r.in_file().end;
                let moved = (end - r.item.marks.end.max(1.0)).abs() > 0.005;
                // Une chanson partie entre-temps ne se découpe plus.
                let cut = r.item.refrain && !d.item.refrain;
                if cut || d.pos() >= d.item.marks.end || (moved && end <= d.pos() + 0.2) {
                    missed += 1;
                } else {
                    let was = d.item.clone();
                    if r.write(&mut d.item) {
                        d.ends_at = end;
                    }
                    self.db.learn_points(&[was], std::slice::from_ref(&d.item));
                }
                pos = Some(0);
            } else if let Some(i) = locate(&items, r) {
                // Une chanson aléatoire n'est pas encore choisie : elle n'a pas de points.
                if !r.item.undecided() {
                    r.write(&mut items[i]);
                }
                items[i].stop_bed = stop;
                uids[k] = r.uid;
                pos = Some(i + 1);
            } else {
                missed += 1;
            }
        }

        for b in beds {
            let on = uids.get(b.from).copied().unwrap_or(0);
            let Some(i) = items.iter().position(|it| on != 0 && it.uid == on) else {
                missed += 1;
                continue;
            };
            let mut item = b.item.clone();
            if b.fresh {
                item.uid = self.db.new_id();
            }
            if (item.marks.intro - b.intro0).abs() > 0.005 {
                self.db.remember_bed(&item);
            }
            item.stop_bed |= ends(b.from) || st.rows[b.from].item.stop_bed;
            items.insert(i, item);
            // Rien ne suit dans le mix : l'arrêt est porté par l'objet d'après, ou par une commande.
            let last = st.rows.len() - 1;
            if b.to > last && !b.endless {
                if let Some(j) = items.iter().position(|it| uids[last] != 0 && it.uid == uids[last]) {
                    match items.get_mut(j + 1) {
                        Some(next) => next.stop_bed = true,
                        None => {
                            let uid = self.db.new_id();
                            let command = Some(Command::StopBed);
                            items.push(PlaylistItem { uid, kind: ItemKind::Command, title: t!("Stoppe le fond sonore").into(), command, ..Default::default() });
                        }
                    }
                }
            }
        }

        // Les points des fichiers sans fiche reviendront au prochain ajout.
        self.db.learn_points(&before, &items);
        let sel = added.and_then(|uid| items.iter().position(|it| it.uid == uid));
        if to_editor {
            self.w.ple.edit.items = items;
            self.w.ple.sel = sel.or(self.w.ple.sel);
        } else {
            self.db.queue = items;
            self.sel = sel.or(self.sel);
        }
        missed
    }
}

/// Identifiant de la voix qui n'est pas encore dans la playlist.
pub(crate) const VOICE_UID: u64 = u64::MAX;

/// Retrouve un objet, même si la playlist a bougé depuis l'ouverture.
pub(crate) fn locate(items: &[PlaylistItem], r: &MixRow) -> Option<usize> {
    if items.get(r.idx).is_some_and(|it| it.uid == r.uid) {
        return Some(r.idx);
    }
    items.iter().position(|it| it.uid == r.uid)
}

/// Bandeau : pochette et titre de la piste choisie, compteur et lecture.
fn header(ui: &mut Ui, st: &mut MixEditorState, audio: &Audio, w: f32) {
    ui.horizontal(|ui| {
        let r = &st.rows[st.focus];
        let (a, t) = names(&r.item.title);
        let name = if a.is_empty() { t } else { format!("{a} - {t}") };
        let (cr, _) = ui.allocate_exact_size(vec2(64.0, 64.0), Sense::hover());
        crate::views::draw_cover(ui.painter(), cr, Some(&name));
        let (tr, _) = ui.allocate_exact_size(vec2(w - 64.0 - 372.0, 64.0), Sense::hover());
        let line = |a: f32, b: f32| Rect::from_x_y_ranges(tr.x_range(), (tr.top() + a)..=(tr.top() + b));
        left(ui.painter(), line(0.0, 26.0), &name.to_uppercase(), bold(17.0), TEXT());
        let role = if r.on_air { t!("À l'antenne") } else { t!("Dans la playlist") };
        left(ui.painter(), line(26.0, 45.0), role, reg(12.0), SOFT());
        left(ui.painter(), line(45.0, 63.0), &format!("{}  ·  {:.2} s", r.item.path, r.file), reg(11.0), MUTED());
        right(ui, |ui| {
            if btn(ui, Look::Neutral, G_STOP, vec2(44.0, 44.0), true).on_hover_text(t!("Arrêter")).clicked() {
                st.stop_preview();
            }
            let look = if st.playing { Look::Neutral } else { Look::Primary };
            if btn(ui, look, G_PLAY, vec2(44.0, 44.0), true).on_hover_text(t!("Écouter le mix depuis la position actuelle (Espace)")).clicked() {
                let ph = st.playhead;
                st.play(audio, ph);
            }
            let (r, _) = ui.allocate_exact_size(vec2(148.0, 44.0), Sense::hover());
            ui.painter().rect_filled(r, 8.0, FIELD());
            center(ui.painter(), r, &fmt_mmss_cent(st.playhead), mono(20.0), if st.playing { ACCENT_TEXT() } else { TEXT() });
            check(ui, &mut st.autoplay, t!("AutoPlay")).on_hover_text(t!("Un clic sur une forme d'onde lance l'écoute"));
        });
    });
}

pub(crate) fn toolbar(ui: &mut Ui, st: &mut MixEditorState, lib: &mut MixLib) {
    if !st.solo {
        lib.take_dropped(ui);
    }
    ui.horizontal(|ui| {
        if !st.solo {
            lib.toggle(ui);
        }
        small_label(ui, t!("Pendant l'écoute"));
        segmented(ui, &[(false, t!("Vue fixe")), (true, t!("Suivre l'audio"))], &mut st.follow, 220.0, 2);
        // En fenêtre étroite, la place va aux boutons de droite.
        if ui.available_width() > 720.0 {
            small_hint(ui, t!("Tirer un clip : son départ  ·  Bord droit : fondu  ·  Clic droit : points et voix"));
        }
        right(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let (a, b) = st.view;
            let step = (b - a) / 4.0;
            if mini(ui, G_RIGHT, t!("Vers la droite")) {
                st.show_range(a + step, b + step);
            }
            if mini(ui, G_LEFT, t!("Vers la gauche")) {
                st.show_range(a - step, b - step);
            }
            if mini(ui, G_ZOOM_OUT, t!("Zoom arrière")) {
                st.zoom((a + b) / 2.0, 1.333);
            }
            if mini(ui, G_ZOOM_IN, t!("Zoom avant")) {
                let at = if st.playhead > a && st.playhead < b { st.playhead } else { (a + b) / 2.0 };
                st.zoom(at, 0.75);
            }
            if btn(ui, Look::Ghost, t!("Tout"), vec2(0.0, 26.0), true).on_hover_text(t!("Tout le mix")).clicked() {
                let (lo, hi) = st.extent();
                st.show_range(lo, hi);
            }
            if btn(ui, Look::Ghost, t!("Clip"), vec2(0.0, 26.0), true).on_hover_text(t!("Tout le clip choisi")).clicked() {
                st.show_track();
            }
            if btn(ui, Look::Ghost, t!("Enchaînement"), vec2(0.0, 26.0), true).on_hover_text(t!("Passage d'un clip à l'autre")).clicked() {
                st.show_transition();
            }
        });
    });
}

/// Réglage fin de l'enchaînement choisi : qui sort, qui entre, quand et comment.
fn joint_bar(ui: &mut Ui, st: &mut MixEditorState, audio: &Audio, w: f32) {
    let (r, _) = ui.allocate_exact_size(vec2(w, JOINT_H - 8.0), Sense::hover());
    ui.painter().rect_filled(r, 8.0, CARD());
    let Some(k) = st.joint() else {
        left(ui.painter(), r.shrink(8.0), t!("Un seul clip : ajoutez-en un depuis « Fichiers » pour régler un enchaînement."), reg(12.0), MUTED());
        return;
    };
    let line = |y: f32| Rect::from_min_size(r.min + vec2(10.0, y), vec2(w - 20.0, 30.0));
    let row = |ui: &mut Ui, r: Rect| {
        let mut c = ui.new_child(egui::UiBuilder::new().max_rect(r).layout(egui::Layout::left_to_right(egui::Align::Center)));
        c.spacing_mut().item_spacing.x = 4.0;
        c
    };
    let mut go = None;
    let mut changed = false;

    // ---- qui, et ce qui va se passer
    let mut top = row(ui, line(6.0));
    if btn(&mut top, Look::Neutral, G_LEFT, vec2(28.0, 28.0), k > 1 || st.wider.0).on_hover_text(t!("Enchaînement précédent")).clicked() {
        if k > 1 {
            go = Some(k - 1);
        } else {
            st.more = Some(true);
        }
    }
    if btn(&mut top, Look::Neutral, G_RIGHT, vec2(28.0, 28.0), k + 1 < st.rows.len() || st.wider.1).on_hover_text(t!("Enchaînement suivant")).clicked() {
        if k + 1 < st.rows.len() {
            go = Some(k + 1);
        } else {
            st.more = Some(false);
        }
    }
    let (fade, silent) = st.tail(k - 1);
    let over = silent - (st.join_at(k) - st.lead(k));
    let (a, b) = (&st.rows[k - 1], &st.rows[k]);
    let title = |r: &MixRow| names(&r.item.title).1;
    let how = if over <= 0.05 {
        t!("bout à bout").to_string()
    } else if a.fade > 0.05 {
        tf!("fondu de {fade:.1} s")
    } else if fade > 0.0 {
        tf!("fondu automatique de {fade:.1} s pendant la voix")
    } else {
        tf!("superposés {over:.1} s, sans fondu")
    };
    let intro = b.get(Part::Intro) - b.start;
    // La fin d'un fondu ne s'entend plus : seul compte ce qui reste au-dessus d'un dixième du volume.
    let heard = (0..=50).map(|i| over * i as f64 / 50.0).take_while(|t| st.gain_at(k - 1, st.join_at(k) - st.lead(k) + t) > 0.1).last().unwrap_or(0.0);
    let random = a.item.undecided() || b.item.undecided();
    let (state, c) = if random {
        (t!("Chanson aléatoire : ses points ne seront connus qu'à son passage").to_string(), CAUTION())
    } else if let Some(left_s) = st.air.filter(|p| p.0 == k - 1).map(|p| st.join_at(k) - p.1) {
        (tf!("{how}  ·  à l'antenne dans {}", hms(left_s)), if left_s < 20.0 { CAUTION() } else { SOFT() })
    } else if b.item.kind == ItemKind::Song && !a.item.kind.is_voice() && intro > 0.05 && heard > intro + 0.05 {
        (tf!("{how}  ·  déborde de {:.1} s sur le chant", heard - intro), CAUTION())
    } else if st.lead(k) > 0.0 {
        (tf!("{how}  ·  après {:.1} s de fond sonore seul", st.lead(k)), SOFT())
    } else {
        (how, SOFT())
    };
    let text = top.available_rect_before_wrap().with_max_x(line(6.0).right() - 390.0);
    let mid = text.left() + text.width() * 0.56;
    left(top.painter(), text.with_max_x(mid), &format!("{}   {G_RIGHT}   {}", title(a), title(b)), bold(13.0), TEXT());
    left(top.painter(), text.with_min_x(mid), &state, reg(12.0), c);
    right(&mut top, |ui| {
        if btn(ui, Look::Primary, &tf!("{G_PLAY}  Écouter l'enchaînement"), vec2(180.0, 30.0), true)
            .on_hover_text(t!("De 5 s avant le départ jusqu'à la fin du mix. Reprend à chaque réglage."))
            .clicked()
        {
            st.play_joint(audio);
        }
        if btn(ui, Look::Neutral, &tf!("{}  Enregistrer une voix", widgets::glyph(Icon::Mic)), vec2(0.0, 30.0), st.can_rec).on_hover_text(t!("Entre ces deux titres")).clicked() {
            st.ask = Some(RecAsk { at: k, from: None });
        }
    });

    // ---- réglages
    let mut low = row(ui, line(42.0));
    let ui = &mut low;
    let value = |ui: &mut Ui, s: String, w: f32| {
        let (r, _) = ui.allocate_exact_size(vec2(w, 28.0), Sense::hover());
        ui.painter().rect_filled(r, 6.0, FIELD());
        center(ui.painter(), r, &s, mono(12.5), TEXT());
    };
    let step = |ui: &mut Ui, s: &str, on: bool| btn(ui, Look::Neutral, s, vec2(34.0, 28.0), on).clicked();
    let mut push = 0.0;
    small_label(ui, t!("Départ du suivant"));
    for (s, d) in [("-1", -1.0), (t!("-0,1"), -0.1)] {
        if step(ui, s, !random) {
            push = d;
        }
    }
    value(ui, fmt_mmss_cent(st.join_at(k)), 84.0);
    for (s, d) in [(t!("+0,1"), 0.1), ("+1", 1.0)] {
        if step(ui, s, !random) {
            push = d;
        }
    }
    let here = st.playhead - st.origins()[k - 1];
    let inside = !random && (here > st.rows[k - 1].start || st.can_wait(k - 1)) && here <= st.rows[k - 1].file;
    if btn(ui, Look::Neutral, t!("Départ ici"), vec2(0.0, 28.0), inside).on_hover_text(t!("Fait partir le suivant à la position de lecture")).clicked() {
        st.set_join(k, here);
        changed = true;
    }
    if !random && !ui.ctx().wants_keyboard_input() {
        push += ui.input(|i| {
            let d = if i.modifiers.shift { 1.0 } else { 0.1 };
            d * (i.key_pressed(egui::Key::ArrowRight) as i32 - i.key_pressed(egui::Key::ArrowLeft) as i32) as f64
        });
    }
    if push != 0.0 {
        let v = st.join_at(k) + push;
        st.set_join(k, v);
        changed = true;
    }

    ui.add_space(12.0);
    small_label(ui, t!("Fondu du sortant"));
    let on = !random && st.rows[k - 1].overlaps();
    let now = st.rows[k - 1].fade;
    if step(ui, t!("-0,5"), on && now > 0.05) {
        // En dessous du plus petit fondu, il n'y en a plus.
        if now > 0.55 {
            st.set_point(k - 1, Part::Fade, now - 0.5);
        } else {
            st.rows[k - 1].fade = 0.0;
        }
        changed = true;
    }
    value(ui, if now > 0.05 { format!("{now:.1} s") } else { t!("aucun").into() }, 60.0);
    if step(ui, t!("+0,5"), on) {
        st.set_point(k - 1, Part::Fade, now + 0.5);
        changed = true;
    }

    ui.add_space(12.0);
    small_label(ui, t!("Début de l'entrant"));
    let start = st.rows[k].start;
    for (s, d) in [(t!("-0,1"), -0.1), (t!("+0,1"), 0.1)] {
        if d > 0.0 {
            value(ui, fmt_mmss_cent(start), 84.0);
        }
        if step(ui, s, !random && st.rows[k].slot == Slot::Ready) {
            st.set_point(k, Part::Start, start + d);
            changed = true;
        }
    }
    right(ui, |ui| {
        if btn(ui, Look::Ghost, t!("Rétablir"), vec2(0.0, 28.0), true).on_hover_text(t!("Remet cet enchaînement comme à l'ouverture")).clicked() {
            st.restore_joint();
            changed = true;
        }
    });

    if changed {
        st.replay(audio);
    }
    if let Some(k) = go {
        st.go_to(k, st.stop_at.is_some(), audio);
    }
}

/// Étiquette du point Intro d'un fond sonore, à droite de son repère.
fn bed_intro_label(r: Rect, x: f32, w: f32) -> Rect {
    Rect::from_min_size(pos2(x, r.bottom() - 16.0), vec2(w + 8.0, 14.0))
}

/// Colonne de fichiers, si elle est ouverte, et timeline.
#[allow(clippy::too_many_arguments)]
pub(crate) fn workspace(ui: &mut Ui, st: &mut MixEditorState, lib: &mut MixLib, (songs, jingles): (&[Song], &[Jingle]), waves: &[Vec<f32>], audio: &Audio, w: f32, wave_h: f32) {
    if !lib.open || st.solo {
        timeline(ui, st, lib, waves, audio, w, wave_h);
        return;
    }
    let mut put = None;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        put = lib.show(ui, songs, jingles, wave_h + TIMELINE_H, st.focus, st.can_replace(), st.locked);
        timeline(ui, st, lib, waves, audio, w - LIB_W - 12.0, wave_h);
    });
    if let Some((item, to)) = put {
        st.put(audio, item, to);
    }
}

/// Teinte d'un clip. Deux chansons qui se suivent n'ont pas la même.
fn clip_color(kind: ItemKind, k: usize) -> Color32 {
    match kind {
        ItemKind::Song | ItemKind::File if k % 2 == 1 => K_RANDOM(),
        ItemKind::Song | ItemKind::File => K_SONG(),
        _ => kind_icon(kind).1,
    }
}

/// `c` posé à `f` sur le fond des pistes, sans transparence.
fn on_field(c: Color32, f: f32) -> Color32 {
    let m = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * f) as u8;
    Color32::from_rgb(m(FIELD().r(), c.r()), m(FIELD().g(), c.g()), m(FIELD().b(), c.b()))
}

fn clip_name(title: &str) -> String {
    let (a, t) = names(title);
    if a.is_empty() {
        t
    } else {
        format!("{a} - {t}")
    }
}

/// Ce que vise le clic droit.
#[derive(Clone, Copy)]
enum Aim {
    Clip(usize, f64, Option<Part>),
    /// Piste, à côté de son clip.
    Lane(usize),
    /// Fond sonore, et l'instant visé sur la timeline.
    Bed(usize, f64),
}

fn timeline(ui: &mut Ui, st: &mut MixEditorState, lib: &mut MixLib, waves: &[Vec<f32>], audio: &Audio, w: f32, wave_h: f32) {
    let (rect, resp) = ui.allocate_exact_size(vec2(w, wave_h + TIMELINE_H), Sense::click_and_drag());
    let rule = Rect::from_min_size(rect.min, vec2(w, RULER_H));
    let lane = Rect::from_min_size(pos2(rect.left(), rule.bottom()), vec2(w, wave_h));
    let bed_lane = Rect::from_min_max(pos2(rect.left(), lane.bottom()), rect.max - vec2(0.0, 12.0));

    // Molette : zoom sur le curseur ; avec Maj, défilement.
    if resp.hovered() {
        let (scroll, shift, pt) = ui.input(|i| (i.smooth_scroll_delta, i.modifiers.shift, i.pointer.hover_pos()));
        let (a, b) = st.view;
        if scroll.x.abs() > 0.1 || (shift && scroll.y.abs() > 0.1) {
            let d = if scroll.x.abs() > scroll.y.abs() { -scroll.x } else { -scroll.y };
            let d = (d / w) as f64 * (b - a);
            st.show_range(a + d, b + d);
        } else if let (true, Some(pt)) = (scroll.y.abs() > 0.1, pt) {
            let at = a + ((pt.x - rect.left()) / w) as f64 * (b - a);
            st.zoom(at, if scroll.y > 0.0 { 0.92 } else { 1.087 });
        }
    }

    let (z0, z1) = st.view;
    let span = (z1 - z0).max(0.01);
    let x_at = |t: f64| rect.left() + ((t - z0) / span) as f32 * w;
    let t_at = |x: f32| z0 + ((x - rect.left()) / w) as f64 * span;
    let origins = st.origins();
    let n = st.rows.len();
    // Une piste par clip ; quand il y en a trop pour la hauteur, elles défilent.
    let track_h = (lane.height() / n as f32).max(TRACK_MIN);
    let hidden = (track_h * n as f32 - lane.height()).max(0.0);
    if std::mem::take(&mut st.to_focus) {
        let top = st.focus as f32 * track_h;
        // La piste d'avant aussi : c'est avec elle qu'il s'enchaîne.
        st.scroll = st.scroll.min((top - track_h).max(0.0)).max(top + track_h - lane.height());
    }
    if hidden > 1.0 {
        let bar = lane.with_min_x(lane.right() - 10.0);
        let b = ui.interact(bar, ui.id().with("mix_scroll"), Sense::click_and_drag());
        if let Some(pt) = b.interact_pointer_pos() {
            let share = lane.height() / (lane.height() + hidden);
            st.scroll = ((pt.y - lane.top()) / lane.height() - share / 2.0) * (lane.height() + hidden);
        }
    }
    st.scroll = st.scroll.min(hidden).max(0.0);
    let scroll = st.scroll;
    let track = |k: usize| Rect::from_min_size(pos2(lane.left(), lane.top() + k as f32 * track_h - scroll), vec2(w, track_h));
    let clip_of = |k: usize| {
        let (o, r) = (origins[k], &st.rows[k]);
        let x0 = x_at(o + r.start);
        // Le clip va jusqu'au moment où il se tait à l'antenne, après Next.
        let visual_end = st.tail(k).1.max(r.end);
        let t = track(k);
        Rect::from_x_y_ranges(x0..=x_at(o + visual_end).max(x0 + 3.0), (t.top() + 2.0)..=(t.bottom() - 2.0))
    };
    let clips: Vec<Rect> = (0..n).map(clip_of).collect();

    // ---------------- dessin : un seul bloc, les pistes n'y sont séparées que par un filet
    ui.painter().rect_filled(rect, 8.0, FIELD());
    let lanes = ui.painter().with_clip_rect(lane.intersect(ui.clip_rect()));
    lanes.rect_filled(track(st.focus), 0.0, TEXT().gamma_multiply(0.035));
    ruler(ui, rule, rect.bottom(), (z0, z1));
    for k in 1..n {
        lanes.hline(lane.x_range(), track(k).top(), Stroke::new(1.0_f32, LINE()));
    }
    for y in [lane.top(), lane.bottom()] {
        ui.painter().hline(rect.x_range(), y, Stroke::new(1.0_f32, LINE()));
    }
    let mut handles: Vec<Handle> = vec![];
    for k in 0..n {
        let p = lanes.with_clip_rect(track(k).intersect(lanes.clip_rect()));
        let (r, o, clip) = (&st.rows[k], origins[k], clips[k]);
        let focused = k == st.focus;
        let color = clip_color(r.item.kind, k);
        let body = clip.with_min_y(clip.top() + STRIP_H);
        let wave_y = (body.top() + 3.0)..=(body.bottom() - 3.0);

        // Pendant qu'on tire un bord, le reste du fichier apparaît en transparence.
        if st.drag.is_some_and(|d| d.k == k && matches!(d.part, Part::Start | Part::End | Part::Fade)) {
            let (gx0, gx1) = (x_at(o).max(lane.left()), x_at(o + r.file).min(lane.right()));
            if gx1 > gx0 + 1.0 {
                let g = Rect::from_x_y_ranges(gx0..=gx1, wave_y.clone());
                widgets::waveform(&p, g, &waves[k], (t_at(gx0) - o).max(0.0), t_at(gx1) - o, 0.0, FAINT(), FAINT().gamma_multiply(0.6));
            }
        }
        if clip.right() < lane.left() || clip.left() > lane.right() {
            continue;
        }

        p.rect(clip, 6.0, color.gamma_multiply(if focused { 0.20 } else { 0.13 }), Stroke::new(if focused { 2.0_f32 } else { 1.0 }, if focused { color } else { color.gamma_multiply(0.6) }));
        let zone = |from: f64, to: f64, c: Color32| {
            if to > from {
                p.rect_filled(Rect::from_x_y_ranges(x_at(o + from)..=x_at(o + to), body.y_range()), 0.0, c);
            }
        };
        if r.intro > r.start {
            zone(r.start, r.intro.min(r.end), INTRO().0.gamma_multiply(0.6));
        }
        if r.has_outro() {
            zone(r.outro, r.end, OUTRO().0.gamma_multiply(0.6));
        }

        let (wx0, wx1) = (clip.left().max(lane.left()), clip.right().min(lane.right()));
        if r.slot == Slot::Empty {
            left(&p, body.with_min_x(wx0 + 6.0), t!("REC : la voix commence ici"), bold(12.0), INTRO().1);
        } else if wx1 > wx0 + 1.0 {
            let done = if r.slot == Slot::Live { REC_HOVER() } else { color };
            let area = Rect::from_x_y_ranges(wx0..=wx1, wave_y.clone());
            faded_wave(&p, area, &waves[k], (t_at(wx0) - o).max(0.0), t_at(wx1) - o, st.playhead - o, done, color.gamma_multiply(0.55), |t| st.gain_at(k, t));
        }

        // Courbe du fondu, du départ de la piste suivante au silence.
        let (fade_len, silent) = st.tail(k);
        let fade_from = st.fade_from(k);
        let (fx0, fx1) = (x_at(o + fade_from), x_at(o + silent));
        if silent < r.end {
            zone(silent, r.end, FIELD().gamma_multiply(0.6));
        }
        if fade_len > 0.0 && fx1 > fx0 + 1.0 {
            let held = st.drag.is_some_and(|d| d.k == k && d.part == Part::Fade);
            let y = |g: f64| body.bottom() - 2.0 - g as f32 * (body.height() - 4.0);
            let pts: Vec<_> = (0..=24)
                .map(|i| {
                    let t = fade_from + (silent - fade_from) * i as f64 / 24.0;
                    pos2(x_at(o + t), y(st.curve.gain((t - fade_from) / fade_len)))
                })
                .collect();
            p.add(egui::Shape::line(pts, Stroke::new(if held { 3.0_f32 } else { 2.0 }, FADE())));
        }

        // Montée du fondu d'entrée, à partir du Début.
        let rise = r.rise_len();
        let (rx0, rx1) = (x_at(o + r.start), x_at(o + r.start + rise));
        if rise > 0.0 && rx1 > rx0 + 1.0 {
            let held = st.drag.is_some_and(|d| d.k == k && d.part == Part::FadeIn);
            let y = |g: f64| body.bottom() - 2.0 - g as f32 * (body.height() - 4.0);
            let pts: Vec<_> = (0..=24).map(|i| rise * i as f64 / 24.0).map(|t| pos2(x_at(o + r.start + t), y(fade_in_gain(t, rise)))).collect();
            p.add(egui::Shape::line(pts, Stroke::new(if held { 3.0_f32 } else { 2.0 }, FADE())));
        }

        // Bandeau : icône, titre et durée. C'est aussi par lui qu'on tire le clip.
        let strip = clip.with_max_y(body.top());
        p.rect_filled(strip, 6.0, on_field(color, if focused { 0.55 } else { 0.32 }));
        let seen = strip.intersect(lane);
        let sp = p.with_clip_rect(seen.intersect(p.clip_rect()));
        widgets::draw_glyph(&sp, Rect::from_min_size(seen.min, vec2(24.0, STRIP_H)), (widgets::item_icon(&r.item).0, TEXT()), 13.0);
        let time_w = if seen.width() > 150.0 { 58.0 } else { 0.0 };
        let mut name = clip_name(&r.item.title);
        if r.on_air {
            name = tf!("À l'antenne  ·  {name}");
        }
        left(&sp, seen.with_min_x(seen.left() + 18.0).with_max_x(seen.right() - time_w), &name, bold(12.0), TEXT());
        if time_w > 0.0 {
            sp.text(seen.right_center() - vec2(6.0, 0.0), Align2::RIGHT_CENTER, fmt_ms(silent - r.start), mono(11.0), SOFT());
        }
        if r.slot != Slot::Ready {
            continue;
        }

        // Bord droit : la piste s'y tait. Le tirer règle le fondu, ou en crée un.
        if r.overlaps() && fx1 >= lane.left() - 2.0 && fx1 <= lane.right() + 2.0 {
            let held = st.drag.is_some_and(|d| d.k == k && d.part == Part::Fade);
            p.line_segment([pos2(fx1, body.top()), pos2(fx1, body.bottom())], Stroke::new(if held { 3.5_f32 } else { 2.0 }, if held { TEXT() } else { FADE() }));
            let mut label = Rect::from_x_y_ranges((fx1 - 5.0)..=(fx1 + 5.0), body.y_range());
            if fade_len > 0.05 && silent - fade_from > 0.05 {
                let g = p.layout_no_wrap(tf!("Fade out {:.1}s", silent - fade_from), bold(10.0), INK());
                let size = g.size() + vec2(8.0, 2.0);
                let x = (fx1 - size.x).max(fx0 + 2.0).min(lane.right() - size.x).max(lane.left());
                label = Rect::from_min_size(pos2(x, body.bottom() - 16.0), size);
                p.rect_filled(label, 3.0, FADE());
                p.galley(label.min + vec2(4.0, 1.0), g, INK());
            }
            handles.push(Handle { k, part: Part::Fade, x: fx1, label });
        }
        // Fin du fondu d'entrée : la tirer règle sa durée.
        if rise > 0.0 && rx1 >= lane.left() - 2.0 && rx0 <= lane.right() + 2.0 {
            let held = st.drag.is_some_and(|d| d.k == k && d.part == Part::FadeIn);
            p.line_segment([pos2(rx1, body.top()), pos2(rx1, body.bottom())], Stroke::new(if held { 3.5_f32 } else { 2.0 }, if held { TEXT() } else { FADE() }));
            let g = p.layout_no_wrap(tf!("Fade in {:.1}s", rise), bold(10.0), INK());
            let size = g.size() + vec2(8.0, 2.0);
            let x = (rx1 - size.x).max(rx0 + 2.0).min(lane.right() - size.x).max(lane.left());
            let label = Rect::from_min_size(pos2(x, body.bottom() - 16.0), size);
            p.rect_filled(label, 3.0, FADE());
            p.galley(label.min + vec2(4.0, 1.0), g, INK());
            // À l'antenne, l'entrée est passée : elle ne se règle plus.
            if !r.on_air {
                handles.push(Handle { k, part: Part::FadeIn, x: rx1, label });
            }
        }
        for (part, i) in POINTS {
            let v = r.get(part);
            let x = x_at(o + v);
            if (v <= 0.0 && part != Part::Start) || x < lane.left() - 1.0 || x > lane.right() + 1.0 {
                continue;
            }
            let held = st.drag.is_some_and(|d| d.k == k && d.part == part);
            p.line_segment([pos2(x, body.top()), pos2(x, body.bottom())], Stroke::new(if held { 3.0_f32 } else { 1.5 }, mark_colors()[i]));
            let name = if held { format!("{}  {}", tr(MARK_NAMES[i]), fmt_mmss_cent(v)) } else { tr(MARK_NAMES[i]).to_string() };
            let g = p.layout_no_wrap(name, bold(10.0), INK());
            let size = g.size() + vec2(8.0, 2.0);
            let y = match part {
                Part::Start => body.top() + 2.0,
                Part::Intro => body.top() + 17.0,
                Part::Outro => body.bottom() - 46.0,
                _ => body.bottom() - 31.0,
            };
            // La fin est écrite vers l'intérieur du clip.
            let lx = if part == Part::End || x + size.x > lane.right() { x - size.x } else { x };
            let label = Rect::from_min_size(pos2(lx, y), size);
            p.rect_filled(label, 3.0, mark_colors()[i]);
            p.galley(label.min + vec2(4.0, 1.0), g, INK());
            handles.push(Handle { k, part, x, label });
        }
    }

    // Superposition : une bande relie les deux pistes tant qu'elles jouent ensemble.
    for k in 1..n {
        let (t0, t1) = (origins[k] + st.rows[k].start, origins[k - 1] + st.tail(k - 1).1);
        let on = Some(k) == st.joint();
        let both = track(k - 1).union(track(k));
        let c = if on { ACCENT_TEXT() } else { MUTED() };
        if t1 > t0 {
            lanes.rect_filled(Rect::from_x_y_ranges(x_at(t0)..=x_at(t1), both.y_range()), 0.0, c.gamma_multiply(if on { 0.10 } else { 0.05 }));
        }
        if on {
            lanes.extend(egui::Shape::dashed_line(&[pos2(x_at(t0), both.top()), pos2(x_at(t0), both.bottom())], Stroke::new(1.5_f32, c), 5.0, 4.0));
        }
    }

    // Fonds sonores, joués en boucle.
    let bp = ui.painter().with_clip_rect(bed_lane.intersect(ui.clip_rect()));
    let beds: Vec<Rect> = st
        .beds
        .iter()
        .map(|b| {
            let (t0, t1) = st.bed_span(b, &origins);
            let t1 = if b.endless { t1 } else { t1 + b.fade(st.bg_fade) };
            Rect::from_x_y_ranges(x_at(t0)..=x_at(t1).max(x_at(t0) + 3.0), (bed_lane.top() + 3.0)..=(bed_lane.bottom() - 3.0))
        })
        .collect();
    for (b, r) in st.beds.iter().zip(&beds) {
        bp.rect(*r, 5.0, K_AUDIO().gamma_multiply(0.16), Stroke::new(1.0_f32, K_AUDIO().gamma_multiply(0.7)));
        let (t0, t1) = st.bed_span(b, &origins);
        let len = if b.peaks.is_empty() { b.item.marks.end } else { b.peaks.len() as f64 / crate::audio::PEAKS_PER_SEC }.max(1.0);
        let (fade, lead) = (if b.endless { 0.0 } else { b.fade(st.bg_fade) }, b.lead());
        let (last, duck) = (t1 + fade, (st.bg, st.bg_fade, st.duck_curve));
        // Volume réellement entendu : l'intro ressort, le reste est baissé, puis s'éteint.
        let gain = |t: f64| bed_gain(t - t0, lead, duck) * if t > t1 && fade > 0.0 { st.curve.gain((t - t1) / fade) } else { 1.0 };
        let t0f = t0 - b.item.marks.start;
        // Premier tour depuis le début du fichier, les suivants depuis l'Intro.
        let back = b.item.loop_back();
        let turn = (len - back).max(0.5);
        let mut lap = ((z0 - t0f - len) / turn + 1.0).floor().max(0.0);
        loop {
            let from = if lap > 0.0 { t0f + len + (lap - 1.0) * turn } else { t0 };
            if from >= last.min(z1) {
                break;
            }
            let t = if lap > 0.0 { from - back } else { t0f };
            if lap > 0.0 && from > z0 {
                bp.vline(x_at(from), (r.top() + 14.0)..=(r.bottom() - 2.0), Stroke::new(1.0_f32, K_AUDIO()));
            }
            let (a, e) = (from.max(z0), (t + len).min(last).min(z1));
            if e > a {
                let area = Rect::from_x_y_ranges(x_at(a)..=x_at(e), (r.top() + 14.0)..=(r.bottom() - 2.0));
                faded_wave(&bp, area, &b.peaks, a - t, e - t, st.playhead - t, K_AUDIO(), K_AUDIO().gamma_multiply(0.55), |p| gain(t + p));
            }
            lap += 1.0;
        }
        if lead > 0.0 {
            // La voix part ici : le repère traverse aussi les pistes.
            let (x, held) = (x_at(t0 + lead), st.drag.is_some_and(|d| d.part == Part::BedIntro));
            bp.rect_filled(Rect::from_x_y_ranges(r.left()..=x, r.y_range()), 5.0, INTRO().0.gamma_multiply(0.45));
            let top = clips.get(b.from).map_or(lane.bottom(), |c| c.top().max(lane.top()));
            let all = ui.painter().with_clip_rect(lane.union(bed_lane).intersect(ui.clip_rect()));
            all.line_segment([pos2(x, top), pos2(x, r.bottom())], Stroke::new(if held { 3.0_f32 } else { 1.5 }, mark_colors()[1]));
        }
        let name = tf!("Fond sonore  ·  {}{}", clip_name(&b.item.title), if b.endless { t!("  ·  continue après") } else { t!("  ·  arrêt au début suivant") });
        let seen = r.intersect(bed_lane);
        left(&bp.with_clip_rect(seen), seen.with_max_y(seen.top() + 14.0).with_min_x(seen.left() + 6.0), &name, bold(11.0), TEXT());
        if lead > 0.0 {
            let g = bp.layout_no_wrap(tf!("Intro {:.1} s", lead), bold(10.0), INK());
            let label = bed_intro_label(*r, x_at(t0 + lead), g.size().x);
            bp.rect_filled(label, 3.0, mark_colors()[1]);
            bp.galley(label.min + vec2(4.0, 1.0), g, INK());
        }
        // Fondu de sortie, du clip qui l'arrête jusqu'au silence (poignée déplaçable à sa fin).
        if !b.endless {
            let f_start_x = x_at(t1).max(r.left());
            let f_end_x = x_at(last).max(f_start_x + 4.0);
            let fade_pts = [pos2(f_start_x, r.top() + 16.0), pos2(f_end_x, r.bottom() - 2.0), pos2(f_start_x, r.bottom() - 2.0)];
            bp.add(egui::Shape::convex_polygon(fade_pts.to_vec(), FADE().gamma_multiply(0.18), Stroke::NONE));
            bp.line_segment([pos2(f_start_x, r.top() + 16.0), pos2(f_end_x, r.bottom() - 2.0)], Stroke::new(1.8_f32, FADE()));
            // Poignée de réglage de la durée du fondu.
            let knob = Rect::from_center_size(pos2(f_end_x - 4.0, r.bottom() - 6.0), vec2(8.0, 8.0));
            bp.rect_filled(knob, 2.0, FADE());
            let sx = x_at(t1);
            if b.to < clips.len() {
                let top_y = clips[b.to].top().max(lane.top());
                let p_all = ui.painter().with_clip_rect(lane.union(bed_lane).intersect(ui.clip_rect()));
                p_all.line_segment([pos2(sx, top_y), pos2(sx, bed_lane.bottom())], Stroke::new(1.5_f32, FADE().gamma_multiply(0.85)));
            }
        }
    }
    if beds.is_empty() && !st.solo {
        left(&bp, bed_lane.with_min_x(bed_lane.left() + 8.0), t!("Fond sonore : glissez ici un fichier de la colonne « Fichiers »"), reg(11.5), FAINT());
    }

    if hidden > 1.0 {
        let all = lane.height() + hidden;
        let (top, len) = (lane.top() + scroll / all * lane.height(), lane.height() * lane.height() / all);
        ui.painter().rect_filled(Rect::from_min_size(pos2(lane.right() - 8.0, top), vec2(6.0, len)), 3.0, MUTED());
    }

    let xp = x_at(st.playhead);
    if rect.x_range().contains(xp) {
        let p = ui.painter();
        p.line_segment([pos2(xp, rule.bottom() - 4.0), pos2(xp, rect.bottom())], Stroke::new(2.0_f32, TEXT()));
        let y = rule.bottom() - 4.0;
        p.add(egui::Shape::convex_polygon(vec![pos2(xp - 6.0, y - 7.0), pos2(xp + 6.0, y - 7.0), pos2(xp, y + 1.0)], TEXT(), Stroke::NONE));
    }

    if st.locked {
        return;
    }
    let row_at = |y: f32| (((y - lane.top() + scroll) / track_h).max(0.0) as usize).min(n - 1);

    // ---------------- fichier tiré depuis la colonne
    if lib.carry.is_some() {
        let (pt, released, down) = ui.input(|i| (i.pointer.latest_pos(), i.pointer.primary_released(), i.pointer.primary_down()));
        let first = st.first();
        let place = pt.filter(|pt| rect.contains(*pt)).map(|pt| {
            if pt.y >= bed_lane.top() {
                // Sous le dernier clip commencé à cet endroit.
                Drop::Bed((0..n).rev().find(|k| clips[*k].left() <= pt.x).unwrap_or(0).max(first).min(n - 1))
            } else {
                // Avant ou après le clip de la piste visée, selon le côté de sa partie visible.
                let k = row_at(pt.y);
                let edge = |x: f32| x.max(lane.left()).min(lane.right());
                let after = pt.x > (edge(clips[k].left()) + edge(clips[k].right())) / 2.0;
                Drop::Insert((k + after as usize).max(first))
            }
        });
        let p = ui.painter_at(rect);
        match place {
            Some(Drop::Insert(k)) => {
                // La nouvelle piste s'ouvrira ici.
                let y = track(k).top().max(lane.top() + 2.0).min(lane.bottom() - 2.0);
                p.hline(lane.x_range(), y, Stroke::new(4.0_f32, ACCENT_TEXT()));
            }
            Some(Drop::Bed(k)) if !st.rows[k].on_air => {
                let r = Rect::from_x_y_ranges(clips[k].x_range(), bed_lane.y_range()).intersect(bed_lane);
                p.rect(r, 5.0, ACCENT().gamma_multiply(0.4), Stroke::new(2.0_f32, ACCENT_TEXT()));
            }
            _ => {}
        }
        if let Some(pt) = pt {
            lib.ghost(ui, pt);
            // Près d'un bord, la vue défile.
            let push = if place.is_none() { 0.0 } else if pt.x < rect.left() + 36.0 { -1.0 } else if pt.x > rect.right() - 36.0 { 1.0 } else { 0.0 };
            if push != 0.0 {
                let d = push * span * 0.5 * ui.input(|i| i.stable_dt).min(0.1) as f64;
                st.show_range(z0 + d, z1 + d);
            }
            if hidden > 1.0 && matches!(place, Some(Drop::Insert(_))) {
                let push = if pt.y < lane.top() + 20.0 { -1.0 } else if pt.y > lane.bottom() - 20.0 { 1.0 } else { 0.0 };
                st.scroll += push * 300.0 * ui.input(|i| i.stable_dt).min(0.1);
            }
        }
        if released || !down {
            if let (Some(item), Some(to), true) = (lib.carry.take(), place, released) {
                st.put(audio, item, to);
            }
        }
        return;
    }

    // ---------------- souris
    // Repères des fonds sonores, relevés d'avance pour ne pas emprunter `st` dans `hit` : point Intro, arrêt, et
    // peut-on déplacer le début ?
    let bed_marks: Vec<(Option<f32>, Option<f32>, bool)> = st
        .beds
        .iter()
        .map(|b| {
            let (t0, t1) = st.bed_span(b, &origins);
            (Some(b.lead()).filter(|l| *l > 0.0 && !b.live).map(|l| x_at(t0 + l)), (!b.endless).then(|| x_at(t1)), !b.live && b.from > 0)
        })
        .collect();
    // Point sous la souris : son étiquette d'abord, sinon la barre la plus proche.
    let hit = |pt: egui::Pos2| -> Option<(usize, Part)> {
        if bed_lane.contains(pt) {
            let edge = |i: usize, r: &Rect| {
                let (intro, stop, free) = bed_marks[i];
                if intro.is_some_and(|x| (x - pt.x).abs() <= 7.0 || bed_intro_label(*r, x, 46.0).contains(pt)) {
                    return Some(Part::BedIntro);
                }
                if stop.is_some() && (r.right() - 4.0 - pt.x).abs() <= 8.0 && pt.y > r.center().y {
                    return Some(Part::BedFade);
                }
                if (stop.unwrap_or(r.right()) - pt.x).abs() <= 7.0 {
                    Some(Part::BedTo)
                } else if free && (r.left() - pt.x).abs() <= 8.0 {
                    Some(Part::BedFrom)
                } else if free && r.x_range().contains(pt.x) {
                    Some(Part::BedTrack)
                } else {
                    None
                }
            };
            return beds.iter().enumerate().find_map(|(i, r)| Some((i, edge(i, r)?)));
        }
        let k = row_at(pt.y);
        if !lane.contains(pt) || pt.y < clips[k].top() + STRIP_H {
            return None;
        }
        // À égalité, le point passe avant le fondu, qui garde son étiquette.
        let fade = |h: &Handle| matches!(h.part, Part::Fade | Part::FadeIn);
        handles
            .iter()
            .rev()
            .find(|h| h.k == k && h.label.expand(1.0).contains(pt))
            .or_else(|| {
                handles
                    .iter()
                    .filter(|h| h.k == k && (h.x - pt.x).abs() <= 7.0)
                    .min_by(|a, b| (a.x - pt.x).abs().total_cmp(&(b.x - pt.x).abs()).then(fade(a).cmp(&fade(b))))
            })
            .map(|h| (h.k, h.part))
    };
    let clip_at = |pt: egui::Pos2| Some(row_at(pt.y)).filter(|k| lane.contains(pt) && clips[*k].x_range().contains(pt.x));
    // À défaut de point, le clip lui-même, sauf le premier qui n'a rien avant lui.
    let grab = |pt: egui::Pos2| hit(pt).or_else(|| clip_at(pt).filter(|k| *k > 0).map(|k| (k, Part::Track)));

    if let Some(part) = st.drag.map(|d| d.part).or_else(|| resp.hover_pos().and_then(|pt| hit(pt)).map(|(_, part)| part)) {
        ui.ctx().set_cursor_icon(if matches!(part, Part::Track | Part::BedTrack) { egui::CursorIcon::Grabbing } else { egui::CursorIcon::ResizeHorizontal });
    }

    if resp.drag_started_by(egui::PointerButton::Primary) {
        // Là où le bouton a été enfoncé : la souris a déjà bougé quand le glissement est reconnu.
        let shift = ui.input(|i| i.modifiers.shift);
        if let Some((pt, (mut k, mut part))) = ui.input(|i| i.pointer.press_origin()).and_then(|pt| Some((pt, grab(pt)?))) {
            // Shift+glisser (façon mAirList) : règle le Fade Out du titre précédent sans déplacer Next.
            if shift && part == Part::Track && k > 0 {
                k -= 1;
                part = Part::Fade;
            } else if shift && part == Part::End {
                part = Part::Fade;
            } else if shift && part == Part::Start && !st.rows[k].on_air {
                part = Part::FadeIn;
            }
            let bed = matches!(part, Part::BedIntro | Part::BedFrom | Part::BedTo | Part::BedTrack | Part::BedFade);
            let value = match part {
                Part::Track => st.join_at(k),
                Part::BedTrack => st.join_at(st.beds[k].from) - st.beds[k].lead(),
                Part::BedIntro => st.beds[k].lead(),
                Part::BedFrom | Part::BedTo => {
                    let (t0, t1) = st.bed_span(&st.beds[k], &origins);
                    if part == Part::BedFrom { t0 } else { t1 }
                }
                Part::BedFade => st.beds[k].fade(st.bg_fade),
                Part::Fade => st.tail(k).1 - st.fade_from(k),
                Part::FadeIn => st.rows[k].rise_len(),
                _ => st.rows[k].get(part),
            };
            if !bed {
                st.focus = k;
            }
            let loose = !bed && part == Part::Track && (st.late(k) > 0.0 || st.late(k - 1) > 0.0);
            st.drag = Some(Drag { k, part, from: t_at(pt.x), value, origin: if bed { 0.0 } else { origins[k] }, loose });
        }
    }
    if let (Some(d), true, Some(pt)) = (st.drag, resp.dragged(), resp.interact_pointer_pos()) {
        let v = d.value + t_at(pt.x) - d.from;
        match d.part {
            Part::Track => st.set_join(d.k, v),
            Part::BedTrack if d.k < st.beds.len() => st.set_bed_join(d.k, v),
            Part::BedIntro => {
                if let Some(b) = st.beds.get_mut(d.k) {
                    b.set_intro(b.item.marks.start + v);
                }
            }
            // Ses bords se calent sur les débuts de clip, comme à l'antenne.
            Part::BedFrom | Part::BedTo if d.k < st.beds.len() => st.move_bed(d.k, d.part, v),
            Part::BedFade => {
                if let Some(b) = st.beds.get_mut(d.k) {
                    let len = v.clamp(0.2, 30.0);
                    b.fade_len = len;
                    b.item.fade_out = len;
                }
            }
            _ => st.set_point(d.k, d.part, v),
        }
    }
    if resp.drag_stopped() && st.drop_drag() {
        st.replay(audio);
    }

    if resp.clicked() {
        if let Some(pt) = resp.interact_pointer_pos() {
            if lane.contains(pt) {
                st.focus = row_at(pt.y);
            }
            st.playhead = t_at(pt.x);
            if st.playing || st.autoplay {
                let ph = st.playhead;
                st.play(audio, ph);
            }
        }
    }

    // Clic droit : points et suppression.
    let ctx_id = ui.id().with("mix_ctx_pos");
    if resp.secondary_clicked() {
        if let Some(pt) = ui.input(|i| i.pointer.latest_pos()) {
            let aim = if bed_lane.contains(pt) {
                beds.iter().position(|r| r.x_range().contains(pt.x)).map(|i| Aim::Bed(i, t_at(pt.x)))
            } else {
                let del = hit(pt).filter(|(_, part)| matches!(part, Part::Intro | Part::Outro));
                del.map(|(k, _)| k).or_else(|| clip_at(pt)).map(|k| Aim::Clip(k, t_at(pt.x) - origins[k], del.map(|(_, part)| part))).or_else(|| lane.contains(pt).then(|| Aim::Lane(row_at(pt.y))))
            };
            if let Some(Aim::Clip(k, ..) | Aim::Lane(k)) = aim {
                st.focus = k;
            }
            ui.data_mut(|d| d.insert_temp(ctx_id, aim));
        }
    }
    resp.context_menu(|ui| {
        compact_menu(ui, 250.0);
        match ui.data(|d| d.get_temp::<Option<Aim>>(ctx_id)).flatten() {
            Some(Aim::Bed(i, t)) if i < st.beds.len() => {
                let (live, lead) = (st.beds[i].live, st.beds[i].lead());
                let from = st.bed_span(&st.beds[i], &origins).0;
                if menu_row(ui, (G_MARK, mark_colors()[1]), t!("Placer « Intro » ici : la voix y commence"), !live && t > from + 0.1) {
                    st.set_bed_intro(i, t);
                    st.replay(audio);
                    ui.close_menu();
                }
                if menu_row(ui, tinted(Icon::Cross), &tf!("Supprimer « {} »", tr(MARK_NAMES[1])), !live && lead > 0.0) {
                    st.beds[i].item.marks.intro = 0.0;
                    st.replay(audio);
                    ui.close_menu();
                }
                ui.separator();
                if menu_row(ui, tinted(Icon::Cross), t!("Retirer ce fond sonore"), !live && (st.beds[i].fresh || !st.keep_all)) {
                    st.remove_bed(i);
                    st.replay(audio);
                    ui.close_menu();
                }
            }
            Some(Aim::Clip(k, t, del)) if k < st.rows.len() => {
                if let Some((part, i)) = POINTS.into_iter().find(|(part, _)| Some(*part) == del) {
                    if menu_row(ui, tinted(Icon::Cross), &tf!("Supprimer « {} »", tr(MARK_NAMES[i])), true) {
                        st.rows[k].clear(part);
                        st.replay(audio);
                        ui.close_menu();
                    }
                    ui.separator();
                }
                let inside = st.rows[k].slot == Slot::Ready && t >= 0.0 && t <= st.rows[k].file;
                ui.label(RichText::new(tf!("Insérer à {}", fmt_mmss_cent(t))).font(bold(11.5)).color(ACCENT_TEXT()));
                for (part, i) in POINTS {
                    if menu_row(ui, (G_MARK, mark_colors()[i]), &tf!("Placer « {} » ici", tr(MARK_NAMES[i])), inside) {
                        st.set_point(k, part, t);
                        st.replay(audio);
                        ui.close_menu();
                    }
                }
                ui.separator();
                let ready = st.rows[k].slot == Slot::Ready && !st.rows[k].on_air;
                if st.rows[k].rise > 0.05 {
                    if menu_row(ui, tinted(Icon::Cross), t!("Supprimer le fade in"), ready) {
                        st.rows[k].rise = 0.0;
                        st.replay(audio);
                        ui.close_menu();
                    }
                } else if menu_row(ui, (G_MARK, FADE()), t!("Ajouter un fade in"), ready) {
                    st.set_point(k, Part::FadeIn, st.default_fade.max(2.0));
                    st.replay(audio);
                    ui.close_menu();
                }
                if st.rows[k].fade > 0.05 {
                    if menu_row(ui, tinted(Icon::Cross), t!("Supprimer le fade out"), true) {
                        st.rows[k].fade = 0.0;
                        st.replay(audio);
                        ui.close_menu();
                    }
                } else {
                    let room = st.rows[k].file - st.fade_from(k);
                    if menu_row(ui, (G_MARK, FADE()), t!("Ajouter un fade out"), st.rows[k].overlaps() && room > 0.1) {
                        st.set_point(k, Part::Fade, st.default_fade.max(2.0));
                        st.replay(audio);
                        ui.close_menu();
                    }
                }
                ui.separator();
                if let Some(at) = st.refrains.get(k).copied().filter(|_| crate::refrain::may_have(&st.rows[k].item)) {
                    let ic = tinted(Icon::Refrain);
                    if menu_row(ui, ic, t!("Découper le refrain"), ready && at.is_some()) {
                        st.cut_refrain(k, at.unwrap());
                        st.replay(audio);
                        ui.close_menu();
                    }
                    if menu_row(ui, ic, t!("Ajouter le refrain avant"), k >= st.first() && at.is_some()) {
                        st.add_refrain(k, at.unwrap());
                        st.replay(audio);
                        ui.close_menu();
                    }
                    ui.separator();
                }
                if let Some(Some(differs)) = st.sheets.get(k).copied() {
                    if menu_row(ui, tinted(Icon::Save), t!("Remplacer les points de la fiche"), st.sheet_keys.get(k).copied().unwrap_or(Key(true)).when(differs)) {
                        st.to_sheet = Some(k);
                        ui.close_menu();
                    }
                    ui.separator();
                }
                if st.can_rec {
                    st.rec_menu(ui, k, Some(t));
                    ui.separator();
                }
                let (kind, over) = (st.rows[k].item.kind, st.rows[k].item.on_bed());
                if spot_like(kind) || (kind == ItemKind::Song && (over || !st.beds.is_empty())) {
                    let label = if over { t!("Arrêter le fond sonore à ce clip") } else { t!("Passer sur le fond sonore (superposition)") };
                    if menu_row(ui, tinted(Icon::Bed), label, ready) {
                        // Une chanson ou un jingle garde sa nature : seul le fond sonore est concerné.
                        let it = &mut st.rows[k].item;
                        match kind {
                            ItemKind::File if !over => it.kind = ItemKind::Overlay,
                            ItemKind::Overlay => it.kind = ItemKind::File,
                            _ => {}
                        }
                        it.over_bed = !over && it.kind != ItemKind::Overlay;
                        st.beds.iter_mut().filter(|b| b.to == k).for_each(|b| b.cut = false);
                        st.rows[k].item.stop_bed = false;
                        st.fit_beds();
                        st.replay(audio);
                        ui.close_menu();
                    }
                    ui.separator();
                }
                if menu_row(ui, tinted(Icon::Cross), t!("Retirer ce clip"), st.can_remove(k)) {
                    st.remove(k);
                    st.replay(audio);
                    ui.close_menu();
                }
            }
            // Pendant une prise, rien à ajouter.
            Some(Aim::Lane(k)) if k < st.rows.len() && st.can_rec => st.rec_menu(ui, k, None),
            _ => small_label(ui, t!("Rien à cet endroit")),
        }
    });

    // Barre de défilement horizontale en bas de la timeline lorsque la vue est zoomée.
    let (ext_lo, ext_hi) = st.extent();
    let total = (ext_hi - ext_lo).max(0.1);
    let (vz0, vz1) = st.view;
    let vspan = (vz1 - vz0).max(0.1);
    if vspan < total * 0.999 {
        let sb_rect = Rect::from_min_size(pos2(rect.left(), rect.bottom() - 10.0), vec2(w, 10.0));
        let sb_resp = ui.interact(sb_rect, ui.id().with("mix_hscroll"), Sense::click_and_drag());
        let sp = ui.painter();
        sp.rect_filled(sb_rect, 5.0, CARD());
        let frac = (vspan / total).clamp(0.04, 1.0) as f32;
        let thumb_w = (frac * w).max(32.0);
        let left_frac = ((vz0 - ext_lo) / total).clamp(0.0, 1.0) as f32;
        let thumb_x = (sb_rect.left() + left_frac * w).min(sb_rect.right() - thumb_w);
        let thumb = Rect::from_min_size(pos2(thumb_x, sb_rect.top()), vec2(thumb_w, 10.0));
        let thumb_col = if sb_resp.hovered() || sb_resp.dragged() { ACCENT_TEXT() } else { MUTED() };
        sp.rect_filled(thumb, 5.0, thumb_col);
        if sb_resp.clicked() || sb_resp.dragged() {
            if let Some(pt) = sb_resp.interact_pointer_pos() {
                let f = ((pt.x - sb_rect.left()) / w).clamp(0.0, 1.0) as f64;
                let nz0 = ext_lo + f * total - vspan * 0.5;
                st.show_range(nz0, nz0 + vspan);
            }
        }
    }
}

/// Forme d'onde au volume réellement diffusé, devant le fichier entier en fantôme.
#[allow(clippy::too_many_arguments)]
fn faded_wave(p: &egui::Painter, r: Rect, peaks: &[f32], from: f64, to: f64, played: f64, done: Color32, todo: Color32, gain: impl Fn(f64) -> f64) {
    widgets::waveform(p, r, peaks, from, to, 0.0, FAINT(), FAINT().gamma_multiply(0.45));
    let cols = r.width().max(1.0) as usize;
    let rate = crate::audio::PEAKS_PER_SEC;
    for x in 0..cols {
        let t = |x: usize| from + (to - from) * x as f64 / cols as f64;
        let i0 = (t(x) * rate) as usize;
        if i0 >= peaks.len() {
            break;
        }
        let i1 = ((t(x + 1) * rate) as usize).max(i0 + 1).min(peaks.len());
        let g = gain(t(x)) as f32;
        let h = peaks[i0..i1].iter().cloned().fold(0.0f32, f32::max) * r.height() * 0.5 * g;
        if g > 0.0 {
            let (px, mid) = (r.left() + x as f32 + 0.5, r.center().y);
            let h = h.max(0.5);
            p.line_segment([pos2(px, mid - h), pos2(px, mid + h)], Stroke::new(1.0_f32, if t(x) < played { done } else { todo }));
        }
    }
}

/// Règle de temps, et repères verticaux à travers toutes les pistes jusqu'à `bottom`.
fn ruler(ui: &Ui, r: Rect, bottom: f32, (z0, z1): (f64, f64)) {
    let grid = ui.painter_at(r.with_max_y(bottom));
    let p = ui.painter_at(r);
    let px = r.width() as f64 / (z1 - z0).max(0.01);
    let step = [1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0].into_iter().find(|s| s * px >= 80.0).unwrap_or(600.0);
    let mut t = (z0 / step).ceil().max(0.0) * step;
    while t <= z1 {
        let x = r.left() + ((t - z0) * px) as f32;
        grid.vline(x, r.bottom()..=bottom, Stroke::new(1.0_f32, LINE().gamma_multiply(0.45)));
        p.line_segment([pos2(x, r.top()), pos2(x, r.top() + 6.0)], Stroke::new(1.0_f32, FAINT()));
        p.text(pos2(x + 4.0, r.center().y), Align2::LEFT_CENTER, fmt_ms(t), mono(10.0), MUTED());
        t += step;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chanson() -> Song {
        let marks = Marks { start: 1.0, intro: 10.0, refrain_in: 40.0, refrain_out: 60.0, outro: 80.0, end: 100.0, fade_in: 0.0 };
        Song { id: 7, title: "A".into(), path: "a.mp3".into(), marks, fade_out: 2.0, ..Default::default() }
    }

    #[test]
    fn remplacer_les_points_de_la_fiche() {
        let s = chanson();
        let mut db = Database::default();
        db.songs = vec![s.clone()];
        db.queue = (1..=3).map(|uid| PlaylistItem::from_song(&s, uid)).collect();
        // Le troisième passage a déjà été réglé à la main.
        db.queue[2].marks.end = 90.0;
        let mut r = MixRow::new(db.queue[0].clone(), 0, false);
        r.file = 110.0;
        assert_eq!(sheet_differs(&db, &r), Some(false));
        r.set(Part::Start, 3.0);
        r.set(Part::End, 95.0);
        r.clear(Part::Outro);
        r.fade = 4.0;
        r.rise = 3.0;
        assert_eq!(sheet_differs(&db, &r), Some(true));
        update_sheet(&mut db, &r, &[1], crate::model::May::ALL).unwrap();
        let voulu = Marks { start: 3.0, outro: 0.0, end: 95.0, fade_in: 3.0, ..s.marks.clone() };
        assert_eq!((&db.songs[0].marks, db.songs[0].fade_out), (&voulu, 4.0));
        assert_eq!(sheet_differs(&db, &r), Some(false));
        // Le clip du mix attend « Appliquer », le deuxième passage suit, le troisième est gardé.
        assert_eq!(db.queue[0].marks, s.marks);
        assert_eq!((&db.queue[1].marks, db.queue[1].fade_out), (&voulu, 4.0));
        assert_eq!(db.queue[2].marks.end, 90.0);
        // Chanson aléatoire déjà tirée au sort : elle garde sa règle, mais elle a une fiche.
        r.item.rule = Some(Default::default());
        assert_eq!(sheet_differs(&db, &r), Some(false));
        let tirage = PlaylistItem { rule: Some(Default::default()), ..Default::default() };
        assert_eq!(sheet_differs(&db, &MixRow::new(tirage, 0, false)), None);
        r.item.rule = None;
        // Hors de la base : pas de fiche.
        r.item.song_id = None;
        r.item.path = "b.mp3".into();
        assert_eq!(sheet_differs(&db, &r), None);
    }

    #[test]
    fn refrain_et_passer_l_intro_ne_vont_pas_dans_la_fiche() {
        let s = chanson();
        let mut db = Database::default();
        db.songs = vec![s.clone()];
        let mut it = PlaylistItem::from_song(&s, 1);
        it.marks.start = 10.0;
        let mut r = MixRow::new(it.clone(), 0, true);
        r.file = 110.0;
        assert_eq!(sheet_differs(&db, &r), Some(false));
        r.set(Part::End, 95.0);
        assert_eq!(r.sheet(&s.marks, 2.0).0, Marks { end: 95.0, ..s.marks.clone() });
        it.marks = Marks { start: 40.0, intro: 0.0, outro: 0.0, end: 60.0, ..s.marks.clone() };
        assert_eq!(sheet_differs(&db, &MixRow::new(it, 0, true)), Some(false));
    }

    #[test]
    fn decouper_le_refrain() {
        let s = chanson();
        let mut db = Database::default();
        db.songs = vec![s.clone()];
        let song = PlaylistItem { on_end: vec![Command::StopBed], rule: Some(Default::default()), note: "Pop".into(), ..PlaylistItem::from_song(&s, 2) };
        let rows = vec![MixRow::new(PlaylistItem::from_song(&s, 1), 0, true), MixRow { file: 110.0, ..MixRow::new(song.clone(), 1, false) }];
        let mut m = MixEditorState::new(rows, 1, &Settings::default());
        m.remember();
        let at = crate::refrain::of(&db, &m.rows[1].item).unwrap();
        m.cut_refrain(1, at);
        m.remember();
        let r = &m.rows[1];
        assert_eq!((r.uid, r.idx, r.fresh, r.start, r.end, r.file, m.past.len()), (2, 1, false, 40.0, 60.0, 110.0, 1));
        // Ses points ne vont pas dans la fiche.
        assert_eq!(sheet_differs(&db, r), None);
        // Étiré, puis appliqué à la ligne de la playlist, qui garde ses actions.
        m.set_point(1, Part::End, 63.0);
        let mut it = song.clone();
        m.rows[1].write(&mut it);
        assert_eq!((it.uid, it.kind, it.song_id, it.refrain, it.rule.is_none(), it.note.as_str()), (2, ItemKind::File, None, true, true, ""));
        assert_eq!((it.marks, it.on_end), (Marks { start: 40.0, end: 63.0, ..Default::default() }, song.on_end.clone()));
        // Une chanson accélérée retrouve sa vitesse : les bornes sont celles du fichier.
        m.rows[1] = MixRow::new(PlaylistItem { speed: 1.1, ..song.clone() }, 1, false);
        m.cut_refrain(1, at);
        assert_eq!((m.rows[1].speed, m.rows[1].start, m.rows[1].end), (1.0, 40.0, 60.0));
        // Avant la chanson, mais jamais avant ce qui est à l'antenne.
        m.rows[1] = MixRow::new(song.clone(), 1, false);
        m.add_refrain(1, at);
        assert_eq!(m.rows[1].file, 100.0);
        assert_eq!(m.rows.iter().map(|r| (r.fresh, r.item.refrain, r.start)).collect::<Vec<_>>(), [(false, false, 1.0), (true, true, 40.0), (false, false, 1.0)]);
    }

    #[test]
    fn fiche_d_un_jingle() {
        let mut db = Database::default();
        db.jingles = vec![Jingle { id: 3, path: "J.wav".into(), marks: Marks { end: 5.0, ..Default::default() }, ..Default::default() }];
        let mut r = MixRow::new(crate::send::jingle_item(&db.jingles[0], 1), 0, false);
        r.item.path = "j.wav".into();
        r.set(Part::End, 4.0);
        assert_eq!(update_sheet(&mut db, &r, &[1], crate::model::May::ALL).unwrap().0, Sheet::Jingle(0));
        assert_eq!(db.jingles[0].marks.end, 4.0);
    }

    fn mix(kinds: &[ItemKind], fade: f64) -> MixEditorState {
        let rows = kinds
            .iter()
            .enumerate()
            .map(|(i, kind)| {
                let marks = Marks { end: 100.0, outro: 90.0, ..Default::default() };
                let mut r = MixRow::new(PlaylistItem { uid: i as u64 + 1, kind: *kind, marks, fade_out: fade, ..Default::default() }, i, false);
                r.file = 110.0;
                r
            })
            .collect();
        MixEditorState::new(rows, 1, &Settings::default())
    }

    #[test]
    fn la_piste_sortante_continue_apres_next() {
        // Avec fondu : il part à Next. Sans fondu : jusqu'au bout du fichier.
        assert_eq!(mix(&[ItemKind::Song, ItemKind::Song], 4.0).tail(0), (4.0, 104.0));
        assert_eq!(mix(&[ItemKind::Song, ItemKind::Song], 0.0).tail(0), (0.0, 110.0));
        // Un fondu plus long que le fichier s'arrête avec lui.
        assert_eq!(mix(&[ItemKind::Song, ItemKind::Song], 14.0).tail(0), (14.0, 110.0));
    }

    #[test]
    fn sous_une_voix_le_fondu_part_a_l_outro() {
        assert_eq!(mix(&[ItemKind::Song, ItemKind::VoiceTrack], 4.0).tail(0), (4.0, 94.0));
        let mut m = mix(&[ItemKind::Song, ItemKind::VoiceTrack], 0.0);
        m.rows[1].end = 6.0;
        // Sans fondu : jusqu'au bout du fichier, simplement baissée.
        assert_eq!(m.tail(0), (0.0, 110.0));
        // La voix elle-même va au bout de son fichier ; son fondu, s'il y en a un, part à Next.
        assert_eq!(m.tail(1), (0.0, 110.0));
        m.rows[1].fade = 2.0;
        assert_eq!(m.tail(1), (2.0, 8.0));
    }

    /// Un refrain sur lequel on parle continue jusqu'à son Next, ou jusqu'au départ de la chanson suivante.
    #[test]
    fn sous_une_voix_un_refrain_va_jusqu_a_next() {
        let mut m = mix(&[ItemKind::File, ItemKind::VoiceTrack, ItemKind::Song], 4.0);
        assert_eq!(m.tail(0), (4.0, 94.0));
        m.rows[0].item.refrain = true;
        (m.rows[1].outro, m.rows[1].end) = (0.0, 30.0);
        assert_eq!(m.tail(0), (4.0, 104.0));
        m.rows[1].end = 6.0;
        assert_eq!(m.tail(0), (4.0, 100.0));
        // Deux voix de suite : la seconde ne l'éteint pas.
        let mut m = mix(&[ItemKind::File, ItemKind::VoiceTrack, ItemKind::VoiceTrack, ItemKind::Song], 4.0);
        m.rows[0].item.refrain = true;
        for k in [1, 2] {
            (m.rows[k].outro, m.rows[k].end) = (0.0, 3.0);
        }
        assert_eq!(m.tail(0), (4.0, 100.0));
    }

    /// Une deuxième voix demandée depuis l'enregistreur : la première reste, et « Défaire » la retire.
    #[test]
    fn deux_voix_de_suite_depuis_l_enregistreur() {
        let mut m = mix(&[ItemKind::Song, ItemKind::Song, ItemKind::Song], 2.0);
        let voix = || PlaylistItem { uid: VOICE_UID, kind: ItemKind::VoiceTrack, marks: Marks { end: 10.0, ..Default::default() }, ..Default::default() };
        m.insert(voix(), 1);
        m.settle_first(1);
        assert!(m.rows.len() == 4 && m.rows[1].fresh && m.rows[1].uid == 0 && m.past.len() == 1);
        m.insert_at(voix(), 3, true);
        assert_eq!(m.rows.iter().filter(|r| r.uid == VOICE_UID).count(), 1);
        m.abandon(3, None);
        let (audio, _out) = Audio::offline(8000);
        m.undo(&audio);
        assert!(m.rows.len() == 3 && m.rows.iter().all(|r| r.item.kind == ItemKind::Song));
    }

    /// Sans fondu, la chanson reste baissée après la voix, même si l'écoute part après elle.
    /// Départs de la voix et de la chanson qui la suit, sur la timeline.
    fn departs(m: &MixEditorState) -> (f64, f64) {
        let o = m.origins();
        let c = |v: f64| (v * 100.0).round() / 100.0;
        (c(o[1] + m.rows[1].start), c(o[2] + m.rows[2].start))
    }

    #[test]
    fn la_chanson_peut_partir_avant_la_voix() {
        let mut m = mix(&[ItemKind::Song, ItemKind::VoiceTrack, ItemKind::Song], 4.0);
        (m.rows[1].end, m.rows[1].outro, m.rows[2].start) = (8.0, 0.1, 15.0);
        assert_eq!(departs(&m), (90.0, 90.1));
        // On tire le Début de la chanson vers la gauche : elle part plus tôt, la voix ne bouge pas.
        m.drag = Some(Drag { k: 2, part: Part::Start, from: 0.0, value: 15.0, origin: m.origins()[2], loose: false });
        m.set_point(2, Part::Start, 10.0);
        assert!(m.drop_drag() && m.drag.is_none());
        assert_eq!(departs(&m), (90.0, 85.1));
        // La sortante s'éteint au départ de la chanson, pas de la voix.
        assert!((m.fade_from(0) - 85.1).abs() < 0.01);
        // La voix se déplace alors seule, même en repassant devant la chanson.
        let grab = |k| Some(Drag { k, part: Part::Track, from: 0.0, value: 0.0, origin: 0.0, loose: true });
        m.drag = grab(1);
        for (v, late) in [(88.0, true), (84.0, false), (87.0, true)] {
            m.set_join(1, v);
            assert_eq!((departs(&m), m.late(1) > 0.0), ((v, 85.1), late));
        }
        // La chanson aussi.
        m.drag = grab(2);
        m.set_join(2, 3.0);
        assert_eq!(departs(&m), (87.0, 90.0));
        m.set_join(2, -4.0);
        assert_eq!(departs(&m), (87.0, 83.0));
        m.drag = None;
        // Relu tel quel après « Appliquer ».
        let mut it = m.rows[1].item.clone();
        m.rows[1].write(&mut it);
        assert!((it.late - 4.0).abs() < 0.001 && MixRow::new(it, 1, false).late == m.rows[1].late);
        m.focus = 2;
        m.restore_joint();
        assert_eq!((m.rows[0].outro, m.rows[1].outro, m.rows[1].late, m.rows[2].start), (90.0, 90.0, 0.0, 0.0));
    }

    #[test]
    fn sans_fondu_la_piste_reste_baissee() {
        let path = dent_de_scie("baisse");
        let (audio, mut out) = Audio::offline(8000);
        let mut m = mix(&[ItemKind::Song, ItemKind::VoiceTrack, ItemKind::Song], 0.0);
        for r in &mut m.rows {
            r.item.path = path.clone();
        }
        (m.rows[1].outro, m.rows[1].end, m.rows[1].file) = (0.0, 1.0, 1.0);
        m.bg_fade = 0.1;
        // La voix va de 90 à 91 s, puis la chanson suivante démarre.
        for from in [89.8, 92.0] {
            m.play(&audio, from);
            ecoute(&mut m, &audio, &mut out, 1.6);
            assert!(m.playhead > 91.2);
            assert_eq!((m.voices[0].duck, m.voices[2].duck), (1.0, 0.0));
        }
        // Avant la voix, volume normal.
        m.play(&audio, 80.0);
        ecoute(&mut m, &audio, &mut out, 0.2);
        assert_eq!(m.voices[0].duck, 0.0);
        m.stop_preview();
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn reglages_et_retablissement() {
        let mut m = mix(&[ItemKind::Song, ItemKind::Song], 2.0);
        m.set_join(1, 95.0);
        m.set_point(0, Part::Fade, 3.0);
        assert_eq!((m.join_at(1), m.tail(0)), (95.0, (3.0, 98.0)));
        m.restore_joint();
        assert_eq!((m.join_at(1), m.tail(0)), (100.0, (2.0, 102.0)));
        // À l'antenne, le départ reste devant la position en cours.
        m.rows[0].on_air = true;
        m.air = Some((0, 97.0));
        m.set_join(1, 50.0);
        assert_eq!(m.join_at(1), 98.0);
    }

    #[test]
    fn fondu_d_entree() {
        let mut m = mix(&[ItemKind::Song, ItemKind::Song], 2.0);
        assert_eq!(m.gain_at(1, 0.0), 1.0);
        m.set_point(1, Part::Start, 5.0);
        m.set_point(1, Part::FadeIn, 4.0);
        // Il monte à partir du Début, et le suit quand on le déplace.
        assert!(m.gain_at(1, 5.0) < 0.001 && (m.gain_at(1, 7.0) - 0.5).abs() < 0.001 && m.gain_at(1, 9.0) == 1.0);
        m.set_point(1, Part::Start, 10.0);
        assert!(m.gain_at(1, 10.0) < 0.001 && m.gain_at(1, 14.0) == 1.0);
        let mut it = m.rows[1].item.clone();
        m.rows[1].write(&mut it);
        assert_eq!((it.marks.start, it.marks.fade_in), (10.0, 4.0));
        m.focus = 1;
        m.restore_joint();
        assert_eq!((m.rows[1].start, m.rows[1].rise), (0.0, 0.0));
        // À l'antenne, l'entrée est déjà passée.
        m.rows[0].on_air = true;
        m.set_point(0, Part::FadeIn, 4.0);
        assert_eq!(m.rows[0].rise, 0.0);
    }

    /// Agenda : chanson, fond sonore (intro de 2 s), voix, virgule, voix, chanson.
    fn agenda() -> (Vec<PlaylistItem>, MixEditorState) {
        let it = |uid, kind, end: f64| PlaylistItem { uid, kind, path: format!("{uid}.mp3"), marks: Marks { end, ..Default::default() }, ..Default::default() };
        let mut bed = it(2, ItemKind::Bed, 60.0);
        bed.marks.intro = 2.0;
        let l = vec![it(1, ItemKind::Song, 100.0), bed, it(3, ItemKind::VoiceTrack, 10.0), it(4, ItemKind::Overlay, 3.0), it(5, ItemKind::VoiceTrack, 8.0), it(6, ItemKind::Song, 90.0), it(7, ItemKind::Song, 90.0)];
        let (at, n) = whole_bed(&l, 4, 1);
        assert_eq!((at, n), (1, 4), "tout l'agenda est montré");
        let mut rows = vec![MixRow::new(l[0].clone(), 0, false)];
        rows.extend(l.iter().enumerate().skip(at).filter(|(_, i)| timed(i)).take(n).map(|(i, x)| MixRow::new(x.clone(), i, false)));
        let mut m = MixEditorState::new(rows, 1, &Settings::default());
        m.adopt_beds(&l, None);
        (l, m)
    }
    fn starts(m: &MixEditorState) -> Vec<f64> {
        m.origins().iter().zip(&m.rows).map(|(o, r)| ((o + r.start) * 100.0).round() / 100.0).collect()
    }

    #[test]
    fn agenda_avec_fond_et_virgules() {
        let (l, mut m) = agenda();
        // La voix attend la fin de l'intro ; le fond tient sous la virgule et s'arrête à la chanson.
        assert_eq!(starts(&m), [0.0, 102.0, 112.0, 115.0, 123.0]);
        assert_eq!((m.beds.len(), m.bed_span(&m.beds[0], &m.origins()), m.beds[0].endless), (1, (100.0, 123.0), false));
        assert_eq!((m.fade_from(0), m.beds[0].to), (100.0, 4));
        let duck = (0.2, 1.0, FadeCurve::Linear);
        assert_eq!((bed_gain(1.0, 2.0, duck), bed_gain(3.0, 2.0, duck), bed_gain(0.0, 0.0, duck)), (1.0, 0.2, 0.2));
        // Mêmes heures que dans la playlist.
        let adv: Vec<f64> = (0..5).map(|i| crate::app::advance(&l[i], &l[i + 1..])).collect();
        assert_eq!(adv, [100.0, 2.0, 10.0, 3.0, 8.0]);

        // Fond de 60 s dont l'intro finit à 2 s : au bout, il reprend à 2 s.
        assert_eq!([59.0, 60.0, 61.0, 118.0, 119.0].map(|t| m.bed_pos(0, t)), [59.0, 2.0, 3.0, 2.0, 3.0]);

        // Tirer la voix ou l'Intro règle l'intro ; tirer le fond déplace le Next de la chanson.
        m.set_join(1, 105.0);
        assert_eq!((m.beds[0].item.marks.intro, starts(&m)[1]), (5.0, 105.0));
        m.set_bed_intro(0, 103.0);
        m.set_bed_join(0, 90.0);
        assert_eq!((m.rows[0].end, starts(&m)[1]), (90.0, 93.0));
        m.restore_joint();
        assert_eq!(starts(&m)[1], 102.0);

        // Une voix de plus après la virgule ou en fin d'agenda reste sur le fond ; un fichier y devient une virgule.
        let new = |kind| PlaylistItem { kind, marks: Marks { end: 4.0, ..Default::default() }, ..Default::default() };
        m.insert(new(ItemKind::File), 4);
        assert_eq!((m.rows[4].item.kind, m.beds[0].to), (ItemKind::File, 4), "au bord : il arrête le fond");
        m.rows[4].item.kind = ItemKind::Overlay;
        m.fit_beds();
        m.insert(new(ItemKind::VoiceTrack), 5);
        m.insert(new(ItemKind::VoiceTrack), 1);
        m.insert(new(ItemKind::File), 2);
        assert_eq!((m.beds[0].from, m.beds[0].to, m.rows[2].item.kind), (1, 8, ItemKind::Overlay));
        // Un jingle, lui, l'arrête ; une fois retiré, le fond reprend.
        m.insert(new(ItemKind::Jingle), 3);
        assert_eq!(m.beds[0].to, 3);
        m.remove(3);
        assert_eq!((m.beds[0].to, m.beds[0].endless), (8, false));
        // Arrêté avant à la main, jamais après la chanson.
        let t = starts(&m)[4];
        m.move_bed(0, Part::BedTo, t);
        assert_eq!((m.beds[0].to, m.beds[0].cut), (4, true));
        m.move_bed(0, Part::BedTo, 1e6);
        assert_eq!((m.beds[0].to, m.beds[0].cut), (8, false));
        // Il ne remonte pas sous la chanson d'avant.
        m.move_bed(0, Part::BedFrom, 0.0);
        assert_eq!(m.beds[0].from, 1);
    }

    /// Les flèches vont jusqu'aux deux bouts de la playlist, sans toucher à ce qui est déjà réglé.
    #[test]
    fn suivre_toute_la_playlist() {
        let it = |uid, kind| PlaylistItem { uid, kind, path: format!("{uid}.mp3"), marks: Marks { end: 100.0, ..Default::default() }, ..Default::default() };
        let song = |uid| it(uid, ItemKind::Song);
        let stop = PlaylistItem { command: Some(Command::StopBed), ..it(8, ItemKind::Command) };
        // Chansons 1 à 3, puis 4, un agenda (fond 5, voix 6 et 7, arrêt 8, voix 9), et les chansons 10 et 11.
        let l = vec![song(1), song(2), song(3), it(20, ItemKind::Comment), song(4), it(5, ItemKind::Bed), it(6, ItemKind::VoiceTrack), it(7, ItemKind::VoiceTrack), stop, it(9, ItemKind::VoiceTrack), song(10), song(11)];
        let rows = vec![MixRow::new(l[2].clone(), 2, false), MixRow::new(l[4].clone(), 4, false)];
        let mut m = MixEditorState::new(rows, 1, &Settings::default());
        m.adopt_beds(&l, None);
        m.remember();
        let uids = |m: &MixEditorState| m.rows.iter().map(|r| r.uid).collect::<Vec<_>>();
        // Un réglage, puis la suite : l'agenda vient en entier, son fond s'arrête à l'ordre d'arrêt.
        m.rows[1].end = 90.0;
        m.remember();
        assert_eq!(m.extend(&l, None, None, false), 4);
        assert_eq!((uids(&m), m.rows[1].end), (vec![3, 4, 6, 7, 9, 10], 90.0));
        assert_eq!((m.beds.len(), m.beds[0].from, m.beds[0].to, m.beds[0].cut, m.absorbed.clone()), (1, 2, 4, true, vec![8]));
        assert_eq!((m.extend(&l, None, None, false), m.extend(&l, None, None, false)), (1, 0));
        // Vers le début : rien ne bouge à l'écran, les fonds restent sous leurs voix.
        let (span, bed) = (m.view.1 - m.view.0, m.bed_span(&m.beds[0], &m.origins()));
        assert_eq!((m.extend(&l, None, None, true), m.focus), (1, 2));
        assert_eq!((m.view, m.beds[0].from), ((100.0, 100.0 + span), 3));
        assert!((m.bed_span(&m.beds[0], &m.origins()).0 - bed.0 - 100.0).abs() < 0.001);
        // À l'antenne, le titre en cours passe avant le premier de la liste.
        assert_eq!((m.extend(&l, None, None, true), m.beyond(&l, None, true).is_none()), (1, true));
        let air = song(99);
        assert_eq!((m.extend(&l, Some(&air), None, true), m.rows[0].on_air, m.rows.len()), (1, true, 10));
        // Avancer n'est pas un changement : un seul « Défaire », qui garde toutes les pistes.
        m.remember();
        assert_eq!(m.past.len(), 1);
        let (audio, _out) = Audio::offline(8000);
        m.undo(&audio);
        assert_eq!((uids(&m), m.rows[4].end, m.beds.len()), (vec![99, 1, 2, 3, 4, 6, 7, 9, 10, 11], 100.0, 1));
        // Un clip retiré ne revient pas.
        m.remove(9);
        assert!(m.beyond(&l, None, false).is_none());
    }

    /// La playlist avance pendant qu'on règle : la suite reste la bonne.
    #[test]
    fn suivre_une_playlist_qui_avance() {
        let song = |uid| PlaylistItem { uid, kind: ItemKind::Song, path: format!("{uid}.mp3"), marks: Marks { end: 100.0, ..Default::default() }, ..Default::default() };
        let l: Vec<_> = (1..=5).map(song).collect();
        let mut m = MixEditorState::new(vec![MixRow::new(l[0].clone(), 0, false), MixRow::new(l[1].clone(), 1, false)], 1, &Settings::default());
        assert_eq!(m.extend(&l[1..], Some(&l[0]), None, false), 1);
        assert_eq!((m.rows[2].uid, m.rows[2].idx), (3, 1));
        // Le dernier clip affiché passe à l'antenne.
        assert_eq!((m.extend(&l[3..], Some(&l[2]), None, false), m.rows[3].uid), (1, 4));
        assert!(m.beyond(&l[4..], Some(&song(77)), false).is_none(), "plus aucun repère");
    }

    #[test]
    fn fond_pose_seul_ou_deja_a_l_antenne() {
        // Playlist qui commence par le fond.
        let (l, _) = agenda();
        let l = &l[1..];
        let rows = |on_air| (1..5).map(|i| MixRow::new(l[i].clone(), i, on_air && i == 1)).collect::<Vec<_>>();
        let mut m = MixEditorState::new(rows(false), 0, &Settings::default());
        m.adopt_beds(l, None);
        assert_eq!((m.beds.len(), m.bed_span(&m.beds[0], &m.origins()), m.extent().0), (1, (-2.0, 21.0), -2.0));
        // Déjà parti sous la voix à l'antenne : montré, jamais retiré ni déplacé.
        let mut m = MixEditorState::new(rows(true), 0, &Settings::default());
        m.adopt_beds(&l[2..], Some(&l[0]));
        assert_eq!((m.beds.len(), m.beds[0].live, m.beds[0].to, m.beds[0].lead()), (1, true, 3, 0.0));
        // Fichier déjà réglé : son intro revient. Il se pose sous la voix, pas sous la chanson.
        let (_, mut m) = agenda();
        m.remove_bed(0);
        m.presets.insert("fond.mp3".into(), crate::model::BedPreset { marks: Marks { intro: 1.5, end: 30.0, ..Default::default() }, volume: 80, ..Default::default() });
        m.put_bed(PlaylistItem { path: "C:/x/Fond.mp3".into(), marks: Marks { end: 30.0, ..Default::default() }, ..Default::default() }, 0);
        assert_eq!((m.beds[0].from, m.beds[0].to, m.beds[0].lead(), m.beds[0].item.volume), (1, 4, 1.5, 80));
    }

    /// Fichier dont la valeur des échantillons donne la position (dent de scie de 10 s).
    fn dent_de_scie(name: &str) -> String {
        let p = std::env::temp_dir().join(format!("rtone-{}-{name}.wav", std::process::id()));
        let spec = hound::WavSpec { channels: 2, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(&p, spec).unwrap();
        for i in 0..8000 * 110 {
            let v = 4000 + (i % 80000) * 16000 / 80000;
            w.write_sample(v as i16).unwrap();
            w.write_sample(v as i16).unwrap();
        }
        w.finalize().unwrap();
        p.to_string_lossy().to_string()
    }

    /// Position entendue (modulo 10 s) d'après un échantillon.
    fn entendu(v: f32) -> f64 {
        (v as f64 * 32768.0 - 4000.0) / 1600.0
    }

    /// Fait tourner l'écoute en temps réel et rend les échantillons sortis.
    fn ecoute(m: &mut MixEditorState, audio: &Audio, out: &mut rodio::dynamic_mixer::DynamicMixer<f32>, secs: f64) -> Vec<f32> {
        let (t, mut got) = (Instant::now(), vec![]);
        while t.elapsed().as_secs_f64() < secs {
            m.tick(audio);
            let want = (t.elapsed().as_secs_f64() * 8000.0) as usize;
            while got.len() < want {
                got.push(out.next().unwrap_or(0.0));
                out.next();
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        got
    }

    #[test]
    fn deplacer_pendant_l_ecoute_ne_coupe_pas_le_son() {
        let path = dent_de_scie("deplace");
        let (audio, mut out) = Audio::offline(8000);
        let mut m = mix(&[ItemKind::Song, ItemKind::Song], 0.0);
        for r in &mut m.rows {
            r.item.path = path.clone();
            r.item.volume = 100;
            r.outro = 0.0;
        }
        m.play(&audio, 63.0);
        ecoute(&mut m, &audio, &mut out, 0.6);
        let ici = |m: &MixEditorState, k: usize| (m.playhead - m.origins()[k]) % 10.0;
        let v = *ecoute(&mut m, &audio, &mut out, 0.2).last().unwrap();
        assert!((entendu(v) - ici(&m, 0)).abs() < 0.08, "{} / {}", entendu(v), ici(&m, 0));

        // La piste suivante bouge : celle qui joue n'est pas touchée.
        m.set_join(1, 90.0);
        m.replay(&audio);
        let s = ecoute(&mut m, &audio, &mut out, 0.3);
        assert!(s.windows(2).all(|w| (w[1] - w[0]).abs() < 0.001), "son interrompu");

        // Seule en lecture, la piste qu'on déplace continue, et la tête la suit.
        m.rows[0].fade = 1.0;
        m.play(&audio, 120.0);
        ecoute(&mut m, &audio, &mut out, 0.6);
        let ph = m.playhead;
        m.set_join(1, 87.0);
        m.replay(&audio);
        assert!((m.playhead - (ph - 3.0)).abs() < 0.001);
        let s = ecoute(&mut m, &audio, &mut out, 0.4);
        assert!(s.windows(2).all(|w| (w[1] - w[0]).abs() < 0.001), "son interrompu");
        assert!((entendu(*s.last().unwrap()) - ici(&m, 1)).abs() < 0.08);

        // Reprise ailleurs : jamais de silence entre l'ancien son et le nouveau.
        m.play(&audio, 31.0);
        let s = ecoute(&mut m, &audio, &mut out, 0.6);
        assert!(s.iter().all(|v| *v > 0.05), "silence");
        assert!((entendu(*s.last().unwrap()) - ici(&m, 0)).abs() < 0.08);

        // Deux pistes ensemble : la seconde se recale, la première continue.
        m.rows[0].fade = 0.0;
        m.set_join(1, 80.0);
        m.play(&audio, 82.0);
        ecoute(&mut m, &audio, &mut out, 0.5);
        m.set_join(1, 81.0);
        m.replay(&audio);
        let s = ecoute(&mut m, &audio, &mut out, 0.6);
        assert!(s.iter().all(|v| *v > 0.1), "silence");
        // Somme des deux positions : 4000 de trop dans `entendu`.
        let somme = entendu(*s.last().unwrap()) - 2.5;
        assert!((somme - ici(&m, 0) - ici(&m, 1)).abs() < 0.16, "{somme}");
        // L'entrée de la piste suivante, préparée à l'avance, tombe à l'heure.
        m.play(&audio, 79.5);
        let s = ecoute(&mut m, &audio, &mut out, 2.2);
        assert!((entendu(*s.last().unwrap()) - 2.5 - ici(&m, 0) - ici(&m, 1)).abs() < 0.16);
        m.stop_preview();
        let _ = std::fs::remove_file(path);
    }

    /// Du clic au son, sur un vrai fichier : MIX_FILE=chemin cargo test du_clic -- --ignored --nocapture
    #[test]
    #[ignore]
    fn du_clic_au_son() {
        let path = std::env::var("MIX_FILE").unwrap();
        let (audio, mut out) = Audio::offline(48000);
        let mut m = mix(&[ItemKind::Song, ItemKind::Song], 0.0);
        for r in &mut m.rows {
            r.item.path = path.clone();
            r.item.volume = 100;
            (r.outro, r.end, r.file) = (0.0, 170.0, 180.0);
        }
        // Premier clic sitôt la fenêtre ouverte, puis une fois les fichiers prêts.
        m.preopen();
        let t = Instant::now();
        m.play(&audio, 165.0);
        while m.cue {
            std::thread::sleep(std::time::Duration::from_millis(1));
            m.tick(&audio);
        }
        println!("clic à l'ouverture : {:?}", t.elapsed());
        std::thread::sleep(std::time::Duration::from_millis(2500));
        // Le dernier clic tombe là où les deux titres jouent ensemble.
        for at in [20.0, 90.0, 165.0, 172.0] {
            let t = Instant::now();
            m.play(&audio, at);
            let click = t.elapsed();
            while m.cue {
                std::thread::sleep(std::time::Duration::from_millis(1));
                m.tick(&audio);
            }
            println!("clic à {at} s : fenêtre occupée {click:?}, son lancé après {:?}", t.elapsed());
            assert!(t.elapsed().as_millis() < 30);
            for _ in 0..20 {
                m.tick(&audio);
                out.by_ref().take(960).for_each(drop);
            }
        }
    }

    #[test]
    fn voix_ajoutee_depuis_le_mix() {
        let mut m = mix(&[ItemKind::Song, ItemKind::Song], 2.0);
        let voix = || PlaylistItem { uid: VOICE_UID, kind: ItemKind::VoiceTrack, marks: Marks { end: 10.0, ..Default::default() }, ..Default::default() };
        // Annulée : le mix redevient ce qu'il était.
        m.insert(voix(), 1);
        let outro = m.voice_from(1, 95.0);
        assert_eq!((m.focus, m.join_at(1)), (1, 95.0));
        m.abandon(1, Some(outro));
        assert_eq!((m.rows.len(), m.rows[0].outro, m.removed.len()), (2, 90.0, 0));
        // Gardée : un clip comme les autres, qu'on peut retirer, et une autre voix reste possible.
        m.insert(voix(), 1);
        m.settle(1);
        assert!(m.can_remove(1) && m.rows[1].fresh);
        assert!(!m.voice_here(0, 0.2) && m.voice_here(0, 80.0) && !m.voice_here(0, 101.0));
    }
}
