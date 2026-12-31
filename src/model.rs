//! Données de la station : base musicale, playlists, publicité, événements, réglages.
//! Tout est enregistré en JSON dans le dossier de données de l'application.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const DAYS_SHORT: [&str; 7] = [k!("Lun"), k!("Mar"), k!("Mer"), k!("Jeu"), k!("Ven"), k!("Sam"), k!("Dim")];

/// Points de mix d'une chanson, en secondes depuis le début du fichier.
/// (Start, Intro, Ritin, Ritout, Outro, End, Fade out)
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Marks {
    pub start: f64,
    pub intro: f64,
    pub refrain_in: f64,
    pub refrain_out: f64,
    /// 0 = pas d'outro. Sur une chanson : repère où le chanteur s'arrête (zone où un voice track
    /// peut parler), ne déclenche pas la chanson suivante. Sur une voix : calage de l'intro suivante.
    pub outro: f64,
    pub end: f64,
    /// Fondu d'entrée : durée de la montée du volume à partir du Début (s) ; 0 = départ net.
    #[serde(default)]
    pub fade_in: f64,
}

impl Marks {
    /// Un point lié au chant est posé. Le calcul automatique ne trouve que Début et Next : il ne dit rien de la voix.
    pub fn sung(&self) -> bool {
        self.intro > 0.0 || self.refrain_in > 0.0 || self.refrain_out > 0.0 || self.outro > 0.0
    }
    /// Intro d'une chanson à afficher. Zéro : la voix commence tout de suite. `None` : on ne sait pas.
    pub fn intro_shown(&self) -> Option<f64> {
        self.sung().then(|| if self.intro > 0.0 { (self.intro - self.start).max(0.0) } else { 0.0 })
    }
    /// Durée du refrain, s'il est encodé ; sinon zéro.
    pub fn refrain_len(&self) -> f64 {
        (self.refrain_out - self.refrain_in).max(0.0)
    }
    /// Outro d'une chanson à afficher. Zéro : la voix va jusqu'à la fin. `None` : on ne sait pas.
    pub fn outro_shown(&self) -> Option<f64> {
        self.sung().then(|| if self.outro > 0.0 { (self.end - self.outro).max(0.0) } else { 0.0 })
    }
}

/// Volume pendant un fondu d'entrée de `len` secondes, `t` secondes après le Début : montée douce de 0 à 1.
pub fn fade_in_gain(t: f64, len: f64) -> f64 {
    if len <= 0.05 { 1.0 } else { FadeCurve::SCurve.gain(1.0 - t / len) }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Song {
    pub id: u64,
    pub artist: String,
    pub title: String,
    pub album: String,
    pub path: String,
    pub category: String,
    pub genre: String,
    pub style: String,
    pub genre3: String,
    pub language: String,
    pub year: i32,
    /// Appréciation 1..10 (tri interne / filtre du générateur)
    pub rating: u8,
    /// Poids 0..10 (plus proche de 10 = plus de chances d'être générée)
    pub weight: u8,
    pub bpm: f32,
    pub marks: Marks,
    pub duration: f64,
    /// Fondu de sortie en secondes après le point de mix (« Fade out +2,5 sec. »)
    pub fade_out: f64,
    pub liner: String,
    pub hours: Vec<bool>,
    pub days: Vec<bool>,
    /// Mois permis, à partir de janvier.
    pub months: Vec<bool>,
    pub active_from: String,
    pub expiration: String,
    pub plays: u32,
    pub last_play: i64,
    /// Date d'ajout dans la base ; 0 = inconnue.
    pub added: i64,
    pub comment: String,
    pub hitlist: bool,
    /// Durée personnalisée en jours (0 = durée par défaut dans Configuration)
    pub hit_days: u32,
    /// Date de fin de la rotation hits (AAAA-MM-JJ)
    pub hit_until: String,
    pub enabled: bool,
    pub lufs: Option<f32>,
    pub peak: Option<f32>,
    pub points: crate::automix::Points,
}

impl Default for Song {
    fn default() -> Self {
        Song {
            id: 0,
            artist: String::new(),
            title: String::new(),
            album: String::new(),
            path: String::new(),
            category: "Récurrent".into(),
            genre: "Pop".into(),
            style: String::new(),
            genre3: String::new(),
            language: "Français".into(),
            year: 2020,
            rating: 5,
            weight: 5,
            bpm: 0.0,
            marks: Marks::default(),
            duration: 0.0,
            fade_out: 0.0,
            liner: String::new(),
            hours: vec![true; 24],
            days: vec![true; 7],
            months: vec![true; 12],
            active_from: String::new(),
            expiration: String::new(),
            plays: 0,
            last_play: 0,
            added: 0,
            comment: String::new(),
            hitlist: false,
            hit_days: 0,
            hit_until: String::new(),
            enabled: true,
            lufs: None,
            peak: None,
            points: Default::default(),
        }
    }
}

impl Song {
    /// Ce que les critères d'une chanson aléatoire regardent.
    pub fn traits(&self) -> crate::random_rule::Traits<'_> {
        crate::random_rule::Traits {
            enabled: self.enabled,
            rating: self.rating,
            year: self.year,
            bpm: self.bpm,
            hit: self.hitlist,
            comment: &self.comment,
            styles: [&self.genre, &self.style, &self.genre3],
            language: &self.language,
            secs: if self.marks.end > self.marks.start { self.marks.end - self.marks.start } else { self.duration },
            limited: self.limited(),
        }
    }
    /// Peut être tirée au sort à ce moment ?
    pub fn airs(&self, m: &crate::airtime::Moment) -> bool {
        m.fits(&self.months, &self.days, &self.hours)
            && (self.active_from.is_empty() || self.active_from <= m.date)
            && (self.expiration.is_empty() || self.expiration >= m.date)
    }
    pub fn limited(&self) -> bool {
        crate::airtime::limited(&self.months, &self.days, &self.hours) || !self.active_from.is_empty() || !self.expiration.is_empty()
    }
    /// Ajoutée avant que cette date soit retenue : « Actif depuis » la donne, RT One et MB Studio y écrivaient
    /// le jour de l'ajout. Sans elle, la date reste inconnue.
    pub fn date_added(&mut self, now: i64) {
        if self.added != 0 {
            return;
        }
        let day = chrono::NaiveDate::parse_from_str(self.active_from.trim(), "%Y-%m-%d").ok();
        let at = day.and_then(|d| d.and_hms_opt(12, 0, 0)?.and_local_timezone(chrono::Local).earliest()).map(|d| d.timestamp());
        self.added = at.filter(|t| *t > 0 && *t <= now + 43_200).map_or(0, |t| t.min(now));
    }
    pub fn display(&self) -> String {
        if self.year > 0 {
            format!("{} - {} {}", self.artist, self.title, self.year)
        } else {
            format!("{} - {}", self.artist, self.title)
        }
    }
    pub fn file_name(&self) -> String {
        match crate::files::name(&self.path) {
            "" => format!("{} - {}.mp3", self.artist, self.title),
            n => n.to_string(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemKind {
    Song,
    File,
    Jingle,
    Spot,
    VoiceTrack,
    VoiceIntro,
    VoiceOutro,
    Bed,
    /// Fichier audio (ex. virgule sonore) joué en séquence sans couper le tapis.
    Overlay,
    Delay,
    TimeAnnounce,
    Command,
    SequenceMarker,
    /// Flux externe (webradio), adresse dans `path`.
    Stream,
    /// Modèle intégré, dont le contenu n'est généré qu'à l'antenne.
    Template,
    /// Commentaire libre affiché comme indication pour l'animateur (ignoré à la lecture).
    Comment,
}

impl ItemKind {
    pub fn label(&self) -> &'static str {
        crate::i18n::tr(self.key())
    }
    /// Nom en français, clé des autres langues.
    pub fn key(&self) -> &'static str {
        match self {
            ItemKind::Song => k!("Chanson"),
            ItemKind::File => k!("Fichier"),
            ItemKind::Jingle => k!("Jingle"),
            ItemKind::Spot => k!("Publicité"),
            ItemKind::VoiceTrack => k!("Voice Track"),
            ItemKind::VoiceIntro => k!("Voice Intro"),
            ItemKind::VoiceOutro => k!("Voice Outro"),
            ItemKind::Bed => k!("Fond sonore"),
            ItemKind::Overlay => k!("Superposition"),
            ItemKind::Delay => k!("Délai"),
            ItemKind::TimeAnnounce => k!("Annonce Horaire"),
            ItemKind::Command => k!("Action"),
            ItemKind::SequenceMarker => k!("Séquence horaire"),
            ItemKind::Stream => k!("Stream externe"),
            ItemKind::Template => k!("Modèle"),
            ItemKind::Comment => k!("Commentaire"),
        }
    }
    pub fn is_voice(&self) -> bool {
        matches!(self, ItemKind::VoiceTrack | ItemKind::VoiceIntro | ItemKind::VoiceOutro)
    }
    pub const ALL: [ItemKind; 16] = [
        ItemKind::Song,
        ItemKind::File,
        ItemKind::Jingle,
        ItemKind::Spot,
        ItemKind::VoiceTrack,
        ItemKind::VoiceIntro,
        ItemKind::VoiceOutro,
        ItemKind::Bed,
        ItemKind::Overlay,
        ItemKind::Delay,
        ItemKind::TimeAnnounce,
        ItemKind::Command,
        ItemKind::SequenceMarker,
        ItemKind::Stream,
        ItemKind::Template,
        ItemKind::Comment,
    ];
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum MixMode {
    Standard,
    Superpose,
    NoMix,
}

impl MixMode {
    pub fn label(&self) -> &'static str {
        match self {
            MixMode::Standard => t!("Mix Standard"),
            MixMode::Superpose => t!("Mix Superposé"),
            MixMode::NoMix => t!("Aucun Mix"),
        }
    }
}

/// Enregistreur visé par une action : une fiche des enregistrements programmés, ou un simple nom.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq, Hash)]
#[serde(default)]
pub struct RecRef {
    pub id: Option<u64>,
    pub name: String,
    /// Démarré sous un simple nom : sa qualité (sinon celle de la pige) et son dossier (vide : celui de la pige).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<RecQuality>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub folder: String,
    /// Démarré sous un simple nom : envoyer le fichier terminé sur le serveur FTP.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub ftp: bool,
}

impl RecRef {
    /// Le même enregistreur, sans ses réglages : de quoi le stopper.
    pub fn bare(&self) -> RecRef {
        RecRef { id: self.id, name: self.name.clone(), ..Default::default() }
    }
}

/// Qualité d'un enregistrement.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(default)]
pub struct RecQuality {
    pub codec: crate::streaming::Codec,
    pub bitrate: u32,
    pub mono: bool,
}

impl Default for RecQuality {
    fn default() -> Self {
        RecQuality { codec: crate::streaming::Codec::Mp3, bitrate: 192, mono: false }
    }
}

impl RecQuality {
    pub fn label(&self) -> String {
        let rate = if self.codec.lossless() { String::new() } else { format!(" {}k", self.bitrate) };
        format!("{}{rate}{}", self.codec.label(), if self.mono { t!(" Mono") } else { "" })
    }
}

pub use crate::command::{ActionSet, Command};

/// Ce qu'est un objet pour ses voisins, dans les conditions d'élimination.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[serde(default)]
pub struct Near {
    pub ad: bool,
    pub event: bool,
    pub random: bool,
}

impl Near {
    /// Première condition cochée que ce voisin remplit.
    fn hit(&self, by: Near) -> Option<&'static str> {
        if self.ad && by.ad {
            Some(t!("une publicité"))
        } else if self.event && by.event {
            Some(t!("un événement"))
        } else if self.random && by.random {
            Some(t!("un fichier aléatoire"))
        } else {
            None
        }
    }
    fn list(&self) -> String {
        let all = [(self.ad, t!("publicité")), (self.event, t!("événement")), (self.random, t!("aléatoire"))];
        all.iter().filter(|(on, _)| *on).map(|(_, l)| *l).collect::<Vec<_>>().join("/")
    }
}

/// L'objet n'est pas joué si son voisin direct remplit une de ces conditions.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[serde(default)]
pub struct SkipIf {
    pub after: Near,
    pub before: Near,
}

impl SkipIf {
    /// Raison d'éliminer l'objet, selon ce qui le précède et ce qui le suit.
    pub fn reason(&self, prev: Near, next: Near) -> Option<String> {
        let a = self.after.hit(prev).map(|w| tf!("précédé par {w}"));
        a.or_else(|| self.before.hit(next).map(|w| tf!("suivi par {w}")))
    }
}

pub use crate::random_rule::RandomRule;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct PlaylistItem {
    pub uid: u64,
    pub kind: ItemKind,
    pub title: String,
    pub path: String,
    pub song_id: Option<u64>,
    pub marks: Marks,
    pub fade_out: f64,
    pub mix: MixMode,
    pub volume: u8,
    /// « Ne rien ajouter à la fin de cet objet »
    pub nothing_after: bool,
    pub stop_bed: bool,
    /// Chanson, jingle ou fichier qui passe sur le fond sonore sans l'arrêter, comme une superposition.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub over_bed: bool,
    pub command: Option<Command>,
    /// Extrait d'une chanson, réduit à son refrain (refrain.rs).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub refrain: bool,
    pub refrain_only: bool,
    pub skip_intro: bool,
    pub sequence_id: Option<u64>,
    pub note: String,
    pub rule: Option<RandomRule>,
    pub lufs: Option<f32>,
    pub peak: Option<f32>,
    /// Sur une voix : fin de la parole dans le fichier. Zéro tant qu'elle n'est pas connue.
    pub speech_end: f64,
    /// Sur une voix : elle se cale seule sur ses voisines, le blanc éventuel étant comblé par ce tapis (voice_track.rs).
    pub fit: bool,
    pub carpet: String,
    /// Sur une voix : secondes entre le départ de la chanson suivante et le sien. Zéro : la voix part la première.
    pub late: f64,
    /// Actions exécutées quand l'objet démarre, puis quand il laisse la place au suivant.
    pub on_start: Vec<Command>,
    pub on_end: Vec<Command>,
    pub skip_if: SkipIf,
    /// Objet apporté par un événement.
    pub event: bool,
    /// Verrouillé en première position : reste en tête même si une playlist, une pub ou un événement se charge.
    pub lock_first: bool,
    /// Jingle tiré au sort (une chanson tirée au sort garde, elle, sa règle).
    pub drawn: bool,
    /// Fiche du flux externe, où sont ses conditions d'arrêt.
    pub stream_id: Option<u64>,
    /// Publicité jouée, pour ses compteurs et son rapport.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spot_id: Option<u64>,
    /// Modèle visé par une ligne `Template`.
    pub template_id: Option<u64>,
    /// Groupe d'origine quand cet élément a été chargé à l'antenne depuis un modèle de playlist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_template: Option<u64>,
    /// Objet apporté par un agenda ou un flash d'informations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub news: Option<crate::news::NewsRef>,
    /// Vient d'une playlist protégée contre les interruptions : une playlist programmée attend sa fin.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub guarded: bool,
    /// Vient d'une playlist en boucle (`Some(true)`), d'une autre playlist ou du générateur (`Some(false)`). `None` : ajouté à part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_loop: Option<bool>,
    pub points: crate::automix::Points,
    /// Vitesse donnée par le time stretch (stretch.rs) : 1.02 joue 2 % plus vite. Jamais enregistrée.
    #[serde(skip)]
    pub speed: f64,
}

impl Default for PlaylistItem {
    fn default() -> Self {
        PlaylistItem {
            uid: 0,
            kind: ItemKind::Song,
            title: String::new(),
            path: String::new(),
            song_id: None,
            marks: Marks::default(),
            fade_out: 0.0,
            mix: MixMode::Standard,
            volume: 100,
            nothing_after: false,
            stop_bed: false,
            over_bed: false,
            command: None,
            refrain: false,
            refrain_only: false,
            skip_intro: false,
            sequence_id: None,
            note: String::new(),
            rule: None,
            lufs: None,
            peak: None,
            speech_end: 0.0,
            fit: false,
            carpet: String::new(),
            late: 0.0,
            on_start: vec![],
            on_end: vec![],
            skip_if: SkipIf::default(),
            event: false,
            lock_first: false,
            drawn: false,
            stream_id: None,
            spot_id: None,
            template_id: None,
            from_template: None,
            news: None,
            guarded: false,
            in_loop: None,
            points: Default::default(),
            speed: 1.0,
        }
    }
}

impl PlaylistItem {
    /// Ce que cet objet représente pour ses voisins.
    pub fn near(&self) -> Near {
        Near {
            ad: matches!(self.kind, ItemKind::Spot | ItemKind::SequenceMarker) || self.sequence_id.is_some(),
            event: self.event,
            random: self.rule.is_some() || self.drawn,
        }
    }
    /// Ne s'entend pas comme un élément de l'antenne : ses deux voisins se suivent quand même.
    pub fn keeps_neighbours(&self) -> bool {
        match self.kind {
            ItemKind::Command => !self.commands().contains(&Command::StopAutomation),
            ItemKind::Comment | ItemKind::Delay | ItemKind::SequenceMarker => true,
            ItemKind::Bed => self.intro_len() <= 0.0,
            _ => false,
        }
    }
    /// Reprend les actions de l'objet remplacé : elles tiennent à la place dans la playlist.
    pub fn keep_actions(&mut self, old: &PlaylistItem) {
        self.on_start = old.on_start.clone();
        self.on_end = old.on_end.clone();
        self.skip_if = old.skip_if;
        self.keep_over(old);
    }
    /// À la place d'une superposition, il passe lui aussi sur le fond sonore.
    pub fn keep_over(&mut self, old: &PlaylistItem) {
        self.over_bed = old.on_bed() && matches!(self.kind, ItemKind::Song | ItemKind::File | ItemKind::Jingle);
    }
    /// Passe sur le fond sonore sans l'arrêter (une voix aussi, mais sans l'être).
    pub fn on_bed(&self) -> bool {
        self.kind == ItemKind::Overlay || self.over_bed
    }
    /// Toutes les actions d'une action autonome.
    pub fn commands(&self) -> Vec<Command> {
        self.command.iter().chain(&self.on_start).cloned().collect()
    }
    /// Moment où la musique remonte sous une voix : à son Next, ou à la fin de la parole si le
    /// suivant est parti avant.
    pub fn talk_end(&self) -> f64 {
        self.marks.end.max(self.speech_end)
    }
    pub fn from_song(s: &Song, uid: u64) -> Self {
        PlaylistItem {
            uid,
            kind: ItemKind::Song,
            title: format!("{} - {}", s.file_name(), s.display()),
            path: s.path.clone(),
            song_id: Some(s.id),
            marks: s.marks.clone(),
            fade_out: s.fade_out,
            lufs: s.lufs,
            peak: s.peak,
            ..Default::default()
        }
    }
    /// Objet aléatoire pas encore tiré au sort : ni fichier, ni points. Une fois choisi, il garde
    /// sa règle (pour « Remplacer aléatoire ») mais se comporte comme les autres.
    pub fn undecided(&self) -> bool {
        self.rule.is_some() && self.song_id.is_none() && self.path.trim().is_empty()
    }
    /// Y a-t-il quelque chose à voir dans « Propriétés » ? Pas tant qu'un créneau aléatoire n'est pas élaboré.
    pub fn has_props(&self) -> bool {
        !self.undecided() && !matches!(self.kind, ItemKind::SequenceMarker | ItemKind::Template | ItemKind::Comment | ItemKind::Command)
    }
    /// Créneau de chanson aléatoire, pas encore tiré au sort.
    pub fn random_song(rule: RandomRule) -> Self {
        PlaylistItem {
            title: t!("Chanson aléatoire").into(),
            note: rule.describe(ItemKind::Song),
            marks: Marks { end: 180.0, ..Default::default() },
            rule: Some(rule),
            ..Default::default()
        }
    }
    /// Créneau de jingle aléatoire, pas encore tiré au sort.
    pub fn random_jingle(rule: RandomRule) -> Self {
        PlaylistItem {
            kind: ItemKind::Jingle,
            title: rule.jingle_title(),
            note: rule.describe(ItemKind::Jingle),
            marks: Marks { end: 5.0, ..Default::default() },
            rule: Some(rule),
            ..Default::default()
        }
    }
    /// La ligne devient un jingle aléatoire de cette règle ; elle garde ses actions.
    pub fn to_random_jingle(&mut self, rule: RandomRule) {
        let mut slot = PlaylistItem { uid: self.uid, ..Self::random_jingle(rule) };
        slot.keep_actions(self);
        *self = slot;
    }
    /// Chanson venue d'un créneau aléatoire déjà élaboré.
    pub fn drawn_song(&self) -> bool {
        self.kind == ItemKind::Song && self.rule.is_some() && !self.undecided()
    }
    /// « Désélaborer » : la chanson tirée au sort redevient son créneau, avec les mêmes critères.
    pub fn undraw(&mut self) {
        if let Some(rule) = self.rule.clone().filter(|_| self.drawn_song()) {
            let mut slot = PlaylistItem { uid: self.uid, ..Self::random_song(rule) };
            slot.keep_actions(self);
            *self = slot;
        }
    }
    /// Flux sans durée limitée, ou délai de 0 s : il passe jusqu'à ce qu'un titre, une coupure ou SUIVANT l'arrête.
    /// Une attente jusqu'à une heure est un délai avec sa commande : elle a toujours une fin.
    pub fn open_ended(&self) -> bool {
        (self.kind == ItemKind::Stream || (self.kind == ItemKind::Delay && self.command.is_none())) && self.marks.end <= self.marks.start
    }
    /// Ce qui s'affiche à la place de sa durée.
    pub fn open_label(&self) -> &'static str {
        if self.kind == ItemKind::Delay { t!("Sans fin") } else { t!("LIVE") }
    }
    pub fn length(&self) -> f64 {
        (self.marks.end - self.marks.start).max(0.0)
    }
    /// Point (absolu) où l'objet suivant démarre.
    /// Pour une chanson (ou tout élément non-voix), la suite démarre uniquement au point Next (`end`),
    /// jamais au point Outro. Sur une voix, Outro reste le repère de calage de l'intro suivante.
    pub fn mix_point(&self) -> f64 {
        if self.mix == MixMode::Superpose {
            return self.marks.start;
        }
        if self.mix == MixMode::NoMix {
            return self.marks.end;
        }
        if self.kind.is_voice() && self.marks.outro > self.marks.start && self.marks.outro < self.marks.end {
            self.marks.outro
        } else {
            self.marks.end
        }
    }
    /// Point (absolu) à partir duquel un Voice Track / Voice Outro peut démarrer sur cet objet.
    pub fn voice_point(&self) -> f64 {
        if self.mix == MixMode::NoMix {
            return self.marks.end;
        }
        if self.marks.outro > self.marks.start && self.marks.outro < self.marks.end {
            self.marks.outro
        } else {
            self.marks.end
        }
    }
    /// Refrain seul : par le bouton « Refrain » (`button`) ou par la case de cet objet.
    pub fn chorus(&self, button: bool) -> bool {
        (button || self.refrain_only) && self.kind == ItemKind::Song && self.marks.refrain_out > self.marks.refrain_in
    }
    /// Points de mix de cette chanson réduite à son refrain. Le fondu d'entrée est fait pour le Début : ici, on part d'ailleurs.
    pub fn chorus_marks(&self) -> Marks {
        let m = &self.marks;
        Marks { start: m.refrain_in, end: m.refrain_out, intro: 0.0, outro: 0.0, fade_in: 0.0, ..m.clone() }
    }
    pub fn intro_len(&self) -> f64 {
        if self.marks.intro > self.marks.start && !self.chorus(false) {
            self.marks.intro - self.marks.start
        } else {
            0.0
        }
    }
    /// Fichier qui n'a pas de fiche dans la base : ses points réglés à la main sont retenus par `Database::bed_presets`.
    /// Ceux d'un refrain ne valent que pour lui, pas pour le fichier de la chanson.
    pub fn external(&self) -> bool {
        !self.refrain && matches!(self.kind, ItemKind::Bed | ItemKind::Overlay | ItemKind::File) && self.song_id.is_none() && !self.path.trim().is_empty() && !self.path.contains("://")
    }
    fn mixed_as(&self, o: &PlaylistItem) -> bool {
        self.marks == o.marks && self.fade_out == o.fade_out && self.volume == o.volume
    }
    /// Où reprend un fond sonore arrivé au bout de son fichier : à son Intro, pour ne pas rejouer le jingle du début.
    pub fn loop_back(&self) -> f64 {
        self.marks.start.max(self.marks.intro).max(0.0)
    }
    /// Fond sonore ou superposition : joué avec les autres, d'après les points de sa ligne.
    pub fn passes_over(&self) -> bool {
        matches!(self.kind, ItemKind::Bed | ItemKind::Overlay)
    }
    /// Aucun point réglé : le fichier entier.
    pub fn no_points(&self) -> bool {
        let m = &self.marks;
        [m.start, m.intro, m.refrain_in, m.refrain_out, m.outro, m.fade_in, self.fade_out].iter().all(|v| *v < 0.005)
    }
    /// Le fond sonore s'arrête-t-il quand cet objet démarre ? Une voix ou un fichier de superposition passe dessus.
    pub fn ends_bed(&self) -> bool {
        use ItemKind::*;
        !self.over_bed && self.mix != MixMode::Superpose && matches!(self.kind, Song | File | Jingle | Spot | TimeAnnounce | Stream | Bed)
    }
    pub fn outro_len(&self) -> f64 {
        if self.marks.outro > 0.0 && self.marks.outro < self.marks.end {
            self.marks.end - self.marks.outro
        } else {
            0.0
        }
    }
    /// Colonne Intro : une chanson dit aussi quand elle n'en a pas (voir `Marks::intro_shown`).
    pub fn intro_shown(&self) -> Option<f64> {
        if self.kind == ItemKind::Song { self.marks.intro_shown() } else { Some(self.intro_len()).filter(|v| *v > 0.0) }
    }
    pub fn outro_shown(&self) -> Option<f64> {
        if self.kind == ItemKind::Song { self.marks.outro_shown() } else { Some(self.outro_len()).filter(|v| *v > 0.0) }
    }
    /// Description de la colonne « Propriétés »
    pub fn properties(&self) -> String {
        let mut parts: Vec<String> = vec![];
        if self.speed != 1.0 {
            parts.push(tf!("Time stretch {}", crate::stretch::percent(self.speed)));
        }
        match self.kind {
            ItemKind::VoiceTrack | ItemKind::VoiceIntro | ItemKind::VoiceOutro => {
                parts.push(self.kind.label().to_string());
                if self.volume != 100 {
                    parts.push(format!("Volume:{}", self.volume));
                }
                if !self.carpet.is_empty() {
                    parts.push(tf!("Tapis : {}", crate::model::short_name(&self.carpet)));
                }
            }
            ItemKind::Bed => {
                if self.intro_len() > 0.05 {
                    parts.push(tf!("Fond sonore - Intro : {} s", fmt_dec1(self.intro_len())));
                } else {
                    parts.push(t!("Fond sonore").into());
                }
            }
            ItemKind::Overlay => parts.push(t!("Superposition").into()),
            ItemKind::Spot => parts.push(t!("Publicité").into()),
            ItemKind::Jingle => parts.push(t!("Jingle").into()),
            ItemKind::TimeAnnounce => parts.push(t!("Annonce Horaire").into()),
            ItemKind::SequenceMarker => parts.push(t!("Séquence horaire").into()),
            ItemKind::Stream => parts.push(t!("Stream externe").into()),
            ItemKind::Template => parts.push(t!("Modèle : généré au passage à l'antenne").into()),
            ItemKind::Comment => return String::new(),
            _ => {}
        }
        if self.refrain {
            parts.push(t!("Refrain").into());
        }
        if self.over_bed && self.kind != ItemKind::Overlay {
            parts.push(t!("Superposition").into());
        }
        if self.mix == MixMode::Superpose {
            parts.push(t!("Mix Superposé").into());
        }
        if let Some(c) = &self.command {
            parts.push(c.label());
        }
        let labels = |l: &[Command]| l.iter().map(Command::label).collect::<Vec<_>>().join(", ");
        if !self.on_start.is_empty() {
            let when = if self.kind == ItemKind::Command { "" } else { t!("Au démarrage : ") };
            parts.push(format!("{when}{}", labels(&self.on_start)));
        }
        if !self.on_end.is_empty() {
            parts.push(tf!("À la fin : {}", labels(&self.on_end)));
        }
        for (n, w) in [(self.skip_if.after, t!("précédé")), (self.skip_if.before, t!("suivi"))] {
            if n != Near::default() {
                parts.push(tf!("Éliminer si {w} : {}", n.list()));
            }
        }
        if self.marks.fade_in > 0.05 {
            parts.push(tf!("Fade in {} sec.", fmt_dec1(self.marks.fade_in)));
        }
        if self.fade_out > 0.05 {
            parts.push(tf!("Fade out +{} sec.", fmt_dec1(self.fade_out)));
        }
        if self.stop_bed {
            parts.push(t!("Stoppe le fond sonore").into());
        }
        if self.nothing_after {
            parts.push(t!("Ne rien ajouter à la fin de cet objet").into());
        }
        if self.refrain_only {
            parts.push(t!("Activer Refrain").into());
        }
        if !self.note.is_empty() {
            parts.push(self.note.clone());
        }
        parts.join(" - ")
    }
}

/// Position dans un fichier de `len` secondes joué en boucle, qui reprend à `back` une fois au bout.
pub fn loop_pos(at: f64, len: f64, back: f64) -> f64 {
    let turn = len - back;
    if at < len || turn < 0.05 { at } else { back + (at - len) % turn }
}

pub fn fmt_dec1(v: f64) -> String {
    let s = format!("{:.1}", v);
    s.trim_end_matches(".0").replace('.', t!("décimale|,"))
}

/// Playlist enregistrée — peut être programmée à horaire fixe (« Horaire de début »).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PlaylistKind {
    #[default]
    Scheduled,
    Template,
    Archived,
    /// À la corbeille : ne passe plus à l'antenne, peut être remise ailleurs.
    Trashed,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct SavedPlaylist {
    pub id: u64,
    pub title: String,
    pub comment: String,
    pub kind: PlaylistKind,
    /// minutes depuis minuit
    pub start_minute: u32,
    /// secondes additionnelles (0..59)
    pub start_second: u32,
    /// date de début (AAAA-MM-JJ) : si end_date est vide, diffusion unique à cette date
    pub start_date: String,
    /// date de fin (AAAA-MM-JJ, optionnelle)
    pub end_date: String,
    pub scheduled: bool,
    pub days: Vec<bool>,
    pub items: Vec<PlaylistItem>,
    /// Sauvegarde des créneaux d'origine avant élaboration (pour « Rétablir »)
    pub template_items: Vec<PlaylistItem>,
    pub nonstop: bool,
    pub stop_current: bool,
    pub no_cut: bool,
    pub append_previous: bool,
    pub shuffle: bool,
    pub cancel_if_missing: bool,
    pub hide_title: bool,
    pub ignore_distance: bool,
    pub last_fired: String,
    /// Date expirée pour laquelle elle est déjà passée par la corbeille (`bin.rs`).
    pub binned_for: String,
    /// Jour où elle est arrivée dans la corbeille (AAAA-MM-JJ), vide ailleurs.
    pub binned_at: String,
    /// Numéro de révision incrémenté à chaque sauvegarde (détection des conflits multi-utilisateurs).
    pub rev: u64,
    /// Date/heure de dernière modification (AAAA-MM-JJ HH:MM:SS).
    pub updated_at: String,
}

/// Date de fin de « À partir de ce jour » : sans fin. Une date de début seule reste un jour unique, et les
/// versions d'avant comme RT Link comprennent cette date telle quelle.
pub const NO_END: &str = "9999-12-31";

impl SavedPlaylist {
    /// Vrai si la playlist se lance d'elle-même ce jour-là (`date` : AAAA-MM-JJ, `wd` : 0 = lundi).
    pub fn airs_on(&self, date: &str, wd: usize) -> bool {
        let date_ok = if !self.start_date.is_empty() && self.end_date.is_empty() {
            date == self.start_date
        } else {
            crate::engine::date_in(date, &self.start_date, &self.end_date)
        };
        self.kind == PlaylistKind::Scheduled && self.scheduled && date_ok && self.days.get(wd).copied().unwrap_or(true)
    }
    /// Entre deux playlists au même horaire : date de début précise > date de fin précise > jours seuls.
    pub fn date_prio(&self) -> u8 {
        if !self.start_date.trim().is_empty() {
            2
        } else if !self.end_date.trim().is_empty() {
            1
        } else {
            0
        }
    }
}

impl Default for SavedPlaylist {
    fn default() -> Self {
        SavedPlaylist {
            id: 0,
            title: t!("Nouvelle Liste").into(),
            comment: String::new(),
            kind: PlaylistKind::Scheduled,
            start_minute: 0,
            start_second: 0,
            start_date: String::new(),
            end_date: String::new(),
            scheduled: true,
            days: vec![true; 7],
            items: vec![],
            template_items: vec![],
            nonstop: false,
            stop_current: false,
            no_cut: false,
            append_previous: false,
            shuffle: false,
            cancel_if_missing: false,
            hide_title: false,
            ignore_distance: false,
            last_fired: String::new(),
            binned_for: String::new(),
            binned_at: String::new(),
            rev: 1,
            updated_at: String::new(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Client {
    pub id: u64,
    pub name: String,
    pub address: String,
    pub phone: String,
    pub email: String,
    pub siret: String,
    /// Corps de métier, en texte libre.
    pub kind: String,
    pub notes: String,
}

/// Objet publicitaire (un spot).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Spot {
    pub id: u64,
    pub client_id: u64,
    pub title: String,
    pub path: String,
    pub duration: f64,
    pub start_date: String,
    pub end_date: String,
    pub days: Vec<bool>,
    pub hours: Vec<bool>,
    pub max_per_day: u32,
    pub priority: u8,
    /// 0 = Premier, 1 = Dernier, 2 = Aléatoire, 3 = libre
    pub position: u8,
    pub plays_today: u32,
    pub plays_total: u32,
    pub plays_date: String,
    /// Points de mix ; une fin à zéro : pas encore calculés, le fichier passe en entier.
    pub marks: Marks,
    pub fade_out: f64,
    pub points: crate::automix::Points,
}

impl Spot {
    /// Autre son : ses points sont à refaire.
    pub fn replace_file(&mut self, path: String) {
        self.duration = crate::audio::quick_duration(&path).unwrap_or(self.duration);
        self.path = path;
        (self.marks, self.fade_out, self.points) = (Marks::default(), 0.0, crate::automix::Points::Todo);
    }
    /// Durée à l'antenne : de Début à Next.
    pub fn length(&self) -> f64 {
        let m = self.air_marks();
        (m.end - m.start).max(0.0)
    }
    /// Points pour l'antenne.
    pub fn air_marks(&self) -> Marks {
        if self.marks.end > 0.0 { self.marks.clone() } else { Marks { end: self.duration, ..self.marks.clone() } }
    }
}

impl Default for Spot {
    fn default() -> Self {
        Spot {
            id: 0,
            client_id: 0,
            title: t!("Nouveau spot").into(),
            path: String::new(),
            duration: 30.0,
            start_date: String::new(),
            end_date: String::new(),
            days: vec![true; 7],
            hours: vec![true; 24],
            max_per_day: 0,
            priority: 1,
            position: 3,
            plays_today: 0,
            plays_total: 0,
            plays_date: String::new(),
            marks: Marks::default(),
            fade_out: 0.0,
            points: Default::default(),
        }
    }
}

/// Passage programmé : un spot, dans une séquence, à une date précise.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq, Hash)]
#[serde(default)]
pub struct Placement {
    /// AAAA-MM-JJ
    pub date: String,
    pub seq_id: u64,
    pub spot_id: u64,
}

/// Séquence horaire (écran publicitaire ou bloc à heure fixe).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Sequence {
    pub id: u64,
    /// secondes depuis minuit
    pub time: u32,
    pub title: String,
    pub comment: String,
    pub days: Vec<bool>,
    pub start_date: String,
    pub end_date: String,
    pub spot_ids: Vec<u64>,
    pub jingle_before: String,
    pub jingle_after: String,
    /// Habillage publicitaire choisi pour cette séquence (`None` = habillage par défaut).
    pub packaging_id: Option<u64>,
    /// diffusion forcée : coupe la chanson en cours
    pub forced: bool,
    /// Mode d'insertion / diffusion (identique aux événements).
    pub timing: EventTiming,
    /// Position cible (1-based) quand `timing == EventTiming::AtPosition`.
    pub position: usize,
    /// Délai maximum d'attente (secondes) avant lancement forcé (0 = sans forçage).
    pub max_wait_secs: u32,
    pub rotation: bool,
    /// Alterne quotidiennement le contenu avec les autres séquences actives portant le même nom.
    pub group_rotation: bool,
    pub enabled: bool,
    pub liner: String,
    pub last_fired: String,
}

impl Default for Sequence {
    fn default() -> Self {
        Sequence {
            id: 0,
            time: 0,
            title: t!("PUBLICITÉ").into(),
            comment: t!("PUBLICITÉ").into(),
            days: vec![true; 7],
            start_date: String::new(),
            end_date: String::new(),
            spot_ids: vec![],
            jingle_before: String::new(),
            jingle_after: String::new(),
            packaging_id: None,
            forced: false,
            timing: EventTiming::First,
            position: 1,
            max_wait_secs: 0,
            rotation: false,
            group_rotation: false,
            enabled: true,
            liner: t!("Prédéfini").into(),
            last_fired: String::new(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum QueueInsert {
    #[default]
    Replace,
    Front,
    Back,
}

impl QueueInsert {
    pub const ALL: [QueueInsert; 3] = [QueueInsert::Replace, QueueInsert::Front, QueueInsert::Back];
    pub fn label(&self) -> &'static str {
        match self {
            QueueInsert::Replace => t!("Remplacer la playlist actuelle"),
            QueueInsert::Front => t!("Insérer au début"),
            QueueInsert::Back => t!("Insérer à la fin"),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ToggleTarget {
    #[default]
    Playlist,
    Sequence,
    Event,
}

impl ToggleTarget {
    pub const ALL: [ToggleTarget; 3] = [ToggleTarget::Playlist, ToggleTarget::Sequence, ToggleTarget::Event];
    pub fn label(&self) -> &'static str {
        match self {
            ToggleTarget::Playlist => t!("Playlist"),
            ToggleTarget::Sequence => t!("Publicité"),
            ToggleTarget::Event => t!("Événement"),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum EventAction {
    /// Événement vide : il occupe un horaire, sans rien charger.
    Nothing,
    PlayFile(String),
    /// Fichier retrouvé d'après la date et l'heure (tags.rs).
    DatedFile(crate::tags::Dated),
    LoadPlaylist { id: u64, insert: QueueInsert },
    LoadTemplate { id: u64, insert: QueueInsert },
    LoadSequence(u64),
    /// Agenda ou flash d'informations.
    LoadNews(u64),
    TriggerEvent(u64),
    StartAutomation,
    StopAutomation,
    StartRecorder(RecRef),
    StopRecorder(RecRef),
    SetEnabled { target: ToggleTarget, id: u64, enabled: bool },
    SetEncoder { index: Option<usize>, enabled: bool },
    ClearQueue,
    /// Ajuster la durée des chansons pour finir à `at` (secondes depuis minuit) ; chaque heure, seules
    /// ses minutes et ses secondes comptent.
    TimeStretch { hourly: bool, at: u32 },
    /// Pendant un time stretch : change la dernière chanson avant l'heure pour finir au plus près.
    FitLast,
    /// Lancer un programme externe ou ouvrir un fichier / URL avec l'application par défaut.
    LaunchProgram { path: String, args: String },
    /// Les mêmes actions que dans une playlist, l'une après l'autre.
    Run(Vec<Command>),
}

impl EventAction {
    pub fn label(&self) -> String {
        match self {
            EventAction::Nothing => t!("Rien").into(),
            EventAction::PlayFile(p) => tf!("Jouer le fichier {}", short_name(p)),
            EventAction::DatedFile(w) => tf!("Fichier du moment : « {} »", crate::tags::last_part(&w.path)),
            EventAction::LoadPlaylist { insert, .. } => tf!("Charger playlist ({})", match insert {
                QueueInsert::Replace => t!("remplacer"),
                QueueInsert::Front => t!("début"),
                QueueInsert::Back => t!("fin"),
            }),
            EventAction::LoadTemplate { insert, .. } => tf!("Charger modèle ({})", match insert {
                QueueInsert::Replace => t!("remplacer"),
                QueueInsert::Front => t!("début"),
                QueueInsert::Back => t!("fin"),
            }),
            EventAction::LoadSequence(_) => t!("Charger une publicité").into(),
            EventAction::LoadNews(_) => t!("Charger un agenda ou un flash info").into(),
            EventAction::TriggerEvent(_) => t!("Déclencher un événement").into(),
            EventAction::StartAutomation => t!("Démarrer AUTOMATIQUE").into(),
            EventAction::StopAutomation => t!("Arrêter AUTOMATIQUE").into(),
            EventAction::StartRecorder(r) => {
                if r.name.trim().is_empty() {
                    t!("Démarrer Enregistreur").into()
                } else {
                    tf!("Démarrer Enregistreur : {}", r.name)
                }
            }
            EventAction::StopRecorder(r) => {
                if r.name.trim().is_empty() {
                    t!("Arrêter Enregistreur").into()
                } else {
                    tf!("Arrêter Enregistreur : {}", r.name)
                }
            }
            EventAction::SetEnabled { target, enabled, .. } => {
                if *enabled {
                    tf!("Activer {}", target.label())
                } else {
                    tf!("Désactiver {}", target.label())
                }
            }
            EventAction::SetEncoder { index, enabled } => {
                let verb = if *enabled { t!("Activer") } else { t!("Désactiver") };
                match index {
                    None => tf!("{verb} tous les encodeurs"),
                    Some(i) => tf!("{verb} encodeur {}", i + 1),
                }
            }
            EventAction::ClearQueue => t!("Vider la playlist à l'antenne").into(),
            EventAction::TimeStretch { hourly, at } => tf!("Time stretch → {}", fmt_at(*hourly, *at)),
            EventAction::FitLast => t!("Ajuster la dernière chanson avant l'heure").into(),
            EventAction::LaunchProgram { path, .. } => {
                if path.trim().is_empty() {
                    t!("Lancer un programme / fichier").into()
                } else {
                    tf!("Lancer : {}", short_name(path))
                }
            }
            EventAction::Run(list) => crate::command::auto_title(list),
        }
    }
    pub fn kind_index(&self) -> usize {
        match self {
            EventAction::PlayFile(_) => 0,
            EventAction::LoadPlaylist { .. } => 1,
            EventAction::LoadTemplate { .. } => 2,
            EventAction::LoadSequence(_) => 3,
            EventAction::TriggerEvent(_) => 4,
            EventAction::StartAutomation => 5,
            EventAction::StopAutomation => 6,
            EventAction::StartRecorder(_) => 7,
            EventAction::StopRecorder(_) => 8,
            EventAction::SetEnabled { enabled: true, .. } => 9,
            EventAction::SetEnabled { enabled: false, .. } => 10,
            EventAction::SetEncoder { enabled: true, .. } => 11,
            EventAction::SetEncoder { enabled: false, .. } => 12,
            EventAction::ClearQueue => 13,
            EventAction::TimeStretch { .. } => 14,
            EventAction::LaunchProgram { .. } => 15,
            EventAction::DatedFile(_) => 16,
            EventAction::FitLast => 17,
            EventAction::Nothing => 18,
            EventAction::LoadNews(_) => 19,
            EventAction::Run(_) => 20,
        }
    }
    pub const KIND_LABELS: [&'static str; 21] = [
        k!("Jouer un fichier"),
        k!("Charger une playlist"),
        k!("Charger un modèle"),
        k!("Charger une publicité"),
        k!("Charger un événement"),
        k!("Démarrer AUTOMATIQUE"),
        k!("Arrêter AUTOMATIQUE"),
        k!("Démarrer Enregistreur"),
        k!("Arrêter Enregistreur"),
        k!("Activer (playlist / pub / événement)"),
        k!("Désactiver (playlist / pub / événement)"),
        k!("Activer encodeur streaming"),
        k!("Désactiver encodeur streaming"),
        k!("Vider la playlist à l'antenne"),
        k!("Time stretch : finir à l'heure"),
        k!("Lancer un programme / ouvrir un fichier"),
        k!("Jouer un fichier selon la date et l'heure"),
        k!("Time stretch : changer la dernière chanson pour finir à l'heure"),
        k!("Rien"),
        k!("Charger un agenda ou un flash info"),
        k!("Série d'actions"),
    ];
    pub fn from_index(i: usize) -> EventAction {
        match i {
            0 => EventAction::PlayFile(String::new()),
            1 => EventAction::LoadPlaylist { id: 0, insert: QueueInsert::Replace },
            2 => EventAction::LoadTemplate { id: 0, insert: QueueInsert::Replace },
            3 => EventAction::LoadSequence(0),
            4 => EventAction::TriggerEvent(0),
            5 => EventAction::StartAutomation,
            6 => EventAction::StopAutomation,
            7 => EventAction::StartRecorder(RecRef::default()),
            8 => EventAction::StopRecorder(RecRef::default()),
            9 => EventAction::SetEnabled { target: ToggleTarget::Playlist, id: 0, enabled: true },
            10 => EventAction::SetEnabled { target: ToggleTarget::Playlist, id: 0, enabled: false },
            11 => EventAction::SetEncoder { index: None, enabled: true },
            12 => EventAction::SetEncoder { index: None, enabled: false },
            13 => EventAction::ClearQueue,
            14 => EventAction::TimeStretch { hourly: true, at: 0 },
            16 => EventAction::DatedFile(Default::default()),
            17 => EventAction::FitLast,
            18 => EventAction::Nothing,
            19 => EventAction::LoadNews(0),
            20 => EventAction::Run(vec![]),
            _ => EventAction::LaunchProgram { path: String::new(), args: String::new() },
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventTiming {
    /// Jouer immédiatement (coupe l'objet en cours)
    Immediate,
    /// Première position dans la liste d'attente
    First,
    /// Dernière position dans la liste d'attente
    Last,
    /// Position spécifique dans la liste d'attente (1-based)
    AtPosition,
    /// Superposer à ce qui est diffusé
    Overlay,
}

impl EventTiming {
    pub const ALL: [EventTiming; 5] = [
        EventTiming::Immediate,
        EventTiming::First,
        EventTiming::Last,
        EventTiming::AtPosition,
        EventTiming::Overlay,
    ];
    pub fn label(&self) -> &'static str {
        match self {
            EventTiming::Immediate => t!("Jouer immédiatement"),
            EventTiming::First => t!("Première position dans la liste"),
            EventTiming::Last => t!("Dernière position dans la liste"),
            EventTiming::AtPosition => t!("Position spécifique"),
            EventTiming::Overlay => t!("Superposer"),
        }
    }
}

/// Événement précis à horaire spécifique.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Event {
    pub id: u64,
    /// Titre. Plusieurs événements peuvent porter le même.
    pub name: String,
    pub comment: String,
    /// Échange chaque jour son contenu avec les autres événements actifs du même titre (`event_on`).
    pub alternate: bool,
    /// secondes depuis minuit
    pub time: u32,
    /// Toutes les heures : seules les minutes et les secondes de `time` comptent.
    pub hourly: bool,
    /// Seulement si une playlist en boucle passe à l'antenne à cette heure ; sinon le passage est sauté.
    pub loop_only: bool,
    pub days: Vec<bool>,
    /// Date de début AAAA-MM-JJ (vide = sans limite)
    pub date_from: String,
    /// Date de fin AAAA-MM-JJ (vide = sans limite)
    pub date_to: String,
    pub action: EventAction,
    pub timing: EventTiming,
    /// Position cible (1-based) quand `timing == EventTiming::AtPosition`.
    pub position: usize,
    /// Délai maximum d'attente (secondes) avant lancement forcé (0 = désactivé).
    pub max_wait_secs: u32,
    /// Force un fichier (`PlayFile`) à rester en première position même si une playlist, une pub ou un événement se charge.
    pub lock_first: bool,
    pub enabled: bool,
    pub last_fired: String,
}

impl Default for Event {
    fn default() -> Self {
        Event {
            id: 0,
            name: t!("Nouvel événement").into(),
            comment: String::new(),
            alternate: false,
            time: 0,
            hourly: false,
            loop_only: false,
            days: vec![true; 7],
            date_from: String::new(),
            date_to: String::new(),
            action: EventAction::PlayFile(String::new()),
            timing: EventTiming::First,
            position: 1,
            max_wait_secs: 0,
            lock_first: false,
            enabled: true,
            last_fired: String::new(),
        }
    }
}

impl Event {
    /// Titre suivi du commentaire, qui distingue les événements de même titre.
    pub fn full_name(&self) -> String {
        match self.comment.trim() {
            "" => self.name.clone(),
            c => format!("{} - {c}", self.name),
        }
    }
    /// Trouvé par cette recherche (en minuscules) : titre, commentaire, horaire ou action ?
    pub fn matches(&self, q: &str) -> bool {
        q.is_empty() || [self.full_name(), fmt_at(self.hourly, self.time), self.action.label()].iter().any(|t| crate::width::fold(t).contains(q))
    }
    pub fn loop_note(&self) -> &'static str {
        if self.loop_only { t!(" - Boucle seulement") } else { "" }
    }
    /// Ce que fait l'événement, pour les listes.
    pub fn summary(&self) -> String {
        format!("{}{}{}", self.action.label(), if self.alternate { t!(" - Alternance") } else { "" }, self.loop_note())
    }
    /// Passage de l'heure en cours (secondes depuis minuit), et ce que devient `last_fired` une fois fait.
    pub fn slot(&self, today: &str, sod: i64) -> (i64, String) {
        if self.hourly {
            let h = sod.div_euclid(3600);
            let at = h * 3600 + self.time as i64 % 3600;
            (at, fired(today, at))
        } else {
            (self.time as i64, fired(today, self.time as i64))
        }
    }
    /// Secondes avant le prochain passage, sans tenir compte des jours.
    pub fn wait(&self, sod: i64) -> i64 {
        (self.time as i64 - sod - 1).rem_euclid(if self.hourly { 3600 } else { 86400 })
    }
    /// Passe-t-il ce jour-là ?
    pub fn on_day(&self, today: &str, wd: usize) -> bool {
        let (from, to) = (self.date_from.trim(), self.date_to.trim());
        if !from.is_empty() && to.is_empty() {
            return today == from;
        }
        self.days.get(wd).copied().unwrap_or(true) && crate::engine::date_in(today, from, to)
    }
}

/// Événements qui échangent leur contenu avec `e` ce jour-là, `e` compris, dans l'ordre des horaires.
pub fn event_group<'a>(events: &'a [Event], e: &Event, day: chrono::NaiveDate) -> Vec<&'a Event> {
    let (key, wd) = (day.format("%Y-%m-%d").to_string(), chrono::Datelike::weekday(&day).num_days_from_monday() as usize);
    let mut group: Vec<&Event> = events.iter().filter(|x| x.enabled && x.alternate && crate::ads::same_name(&x.name, &e.name) && x.on_day(&key, wd)).collect();
    group.sort_by_key(|x| (x.time, x.id));
    group
}

/// L'événement tel qu'il passe ce jour-là. En alternance, il garde son horaire et prend le contenu d'un autre du groupe ;
/// tout se décale d'un cran à chaque jour de diffusion, donc chaque contenu passe une fois et change d'heure le lendemain.
pub fn event_on(events: &[Event], e: &Event, day: chrono::NaiveDate) -> Event {
    if !e.alternate {
        return e.clone();
    }
    let group = event_group(events, e, day);
    let Some(pos) = group.iter().position(|x| x.id == e.id) else { return e.clone() };
    // Jours de diffusion écoulés : un groupe du lundi seulement avance quand même d'un cran par semaine.
    let on = |d: usize| group.iter().any(|x| x.days.get(d).copied().unwrap_or(true));
    let n = chrono::Datelike::num_days_from_ce(&day) as i64 - 1;
    let (week, wd) = (n.div_euclid(7), n.rem_euclid(7) as usize);
    let shift = week * (0..7).filter(|d| on(*d)).count() as i64 + (0..wd).filter(|d| on(*d)).count() as i64;
    let from = group[(pos as i64 + shift).rem_euclid(group.len() as i64) as usize];
    Event {
        comment: from.comment.clone(),
        action: from.action.clone(),
        timing: from.timing,
        position: from.position,
        max_wait_secs: from.max_wait_secs,
        lock_first: from.lock_first,
        ..e.clone()
    }
}

/// Prochain événement qui fera quelque chose, tel qu'il passera, et son heure (secondes depuis minuit aujourd'hui).
pub fn next_event(events: &[Event], now: chrono::NaiveDateTime) -> Option<(Event, i64)> {
    let sod = chrono::Timelike::num_seconds_from_midnight(&now) as i64;
    let days: Vec<_> = (0..8).map(|d| now.date() + chrono::Duration::days(d)).map(|d| (d, d.format("%Y-%m-%d").to_string(), chrono::Datelike::weekday(&d).num_days_from_monday() as usize)).collect();
    let mut best: Option<(i64, Event)> = None;
    for e in events.iter().filter(|e| e.enabled) {
        for (d, (day, key, wd)) in days.iter().enumerate() {
            let after = if d == 0 { sod } else { -1 };
            let at = after + 1 + e.wait(after);
            if at >= 86400 || !e.on_day(key, *wd) {
                continue;
            }
            let when = d as i64 * 86400 + at;
            if best.as_ref().is_some_and(|b| b.0 <= when) {
                break;
            }
            let real = event_on(events, e, *day);
            if real.action != EventAction::Nothing {
                best = Some((when, real));
                break;
            }
        }
    }
    best.map(|(when, e)| (e, when))
}

/// « 15:00:00 », ou « xx:00:00 » pour toutes les heures.
pub fn fmt_at(hourly: bool, at: u32) -> String {
    let t = fmt_hms(at as i64);
    if hourly { format!("xx{}", &t[t.len() - 6..]) } else { t }
}

/// Bouton d'un appareil MIDI : nom du port, type de message avec son canal, numéro.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Pad {
    pub device: String,
    pub status: u8,
    pub num: u8,
}

/// Une cartouche ; sans fichier, la case est vide.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Cart {
    pub id: u64,
    pub name: String,
    pub path: String,
    /// Longueur du fichier ; zéro tant qu'elle n'est pas connue.
    pub duration: f64,
    pub kind: ItemKind,
    pub start: f64,
    /// Point Fin, suivi du fondu. Il ne sert que si `whole` est faux.
    pub end: f64,
    /// Joue jusqu'au bout du fichier.
    pub whole: bool,
    pub fade_out: f64,
    pub volume: u8,
    pub color: Option<[u8; 3]>,
    pub looped: bool,
    /// Touche du clavier, par exemple « Ctrl+F1 » ; vide : aucune.
    pub key: String,
    pub pad: Option<Pad>,
    pub lufs: Option<f32>,
    pub peak: Option<f32>,
}

impl Default for Cart {
    fn default() -> Self {
        Cart {
            id: 0,
            name: String::new(),
            path: String::new(),
            duration: 0.0,
            kind: ItemKind::File,
            start: 0.0,
            end: 0.0,
            whole: true,
            fade_out: 0.0,
            volume: 100,
            color: None,
            looped: false,
            key: String::new(),
            pad: None,
            lufs: None,
            peak: None,
        }
    }
}

impl Cart {
    pub fn is_empty(&self) -> bool {
        self.path.trim().is_empty()
    }
    /// S'arrête-t-elle à son point Fin ?
    pub fn cut(&self) -> bool {
        !self.whole && self.end > self.start + 0.05
    }
    /// Position où le son se tait ; zéro si elle n'est pas connue.
    pub fn stop_at(&self) -> f64 {
        if !self.cut() {
            return self.duration;
        }
        let e = self.end + if self.looped { 0.0 } else { self.fade_out };
        if self.duration > 0.0 { e.min(self.duration) } else { e }
    }
    /// Durée entendue ; zéro si elle n'est pas connue.
    pub fn length(&self) -> f64 {
        (self.stop_at() - self.start).max(0.0)
    }
}

/// Effet d'un second appui sur une cartouche en cours.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Again {
    #[default]
    Stop,
    Pause,
    Restart,
}

/// Banque de cartouches, par exemple celle d'un animateur.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct CartBank {
    pub id: u64,
    pub name: String,
    pub cols: usize,
    pub rows: usize,
    /// Plusieurs sons à la fois ; sinon le nouveau éteint les autres.
    pub overlap: bool,
    pub again: Again,
    /// Rangée par rangée. Peut dépasser la grille affichée si on l'a réduite.
    pub carts: Vec<Cart>,
}

impl Default for CartBank {
    fn default() -> Self {
        CartBank { id: 0, name: String::new(), cols: 5, rows: 5, overlap: false, again: Again::Stop, carts: vec![] }
    }
}

impl CartBank {
    pub fn shown(&self) -> usize {
        self.cols.clamp(1, 12) * self.rows.clamp(1, 10)
    }
    /// Cartouches que la grille, réduite, ne montre plus.
    pub fn hidden(&self) -> usize {
        self.carts.iter().skip(self.shown()).filter(|c| !c.is_empty()).count()
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum FadeCurve {
    Linear,
    Logarithmic,
    Exponential,
    SCurve,
}

impl FadeCurve {
    pub const ALL: [FadeCurve; 4] = [
        FadeCurve::Linear,
        FadeCurve::Logarithmic,
        FadeCurve::Exponential,
        FadeCurve::SCurve,
    ];
    pub fn label(&self) -> &'static str {
        match self {
            FadeCurve::Linear => t!("Linéaire"),
            FadeCurve::Logarithmic => t!("Logarithmique (naturelle)"),
            FadeCurve::Exponential => t!("Exponentielle (rapide)"),
            FadeCurve::SCurve => t!("Courbe en S"),
        }
    }
    /// t = avancement 0..1 du fondu ; renvoie le gain restant 1..0
    pub fn gain(&self, t: f64) -> f64 {
        let t = t.clamp(0.0, 1.0);
        match self {
            FadeCurve::Linear => 1.0 - t,
            // baisse perçue régulière : gain = 10^(-3t) normalisé (≈ -60 dB en fin)
            FadeCurve::Logarithmic => {
                let g = 10f64.powf(-3.0 * t);
                ((g - 0.001) / 0.999).max(0.0)
            }
            FadeCurve::Exponential => (1.0 - t).powi(3),
            FadeCurve::SCurve => 0.5 + 0.5 * (std::f64::consts::PI * t).cos(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Settings {
    /// Langue de l'interface : « fr » ou « en ».
    pub lang: String,
    /// Couleurs de l'interface (`theme::set_theme`).
    pub theme: String,
    /// Masque les textes qui expliquent les fonctions (`theme::hint`).
    pub hide_hints: bool,
    pub station: String,
    pub program: String,
    pub start_automatic: bool,
    pub start_with_os: bool,
    pub start_playlists: bool,
    /// Mettre les playlists expirées à la corbeille chaque jour.
    pub bin_expired: bool,
    /// Jours dans la corbeille avant la suppression définitive ; 0 : jamais.
    pub bin_days: u32,
    pub start_sequences: bool,
    pub start_events: bool,
    /// Volume de fond pendant un voice outro/track/intro (%)
    pub bg_volume: u8,
    /// Durée du fade in/out du fondu en arrière-plan (s)
    pub bg_fade: f64,
    /// fondu de sortie par défaut appliqué aux nouvelles chansons (s)
    pub default_fade: f64,
    /// Ne pas jouer le même artiste pendant (minutes)
    pub artist_sep_min: u32,
    /// Ne pas jouer le même titre pour (minutes)
    pub title_sep_min: u32,
    /// Ne pas jouer le même album pour (minutes)
    pub album_sep_min: u32,
    /// Règle de la veille : une chanson ne repasse pas autour de l'heure où elle est passée hier,
    /// de tant de minutes avant cette heure à tant de minutes après.
    pub eve_before_min: u32,
    pub eve_after_min: u32,
    /// Solution de repli : quand aucune chanson ne respecte les délais, une chanson de ces critères passe, sans
    /// aucun délai ni règle de la veille.
    pub rescue_on: bool,
    pub rescue: RandomRule,
    /// Le générateur ne joue que les chansons dont l'appréciation est dans cet intervalle
    pub gen_rating_min: u8,
    pub gen_rating_max: u8,
    /// Courbe des fondus de sortie
    pub fade_curve: FadeCurve,
    /// Courbe de la baisse du fond sonore pendant un voice track
    pub duck_curve: FadeCurve,
    /// Horloge du générateur : suite de catégories répétée chaque heure
    pub clock: Vec<String>,
    pub songs_per_hour: u32,
    pub music_folders: Vec<String>,
    pub folder_last_used: std::collections::HashMap<String, i64>,
    /// Retirer chaque jour les dossiers inutilisés, et date du dernier passage.
    pub folders_auto: bool,
    pub folders_checked: i64,
    pub voice_folder: String,
    /// Dernier tapis choisi pour un voice track.
    pub voice_carpet: String,
    pub voice_fill: bool,
    pub output_device: String,
    pub preview_device: String,
    /// Pré-écoute sur la carte de l'antenne : c'est voulu, ne plus le rappeler.
    pub preview_on_air_ok: bool,
    pub cart_device: String,
    pub input_device: String,
    pub aux_input_device: String,
    /// Format de l'enregistreur, et secondes de la chanson précédente jouées avant l'enregistrement.
    pub rec_codec: crate::streaming::Codec,
    pub rec_bitrate: u32,
    pub rec_preroll: u32,
    pub rec_mono: bool,
    pub sequences_enabled: bool,
    pub playlists_enabled: bool,
    pub events_enabled: bool,
    pub normalize_enabled: bool,
    pub normalize_lufs: f32,
    pub hit_rotation_days: u32,
    pub log_enabled: bool,
    /// Compter ce PC parmi les utilisateurs (`ping.rs`).
    pub usage_stats: bool,
    /// Détail technique du son dans le journal, pour une recherche de panne.
    pub log_diag: bool,
    /// Synchronisation automatique de l'horloge affichée avec l'horloge atomique (NTP), une fois par jour.
    pub ntp_sync: bool,
    /// Playlist mise en boucle quand il n'y a plus rien à jouer ; aucune = générateur automatique.
    pub fallback_loop: Option<u64>,
    /// Après une coupure, une playlist programmée (hors boucle) reprend au titre prévu à l'heure qu'il est (catch_up.rs).
    pub catch_up: bool,
    /// Relevé d'antenne : un fichier par jour pour les chansons, un pour les publicités.
    pub air_log: bool,
    /// Relever le nombre d'auditeurs des encodeurs en marche.
    pub audience: bool,
    /// Quotas de diffusion à respecter.
    pub quotas: Vec<crate::quota::Quota>,
    /// Répartition des publicités : éloigner les clients de même type.
    pub ads_apart: bool,
    /// Traiter chaque séquence publicitaire à l'antenne comme un seul bloc indissociable.
    pub ads_as_block: bool,
    /// Empêcher la suppression des publicités et séquences publicitaires à l'antenne.
    pub ads_lock_delete: bool,
    /// Une publicité appelée à son heure prend la place de celle qui attendait encore.
    pub ads_single: bool,
    /// Ce qui est « forcé » a le droit de couper l'objet en cours (changés par une action).
    pub force_events: bool,
    pub force_ads: bool,
    /// Sauvegarde automatique des données : fréquence en heures, durée de conservation en jours.
    pub backup_keep_days: u32,
    pub master_volume: u8,
    pub weather_city: String,
    pub categories: Vec<String>,
    pub genres: Vec<String>,
    pub languages: Vec<String>,
    /// Couleurs de fond des chansons et des jingles dans les playlists.
    pub color_rules: Vec<crate::colors::ColorRule>,
    /// Détecteur de silence : secondes sans son à l'antenne avant de passer à l'objet suivant.
    pub silence_enabled: bool,
    /// Prévenir quand internet ne répond plus.
    pub net_watch: bool,
    /// Recherches par IA.
    pub ai: crate::ai::AiCfg,
    pub silence_secs: u32,
    /// Time stretch : accélération et ralentissement maximum des chansons (%).
    pub stretch_fast: f64,
    pub stretch_slow: f64,
    /// En manuel, demander quoi faire de ce qui arrive à son heure.
    pub manual_ask: bool,
    /// Jamais deux jingles ou habillages de suite à l'antenne : le deuxième est retiré (`double_jingles`).
    pub no_double_jingles: bool,
    /// Touches et boutons MIDI des commandes principales.
    #[serde(deserialize_with = "crate::controls::read")]
    pub controls: Vec<crate::controls::Shortcut>,
    /// Actions enregistrées, lancées par une touche, un bouton, RT Link ou une autre action.
    pub action_sets: Vec<ActionSet>,
    pub midi: bool,
    /// Barre latérale gauche réduite en mode compact (icônes seules).
    pub nav_collapsed: bool,
    /// Colonne de droite de la page à l'antenne (À suivre, Histoire, Recherche) réduite à un bouton.
    pub info_collapsed: bool,
    /// Colonnes de la liste des chansons choisies à la main ; `None` : celles que la place permet.
    pub song_columns: Option<Vec<String>>,
    /// Serveur de contrôle à distance (`rtone-remote`).
    pub remote: crate::remote::RemoteCfg,
    /// Verrouillage global par code PIN / mot de passe et permissions par section.
    pub lock: LockCfg,
}

/// Permissions granulaires pour une section : ajouter, éditer, supprimer.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct Perm {
    pub add: bool,
    pub edit: bool,
    pub delete: bool,
}

impl Default for Perm {
    fn default() -> Self {
        Self { add: true, edit: true, delete: true }
    }
}

impl Perm {
    pub fn set_all(&mut self, v: bool) {
        self.add = v;
        self.edit = v;
        self.delete = v;
    }
}

/// Verrouillage global par code d'accès (sans comptes utilisateurs).
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct LockCfg {
    pub enabled: bool,
    pub pin: String,
    pub songs: Perm,
    pub jingles: Perm,
    pub playlists: Perm,
    pub ads: Perm,
    /// Agenda / News.
    pub news: Perm,
    pub events: Perm,
    pub streams: Perm,
    /// Enregistrements et téléchargements programmés.
    pub recordings: Perm,
    pub allow_clear_queue: bool,
    pub allow_toggle_auto: bool,
}

impl Default for LockCfg {
    fn default() -> Self {
        Self {
            enabled: false,
            pin: String::new(),
            songs: Perm::default(),
            jingles: Perm::default(),
            playlists: Perm::default(),
            ads: Perm::default(),
            news: Perm::default(),
            events: Perm::default(),
            streams: Perm::default(),
            recordings: Perm::default(),
            allow_clear_queue: true,
            allow_toggle_auto: true,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            station: "RT One".into(),
            lang: "fr".into(),
            theme: "dark".into(),
            hide_hints: false,
            program: String::new(),
            start_automatic: true,
            color_rules: vec![],
            silence_enabled: true,
            net_watch: true,
            ai: Default::default(),
            silence_secs: 15,
            stretch_fast: 2.0,
            stretch_slow: 2.0,
            manual_ask: true,
            no_double_jingles: false,
            controls: crate::controls::Shortcut::first(),
            action_sets: vec![],
            midi: true,
            nav_collapsed: false,
            info_collapsed: false,
            song_columns: None,
            remote: crate::remote::RemoteCfg::default(),
            lock: LockCfg::default(),
            start_with_os: false,
            start_playlists: true,
            bin_expired: true,
            bin_days: 0,
            start_sequences: true,
            start_events: true,
            bg_volume: 20,
            bg_fade: 1.0,
            default_fade: 2.0,
            artist_sep_min: 60,
            title_sep_min: 180,
            album_sep_min: 120,
            eve_before_min: 120,
            eve_after_min: 120,
            rescue_on: false,
            rescue: RandomRule::default(),
            gen_rating_min: 1,
            gen_rating_max: 10,
            fade_curve: FadeCurve::SCurve,
            duck_curve: FadeCurve::SCurve,
            clock: vec![
                "Hits".into(),
                "Récurrent".into(),
                "Gold".into(),
                "Nouveauté".into(),
                "Hits".into(),
                "Récurrent".into(),
                "Gold".into(),
                "Hits".into(),
                "Découverte".into(),
                "Récurrent".into(),
                "Gold".into(),
                "Hits".into(),
                "Nouveauté".into(),
                "Récurrent".into(),
            ],
            songs_per_hour: 14,
            music_folders: vec![],
            folder_last_used: std::collections::HashMap::new(),
            folders_auto: true,
            folders_checked: 0,
            voice_folder: String::new(),
            voice_carpet: String::new(),
            voice_fill: false,
            output_device: "Sortie par défaut".into(),
            preview_device: "Sortie par défaut".into(),
            preview_on_air_ok: false,
            cart_device: "Sortie par défaut".into(),
            input_device: "Entrée par défaut".into(),
            aux_input_device: "Entrée par défaut".into(),
            rec_codec: crate::streaming::Codec::Wav,
            rec_bitrate: 192,
            rec_preroll: 5,
            rec_mono: false,
            sequences_enabled: true,
            playlists_enabled: true,
            events_enabled: true,
            normalize_enabled: true,
            normalize_lufs: -10.0,
            hit_rotation_days: 21,
            log_enabled: true,
            usage_stats: true,
            log_diag: false,
            ntp_sync: true,
            air_log: true,
            audience: true,
            quotas: vec![],
            ads_apart: false,
            ads_as_block: false,
            ads_lock_delete: false,
            ads_single: true,
            force_events: true,
            force_ads: true,
            fallback_loop: None,
            catch_up: false,
            backup_keep_days: 30,
            master_volume: 100,
            weather_city: "Ma ville".into(),
            categories: vec![
                "Hits".into(),
                "Récurrent".into(),
                "Gold".into(),
                "Nouveauté".into(),
                "Découverte".into(),
                t!("Jingle").into(),
            ],
            genres: vec![
                "Alternatif".into(),
                "Club".into(),
                "Country".into(),
                "Dance".into(),
                "Disco".into(),
                "Electro".into(),
                "Funk".into(),
                "Groove/RnB".into(),
                "Jazz".into(),
                "Latino".into(),
                "Pop".into(),
                "Rap".into(),
                "Reggae".into(),
                "Rock".into(),
                "Slow".into(),
                "Techno".into(),
                "Variété".into(),
            ],
            languages: vec![
                "Français".into(),
                "Anglais".into(),
                "Espagnol".into(),
                "Italien".into(),
                "Néerlandais".into(),
                "Allemand".into(),
                "Portugais".into(),
                "Instrumental".into(),
            ],
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct LogEntry {
    pub when: i64,
    pub title: String,
    pub kind: ItemKind,
    pub props: String,
    pub song_id: Option<u64>,
    pub path: String,
    /// Détail d'une publicité, pour le rapport.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ad: Option<crate::airlog::AdInfo>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Jingle {
    pub id: u64,
    pub title: String,
    /// Famille libre (ex: Top horaire, Sweeper, Matinale...)
    pub family: String,
    /// Groupe libre (ex: Émission matin, Weekend...)
    pub group: String,
    pub path: String,
    pub duration: f64,
    pub marks: Marks,
    pub fade_out: f64,
    pub enabled: bool,
    pub volume: u8,
    pub comment: String,
    pub lufs: Option<f32>,
    pub peak: Option<f32>,
    pub points: crate::automix::Points,
    /// Quand il peut être tiré au sort : heures, jours, mois.
    pub hours: Vec<bool>,
    pub days: Vec<bool>,
    pub months: Vec<bool>,
}

impl Default for Jingle {
    fn default() -> Self {
        Jingle {
            id: 0,
            title: String::new(),
            family: String::new(),
            group: String::new(),
            path: String::new(),
            duration: 0.0,
            marks: Marks::default(),
            fade_out: 0.0,
            enabled: true,
            volume: 100,
            comment: String::new(),
            lufs: None,
            peak: None,
            points: Default::default(),
            hours: vec![true; 24],
            days: vec![true; 7],
            months: vec![true; 12],
        }
    }
}

/// Passage d'une chanson à l'antenne.
#[derive(Serialize, Deserialize, Clone, Copy, Debug)]
pub struct SongPlay {
    pub when: i64,
    pub song: u64,
}

/// Politique de nommage lorsqu'un enregistrement porte déjà le même nom.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum RecConflict {
    /// Ajoute la date et l'heure dans le nom (ex : Émission_2026-12-24_17h00.wav).
    #[default]
    AddDateTime,
    /// Ajoute uniquement la date (ex : Émission_2026-12-24.wav, puis _2 si déjà présent).
    AddDate,
    /// Garde le même nom et écrase le fichier existant (ex : Émission.wav).
    Overwrite,
    /// Garde le même nom et ajoute un numéro s'il existe déjà (ex : Émission_2.wav).
    NumberSuffix,
}

impl RecConflict {
    pub const ALL: [RecConflict; 4] = [
        RecConflict::AddDateTime,
        RecConflict::AddDate,
        RecConflict::Overwrite,
        RecConflict::NumberSuffix,
    ];
    pub fn label(self) -> &'static str {
        match self {
            RecConflict::AddDateTime => t!("Ajouter la date et l'heure"),
            RecConflict::AddDate => t!("Ajouter la date (JJ-MM-AAAA)"),
            RecConflict::Overwrite => t!("Écraser le fichier existant"),
            RecConflict::NumberSuffix => t!("Conserver et numéroter (_2, _3...)"),
        }
    }
}

/// Enregistrement programmé (comme la pige, mais sur des plages horaires spécifiques).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct ScheduledRecording {
    pub id: u64,
    pub name: String,
    pub enabled: bool,
    /// Heure de début (secondes depuis minuit, 0..86400).
    pub start_time: u32,
    /// Heure de fin (secondes depuis minuit, 0..86400).
    /// Si `end_time <= start_time`, la plage se poursuit après minuit.
    pub end_time: u32,
    /// Jours de la semaine (0 = Lun .. 6 = Dim) pour la récurrence hebdomadaire.
    pub days: Vec<bool>,
    /// Date de début (AAAA-MM-JJ), vide = sans limite.
    pub date_from: String,
    /// Date de fin (AAAA-MM-JJ), vide = sans limite.
    pub date_to: String,
    /// Enregistrer avec le traitement de son (DSP/VST du bus webcast).
    pub apply_dsp: bool,
    /// Dossier de destination (vide = dossier de la pige).
    pub folder: String,
    /// Qualité choisie dans la fiche, ou par l'action qui l'a lancé sous un nom ; absente : celle de la pige.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<RecQuality>,
    /// Envoyer le fichier terminé sur le serveur FTP.
    pub ftp: bool,
    /// Comportement si un fichier du même nom existe déjà.
    pub conflict: RecConflict,
    /// S'arrête pendant les publicités et reprend après, dans le même fichier.
    pub pause_ads: bool,
    /// Dernière date d'enregistrement (AAAA-MM-JJ).
    pub last_recorded: String,
    /// Plage (jour et heure de début) déjà commencée : relancé dedans, l'enregistrement continue dans un autre fichier.
    pub last_slot: String,
}

impl Default for ScheduledRecording {
    fn default() -> Self {
        ScheduledRecording {
            id: 0,
            name: t!("Nouvel enregistrement").into(),
            enabled: true,
            start_time: 10 * 3600,
            end_time: 11 * 3600,
            days: vec![true; 7],
            date_from: String::new(),
            date_to: String::new(),
            apply_dsp: true,
            folder: String::new(),
            format: None,
            ftp: false,
            pause_ads: false,
            conflict: RecConflict::AddDateTime,
            last_recorded: String::new(),
            last_slot: String::new(),
        }
    }
}

impl ScheduledRecording {
    /// Indique si cet enregistrement doit être actif à l'instant `now`,
    /// en respectant la plage horaire (y compris après minuit), la récurrence
    /// hebdomadaire des jours cochés et l'intervalle de dates éventuel.
    pub fn is_active_at(&self, now: chrono::DateTime<chrono::Local>) -> bool {
        self.slot_day(now).is_some()
    }

    /// La plage en cours ; vide en dehors.
    pub fn slot_at(&self, now: chrono::DateTime<chrono::Local>) -> String {
        self.slot_day(now).map_or(String::new(), |d| format!("{d} {}", self.start_time))
    }

    /// Jour où a commencé la plage en cours.
    fn slot_day(&self, now: chrono::DateTime<chrono::Local>) -> Option<chrono::NaiveDate> {
        use chrono::{Datelike, NaiveDate, Timelike};
        if !self.enabled || self.start_time == self.end_time {
            return None;
        }
        let sod = now.num_seconds_from_midnight();
        let ref_date = if self.end_time > self.start_time {
            if sod < self.start_time || sod >= self.end_time {
                return None;
            }
            now.date_naive()
        } else if sod >= self.start_time {
            now.date_naive()
        } else if sod < self.end_time {
            now.date_naive().pred_opt().unwrap_or_else(|| now.date_naive())
        } else {
            return None;
        };

        let wd = ref_date.weekday().num_days_from_monday() as usize;
        if !self.days.get(wd).copied().unwrap_or(false) {
            return None;
        }

        let df = self.date_from.trim();
        if !df.is_empty() {
            if let Ok(from) = NaiveDate::parse_from_str(df, "%Y-%m-%d") {
                if ref_date < from {
                    return None;
                }
            }
        }
        let dt = self.date_to.trim();
        if !dt.is_empty() {
            if let Ok(to) = NaiveDate::parse_from_str(dt, "%Y-%m-%d") {
                if ref_date > to {
                    return None;
                }
            }
        }
        Some(ref_date)
    }
}

/// Habillage des séquences publicitaires : éléments joués avant, entre chaque pub, et après.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct AdPackaging {
    pub id: u64,
    pub name: String,
    pub before: Vec<PlaylistItem>,
    pub between: Vec<PlaylistItem>,
    pub after: Vec<PlaylistItem>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Database {
    pub songs: Vec<Song>,
    pub jingles: Vec<Jingle>,
    pub ext_streams: Vec<crate::streams::ExtStream>,
    pub playlists: Vec<SavedPlaylist>,
    pub clients: Vec<Client>,
    pub spots: Vec<Spot>,
    pub sequences: Vec<Sequence>,
    /// Habillage par défaut des coupures pub (avant, entre chaque pub, après).
    pub ad_packaging: AdPackaging,
    /// Habillages publicitaires supplémentaires (nommés), sélectionnables par séquence.
    pub ad_packagings: Vec<AdPackaging>,
    /// Agendas et flashs d'informations.
    pub bulletins: Vec<crate::news::Bulletin>,
    /// Passages programmés date par date depuis les fiches client.
    pub spot_plan: Vec<Placement>,
    pub events: Vec<Event>,
    pub scheduled_recordings: Vec<ScheduledRecording>,
    pub scheduled_downloads: Vec<crate::download::ScheduledDownload>,
    /// Cases de l'ancien cartoucheur, reprises dans la première banque.
    pub carts: Vec<Cart>,
    pub cart_banks: Vec<CartBank>,
    /// Banque chargée.
    pub cart_bank: u64,
    pub settings: Settings,
    pub history: Vec<LogEntry>,
    /// Passages des trois derniers jours, pour les règles Day part.
    pub play_log: Vec<SongPlay>,
    pub spot_log: Vec<LogEntry>,
    pub next_id: u64,
    pub queue: Vec<PlaylistItem>,
    /// Repères des blocs de publicité venus à leur heure ou par un événement, et pas encore commencés.
    pub called_ads: Vec<u64>,
    /// Points réglés à la main sur des fichiers sans fiche (fichier, superposition, fond sonore), par emplacement et par nom.
    #[serde(default)]
    pub bed_presets: std::collections::BTreeMap<String, BedPreset>,
    /// Un réglage vient d'être retenu : à sauvegarder.
    #[serde(skip)]
    pub points_dirty: bool,
    /// Publicités dont on vient de demander « Points auto » : leur fichier est recalculé, sans reprendre les points connus.
    #[serde(skip)]
    pub recalc: Vec<String>,
    /// Dernier fichier mesuré par `remember_bed`, appelée sans arrêt pendant qu'on tire un curseur.
    #[serde(skip)]
    pub measured: Option<(String, std::time::Instant, f64)>,
    pub webcast: crate::streaming::WebcastCfg,
    pub ftp: crate::ftp::FtpCfg,
}

/// Paramètres mémorisés d'un fichier de fond sonore externe (clé : nom de fichier sans le dossier).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct BedPreset {
    pub marks: Marks,
    pub fade_out: f64,
    pub volume: u8,
    /// Durée du fichier quand il a été réglé (0 : inconnue). Un flash remplacé sous le même nom ne reprend pas
    /// les points de l'ancien.
    pub len: f64,
}

impl BedPreset {
    fn fits(&self, len: f64) -> bool {
        fits(&self.marks, self.len, len)
    }
}

/// Ces points, posés sur un fichier de durée `made`, valent-ils pour un fichier de durée `len` ? Zéro : inconnue.
fn fits(m: &Marks, made: f64, len: f64) -> bool {
    len <= 0.0 || (m.end <= len + 0.5 && (made <= 0.0 || (made - len).abs() <= 1.0))
}

/// Même fichier : ni les majuscules ni le sens des barres ne comptent.
pub fn same_path(a: &str, b: &str) -> bool {
    let (a, b) = (a.trim().as_bytes(), b.trim().as_bytes());
    let c = |x: u8| if x == b'/' { b'\\' } else { x.to_ascii_lowercase() };
    !a.is_empty() && a.len() == b.len() && a.iter().zip(b).all(|(x, y)| c(*x) == c(*y))
}

/// Fiches que `Database::share_points` a le droit de changer (Configuration > Verrouillage).
#[derive(Clone, Copy)]
pub struct May {
    pub jingles: bool,
    pub ads: bool,
    pub news: bool,
    pub songs: bool,
}

impl May {
    pub const ALL: May = May { jingles: true, ads: true, news: true, songs: true };
}

/// Points d'un fichier retrouvés dans la base. `volume` : celui réglé avec eux.
pub struct FilePoints {
    pub marks: Marks,
    pub fade: f64,
    pub volume: Option<u8>,
}

/// Jingles ou habillages qui en suivent un autre sans rien entre les deux. `after` : c'est un jingle qui joue.
/// L'habillage d'une publicité reste toujours : c'est le jingle voisin, avant ou après, qui est en trop.
pub fn double_jingles(items: &[PlaylistItem], mut after: bool) -> Vec<usize> {
    let mut out = vec![];
    let mut last = None;
    for (i, it) in items.iter().enumerate() {
        let ad = it.sequence_id.is_some();
        if it.keeps_neighbours() && !crate::ads::is_standalone_seq_marker(items, i) {
            continue;
        }
        if it.kind != ItemKind::Jingle {
            (after, last) = (false, None);
        } else if !after {
            (after, last) = (true, (!ad).then_some(i));
        } else if ad {
            out.extend(last.take());
        } else {
            out.push(i);
        }
    }
    out
}

/// Ce que couvre chaque fond sonore de la liste, comme à l'antenne : il s'arrête au départ du prochain élément qui
/// n'est ni une voix ni une superposition. `live` : un fond joue déjà.
pub fn bed_links(items: &[PlaylistItem], live: bool) -> Vec<Option<crate::widgets::BedLink>> {
    use ItemKind::*;
    let real = |i: usize| !matches!(items[i].kind, Command | Comment | SequenceMarker | Delay);
    let stop = |i: usize| {
        let it = &items[i];
        // Une voix ne coupe pas le fond qui part avec elle.
        let own = it.kind.is_voice() && items[..i].iter().rev().find(|p| !matches!(p.kind, Command | Comment | SequenceMarker)).is_some_and(|p| p.kind == Bed);
        it.ends_bed() || (it.stop_bed && !own) || it.kind == Template || [&it.on_start, &it.command.clone().into_iter().collect()].iter().any(|l| l.contains(&self::Command::StopBed))
    };
    crate::widgets::bed_links(items.len(), live, |i| items[i].kind == Bed, stop, real)
}

/// Voir `Database::preset`.
pub fn find_preset<'a>(all: &'a std::collections::BTreeMap<String, BedPreset>, path: &str, len: f64) -> Option<&'a BedPreset> {
    Database::preset_keys(path).filter_map(|k| all.get(&k)).find(|p| p.fits(len))
}

/// Des fiches de chansons ont changé (avant et après, sous forme de lignes) : titre, fichier, niveau et fondu suivent,
/// sauf ce qui a été réglé sur la ligne elle-même.
pub fn follow_songs<'a>(items: impl Iterator<Item = &'a mut PlaylistItem>, changed: &std::collections::HashMap<u64, (PlaylistItem, PlaylistItem)>) {
    for it in items {
        let Some((old, new)) = it.song_id.and_then(|id| changed.get(&id)) else { continue };
        let moved = old.path != new.path;
        if it.title == old.title || moved {
            it.title = new.title.clone();
        }
        if moved {
            it.path = new.path.clone();
        }
        if (it.fade_out - old.fade_out).abs() < 0.005 {
            it.fade_out = new.fade_out;
        }
        (it.lufs, it.peak) = (new.lufs, new.peak);
    }
}

/// Voir `Database::spread_points`.
pub fn adopt_points<'a>(items: impl Iterator<Item = &'a mut PlaylistItem>, path: &str, old: &Marks, marks: &Marks, fade: f64) {
    for it in items.filter(|i| !i.refrain && (i.passes_over() || i.external() || (i.song_id.is_none() && matches!(i.kind, ItemKind::Jingle | ItemKind::Spot))) && same_path(&i.path, path)) {
        let whole = [old, marks].iter().any(|m| (m.end - it.marks.end).abs() < 0.5);
        if (it.no_points() && whole) || crate::csv_io::same_marks(&it.marks, old) {
            (it.marks, it.fade_out, it.points) = (marks.clone(), fade, crate::automix::Points::Done);
        }
    }
}

impl Jingle {
    /// Peut être tiré au sort à ce moment ?
    pub fn airs(&self, m: &crate::airtime::Moment) -> bool {
        m.fits(&self.months, &self.days, &self.hours)
    }
    pub fn limited(&self) -> bool {
        crate::airtime::limited(&self.months, &self.days, &self.hours)
    }
    /// Durée à l'antenne : de Début à Next.
    pub fn length(&self) -> f64 {
        if self.marks.end > 0.0 { (self.marks.end - self.marks.start).max(0.0) } else { self.duration }
    }
    /// Un point autre que Next est posé.
    fn shaped(&self) -> bool {
        self.marks.start > 0.005 || self.marks.intro > 0.005 || self.marks.outro > 0.005 || self.fade_out > 0.005
    }
}

impl Database {
    /// Plus grand numéro déjà donné, toutes listes confondues.
    fn last_id(&self) -> u64 {
        let lists = self.playlists.iter().flat_map(|p| p.items.iter().chain(&p.template_items));
        std::iter::empty()
            .chain(self.songs.iter().map(|x| x.id))
            .chain(self.jingles.iter().map(|x| x.id))
            .chain(self.ext_streams.iter().map(|x| x.id))
            .chain(self.playlists.iter().map(|x| x.id))
            .chain(self.clients.iter().map(|x| x.id))
            .chain(self.spots.iter().map(|x| x.id))
            .chain(self.sequences.iter().map(|x| x.id))
            .chain(self.ad_packagings.iter().map(|x| x.id))
            .chain(self.bulletins.iter().flat_map(|b| [b.id, b.pack.id].into_iter().chain(b.stories.iter().map(|s| s.id))))
            .chain(self.all_packs().flat_map(|p| p.before.iter().chain(&p.between).chain(&p.after)).map(|x| x.uid))
            .chain(self.events.iter().map(|x| x.id))
            .chain(self.scheduled_recordings.iter().map(|x| x.id))
            .chain(self.scheduled_downloads.iter().map(|x| x.id))
            .chain(self.cart_banks.iter().map(|x| x.id))
            .chain(self.queue.iter().chain(lists).map(|x| x.uid))
            // Les playlists venues de RT Link portent l'heure en millisecondes : elles ont leur propre plage.
            .filter(|id| *id < 1_000_000_000_000)
            .max()
            .unwrap_or(0)
    }

    pub fn new_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }
    /// Clé de mémorisation d'un fond sonore : nom du fichier en minuscules, quel que soit son dossier.
    pub fn bed_key(path: &str) -> Option<String> {
        let name = crate::files::key(path).trim().to_string();
        (!name.is_empty()).then_some(name)
    }
    /// Un réglage se retrouve par l'emplacement du fichier, ou par son nom s'il a été déplacé.
    fn preset_keys(path: &str) -> impl Iterator<Item = String> {
        let full = path.trim().to_lowercase();
        Some(full).filter(|p| !p.is_empty()).into_iter().chain(Self::bed_key(path))
    }
    /// Points retenus pour ce fichier. `len` : sa durée (0 : inconnue), pour ne pas prendre ceux d'un autre du même nom.
    pub fn preset(&self, path: &str, len: f64) -> Option<&BedPreset> {
        find_preset(&self.bed_presets, path, len)
    }
    /// Où reprend ce fichier joué comme tapis, d'après ses points retenus ou sa fiche de jingle.
    pub fn loop_point(&self, path: &str) -> f64 {
        let marks = self.preset(path, 0.0).map(|p| &p.marks).or_else(|| self.jingles.iter().find(|j| j.path.eq_ignore_ascii_case(path)).map(|j| &j.marks));
        marks.map_or(0.0, |m| m.start.max(m.intro))
    }
    /// Retient les points d'un fichier sans fiche dans la base.
    pub fn remember_bed(&mut self, it: &PlaylistItem) {
        if it.external() {
            let now = std::time::Instant::now();
            let len = match &self.measured {
                Some((p, t, d)) if *p == it.path && now.duration_since(*t).as_secs() < 20 => *d,
                _ => crate::audio::quick_duration(&it.path).unwrap_or(0.0),
            };
            self.measured = Some((it.path.clone(), now, len));
            let p = BedPreset { marks: it.marks.clone(), fade_out: it.fade_out, volume: it.volume, len };
            for k in Self::preset_keys(&it.path) {
                self.points_dirty = true;
                self.bed_presets.insert(k, p.clone());
            }
        }
    }
    /// Retient ce qui a été réglé entre `old` et `new`. Une ligne nouvelle ne remplace jamais un réglage connu.
    pub fn learn_points(&mut self, old: &[PlaylistItem], new: &[PlaylistItem]) {
        for it in new.iter().filter(|i| i.external()) {
            let known = match old.iter().find(|o| o.uid == it.uid && o.path == it.path) {
                Some(o) => o.mixed_as(it),
                None => it.no_points() || self.preset(&it.path, 0.0).is_some(),
            };
            if !known {
                self.remember_bed(it);
            }
        }
    }
    /// Un fichier n'a qu'un jeu de points de mix, où qu'il soit rangé : ses fiches (jingles, publicités, infos, chansons) et
    /// ses lignes d'habillage prennent ceux de `from`. Rend les anciens points de celles qui ont changé.
    pub fn share_points(&mut self, from: &PlaylistItem, may: May) -> Vec<Marks> {
        use crate::automix::Points;
        let (path, new, fade) = (from.path.as_str(), &from.marks, from.fade_out);
        if path.trim().is_empty() || path.contains("://") || new.end <= new.start {
            return vec![];
        }
        let same = |m: &Marks, f: f64| crate::csv_io::same_marks(m, new) && (f - fade).abs() < 0.005;
        let mut olds: Vec<Marks> = vec![];
        let mut put = |m: &mut Marks, f: &mut f64, p: &mut Points| {
            if !same(m, *f) {
                olds.push(std::mem::replace(m, new.clone()));
                (*f, *p) = (fade, Points::Done);
            }
        };
        for j in self.jingles.iter_mut().filter(|j| may.jingles && same_path(&j.path, path)) {
            put(&mut j.marks, &mut j.fade_out, &mut j.points);
        }
        let packs = crate::news::pack_items(&mut self.ad_packaging, &mut self.ad_packagings, &mut self.bulletins);
        for it in packs.filter(|i| i.song_id.is_none() && same_path(&i.path, path)) {
            put(&mut it.marks, &mut it.fade_out, &mut it.points);
        }
        // Un fond sonore ou une superposition ne donne pas son Next à une publicité, une info ou une chanson.
        if !from.passes_over() {
            for s in self.spots.iter_mut().filter(|s| may.ads && same_path(&s.path, path)) {
                put(&mut s.marks, &mut s.fade_out, &mut s.points);
            }
            for s in self.bulletins.iter_mut().flat_map(|b| &mut b.stories).filter(|s| may.news && same_path(&s.path, path)) {
                put(&mut s.marks, &mut s.fade_out, &mut s.points);
            }
            let mut songs = vec![];
            for s in self.songs.iter_mut().filter(|s| may.songs && same_path(&s.path, path)) {
                // Ce que l'autre fiche ne connaît pas (intro, refrain, outro) reste dans celle de la chanson.
                let (o, mut m) = (&s.marks, new.clone());
                let inside = |v: f64| v > m.start && v < m.end;
                let (intro, outro, refrain) = (m.intro <= 0.0 && inside(o.intro), m.outro <= 0.0 && inside(o.outro), m.refrain_out <= 0.0 && inside(o.refrain_out));
                if intro {
                    m.intro = o.intro;
                }
                if outro {
                    m.outro = o.outro;
                }
                if refrain {
                    (m.refrain_in, m.refrain_out) = (o.refrain_in, o.refrain_out);
                }
                if !crate::csv_io::same_marks(o, &m) || (s.fade_out - fade).abs() > 0.005 {
                    let old = (std::mem::replace(&mut s.marks, m.clone()), std::mem::replace(&mut s.fade_out, fade));
                    s.points = Points::Done;
                    songs.push((s.id, old, m));
                }
            }
            for (id, (old, old_fade), m) in songs {
                crate::automix::relay(self, id, (&old, old_fade), (&m, fade));
                olds.push(old);
            }
        }
        self.sync_preset(path, new, fade);
        olds
    }
    /// À l'ouverture : l'habillage des publicités et des agendas reprend le titre et les points de la fiche du jingle.
    /// Un réglage fait à la main dans l'habillage, et retenu pour ce fichier, est le plus récent : la fiche le prend.
    pub fn align_packs(&mut self) {
        use crate::automix::{unset, Points};
        let rows: Vec<PlaylistItem> = self.all_packs().flat_map(|p| p.before.iter().chain(&p.between).chain(&p.after)).filter(|i| i.song_id.is_none() && !i.path.trim().is_empty()).cloned().collect();
        for it in rows {
            let Some(j) = self.jingles.iter().find(|j| same_path(&j.path, &it.path)).cloned() else { continue };
            let ready = j.points == Points::Done || !unset(&j.marks, j.duration);
            // Un fond sonore a le droit de ne pas suivre une fiche où seul Next est posé.
            if it.passes_over() && !j.shaped() {
                continue;
            }
            let hand = self.bed_presets.get(&it.path.trim().to_lowercase()).is_some_and(|p| crate::csv_io::same_marks(&p.marks, &it.marks)) && !it.no_points();
            let (marks, fade) = if hand || !ready { (it.marks.clone(), it.fade_out) } else { (j.marks.clone(), j.fade_out) };
            if ready || hand {
                self.share_points(&PlaylistItem { marks, fade_out: fade, ..it }, May::ALL);
            }
            let packs = crate::news::pack_items(&mut self.ad_packaging, &mut self.ad_packagings, &mut self.bulletins);
            packs.filter(|i| i.song_id.is_none() && !i.passes_over() && same_path(&i.path, &j.path)).for_each(|i| i.title = j.title.clone());
        }
    }
    /// Les points d'une fiche ont changé : ceux retenus pour le même fichier suivent.
    pub fn sync_preset(&mut self, path: &str, marks: &Marks, fade: f64) {
        let known = self.bed_presets.get(&path.trim().to_lowercase());
        if let Some(volume) = known.filter(|p| p.marks != *marks || p.fade_out != fade).map(|p| p.volume) {
            self.remember_bed(&PlaylistItem { kind: ItemKind::Bed, path: path.into(), marks: marks.clone(), fade_out: fade, volume, ..Default::default() });
        }
    }
    /// Points enregistrés pour ce fichier, d'où qu'il soit appelé : ceux réglés sur lui, sinon ceux de sa fiche
    /// (jingle, puis chanson, puis publicité), sinon ceux d'un fichier du même nom rangé ailleurs.
    pub fn file_points(&self, kind: ItemKind, path: &str, len: f64) -> Option<FilePoints> {
        let hand = |k: String| self.bed_presets.get(&k).filter(|p| p.fits(len)).map(|p| FilePoints { marks: p.marks.clone(), fade: p.fade_out, volume: Some(p.volume) });
        let sheet = || {
            let make = |m: &Marks, fade: f64| Some(FilePoints { marks: m.clone(), fade, volume: None });
            // Une fiche encore vide attend son calcul, sauf si elle a été laissée exprès sans points.
            let ready = |m: &Marks, d: f64, p| p == crate::automix::Points::Done || !crate::automix::unset(m, d);
            if let Some(j) = self.jingles.iter().find(|j| same_path(&j.path, path) && fits(&j.marks, j.duration, len)) {
                if j.shaped() || (kind != ItemKind::Bed && ready(&j.marks, j.duration, j.points)) {
                    return make(&j.marks, j.fade_out);
                }
            }
            // Un fond sonore ou une superposition ne prend pas le Next d'une chanson.
            if kind != ItemKind::File {
                return None;
            }
            if let Some(s) = self.songs.iter().find(|s| same_path(&s.path, path) && fits(&s.marks, s.duration, len) && ready(&s.marks, s.duration, s.points)) {
                return make(&s.marks, s.fade_out);
            }
            if let Some(s) = self.spots.iter().find(|s| same_path(&s.path, path) && fits(&s.marks, 0.0, len) && ready(&s.marks, s.duration, s.points)) {
                return make(&s.marks, s.fade_out);
            }
            let s = self.bulletins.iter().flat_map(|b| &b.stories).find(|s| same_path(&s.path, path) && fits(&s.marks, 0.0, len) && ready(&s.marks, s.duration, s.points))?;
            make(&s.marks, s.fade_out)
        };
        hand(path.trim().to_lowercase()).or_else(sheet).or_else(|| hand(Self::bed_key(path)?))
    }
    /// Tous les points connus, par emplacement et par nom, pour qui n'a pas la base sous la main.
    /// `beds` : pour des fonds sonores, qui ne prennent pas une fiche où seul Next est posé.
    pub fn shared_points(&self, beds: bool) -> std::collections::BTreeMap<String, BedPreset> {
        let mut all = std::collections::BTreeMap::new();
        for j in self.jingles.iter().filter(|j| j.shaped() || (!beds && (j.points == crate::automix::Points::Done || !crate::automix::unset(&j.marks, j.duration)))) {
            for k in Self::preset_keys(&j.path) {
                all.insert(k, BedPreset { marks: j.marks.clone(), fade_out: j.fade_out, volume: 100, len: j.duration });
            }
        }
        all.extend(self.bed_presets.clone());
        all
    }
    /// Redonne ses points à un fichier déjà réglé. Une ligne réglée à part garde les siens.
    pub fn apply_bed_preset(&self, it: &mut PlaylistItem) -> bool {
        use crate::automix::Points;
        if !it.external() || it.points == Points::Done || !it.no_points() {
            return false;
        }
        let Some(p) = self.file_points(it.kind, &it.path, it.marks.end) else { return false };
        (it.marks, it.fade_out, it.points) = (p.marks, p.fade, Points::Done);
        it.volume = p.volume.unwrap_or(it.volume);
        true
    }
    /// Lignes « Fichier », « Fond sonore » et « Superposition » de ce fichier, dans la file et les playlists : celles qui avaient
    /// les points `old`, ou aucun, prennent les nouveaux.
    pub fn spread_points(&mut self, path: &str, old: &Marks, marks: &Marks, fade: f64) {
        let lists = self.playlists.iter_mut().flat_map(|p| p.items.iter_mut().chain(&mut p.template_items));
        adopt_points(self.queue.iter_mut().chain(lists), path, old, marks, fade);
    }
    /// Donne leurs points aux lignes ajoutées sans eux, d'où qu'elles viennent. Vrai si quelque chose a changé.
    pub fn recall_points(&mut self) -> bool {
        // La base est lue pendant que les lignes changent.
        let (mut queue, mut lists) = (std::mem::take(&mut self.queue), std::mem::take(&mut self.playlists));
        let mut n = 0;
        let bare = |i: &PlaylistItem| i.external() && i.points != crate::automix::Points::Done && i.no_points();
        if self.all_packs().any(|p| p.before.iter().chain(&p.between).chain(&p.after).any(bare)) {
            let (mut a, mut b, mut c) = (std::mem::take(&mut self.ad_packaging), std::mem::take(&mut self.ad_packagings), std::mem::take(&mut self.bulletins));
            for it in crate::news::pack_items(&mut a, &mut b, &mut c) {
                n += self.apply_bed_preset(it) as usize;
            }
            (self.ad_packaging, self.ad_packagings, self.bulletins) = (a, b, c);
        }
        for it in queue.iter_mut().chain(lists.iter_mut().flat_map(|p| p.items.iter_mut().chain(&mut p.template_items))) {
            n += self.apply_bed_preset(it) as usize;
        }
        (self.queue, self.playlists) = (queue, lists);
        n > 0
    }
    /// Rotation de secours choisie dans la configuration, si elle existe encore.
    pub fn fallback_playlist(&self) -> Option<SavedPlaylist> {
        let id = self.settings.fallback_loop?;
        self.playlists.iter().find(|p| p.id == id).cloned()
    }
    pub fn song(&self, id: u64) -> Option<&Song> {
        self.songs.iter().find(|s| s.id == id)
    }
    /// Un fichier a changé de nom : tout ce qui le désigne suit.
    pub fn moved_file(&mut self, old: &str, new: &str) {
        let lists = self.playlists.iter_mut().flat_map(|p| p.items.iter_mut().chain(&mut p.template_items)).chain(&mut self.queue).map(|i| &mut i.path);
        let sheets = self.songs.iter_mut().map(|s| &mut s.path).chain(self.jingles.iter_mut().map(|j| &mut j.path));
        let news = self.bulletins.iter_mut().flat_map(|b| &mut b.stories).map(|s| &mut s.path);
        for p in lists.chain(sheets).chain(news).filter(|p| *p == old) {
            *p = new.into();
        }
    }

    pub fn song_mut(&mut self, id: u64) -> Option<&mut Song> {
        self.songs.iter_mut().find(|s| s.id == id)
    }
    /// Note le passage d'une chanson à l'antenne.
    pub fn log_play(&mut self, song: u64, when: i64) {
        if let Some(s) = self.song_mut(song) {
            s.plays += 1;
            s.last_play = when;
            self.play_log.retain(|p| when - p.when < 3 * 86_400);
            self.play_log.push(SongPlay { when, song });
        }
    }
    pub fn client_name(&self, id: u64) -> String {
        self.clients
            .iter()
            .find(|c| c.id == id)
            .map(|c| c.name.clone())
            .unwrap_or_else(|| "—".into())
    }
    /// Renvoie l'habillage correspondant à `id` (`None` = habillage par défaut).
    pub fn packaging_by_id(&self, id: Option<u64>) -> &AdPackaging {
        if let Some(id) = id.filter(|&x| x != 0) {
            if let Some(p) = self.ad_packagings.iter().chain(self.bulletins.iter().map(|b| &b.pack)).find(|p| p.id == id) {
                return p;
            }
        }
        &self.ad_packaging
    }
    /// Renvoie en écriture l'habillage correspondant à `id` (`None` = habillage par défaut).
    pub fn active_packaging_mut(&mut self, id: Option<u64>) -> &mut AdPackaging {
        if let Some(id) = id.filter(|&x| x != 0) {
            if let Some(pos) = self.ad_packagings.iter().position(|p| p.id == id) {
                return &mut self.ad_packagings[pos];
            }
            if let Some(pos) = self.bulletins.iter().position(|b| b.pack.id == id) {
                return &mut self.bulletins[pos].pack;
            }
        }
        &mut self.ad_packaging
    }
    /// Liste des habillages disponibles : `(None, "Par défaut")` suivi des habillages nommés.
    pub fn packaging_list(&self) -> Vec<(Option<u64>, String)> {
        let mut out = vec![(None, t!("Par défaut").to_string())];
        for p in &self.ad_packagings {
            let label = if p.name.trim().is_empty() { tf!("Habillage {}", p.id) } else { p.name.clone() };
            out.push((Some(p.id), label));
        }
        out
    }
    pub fn sequence_duration(&self, seq: &Sequence) -> f64 {
        seq.spot_ids
            .iter()
            .filter_map(|id| self.spots.iter().find(|s| s.id == *id))
            .map(|s| s.duration)
            .sum()
    }
}

/// Ancien nom du programme : ne sert plus qu'à reprendre les données enregistrées sous ce nom.
const OLD_DIR: &str = "OndeStudio";
const OLD_NAME: &str = "ONDE STUDIO";

/// Déplace vers `new` les fichiers restés dans `old`, sans jamais écraser un fichier existant.
/// Renvoie le nombre de fichiers déplacés et ceux qui sont restés sur place.
fn move_missing(old: &std::path::Path, new: &std::path::Path) -> (usize, Vec<PathBuf>) {
    let (mut moved, mut kept) = (0, vec![]);
    let Ok(rd) = std::fs::read_dir(old) else {
        return (moved, kept);
    };
    for e in rd.flatten() {
        let (from, to) = (e.path(), new.join(e.file_name()));
        if from.is_dir() {
            let (m, k) = move_missing(&from, &to);
            moved += m;
            kept.extend(k);
        } else if !to.exists() && std::fs::create_dir_all(new).is_ok() && std::fs::rename(&from, &to).is_ok() {
            moved += 1;
        } else {
            kept.push(from);
        }
    }
    (moved, kept)
}

/// Récupère les sons (voice tracks, pige, enregistrements...) laissés dans l'ancien dossier.
/// Sa base, ses sauvegardes et ses journaux n'y sont pas touchés.
fn adopt_old_files(old: &std::path::Path, new: &std::path::Path) {
    let Ok(rd) = std::fs::read_dir(old) else {
        return;
    };
    for e in rd.flatten().filter(|e| e.path().is_dir()) {
        let name = e.file_name();
        if ["data", "backups", "logs"].iter().any(|n| name.eq_ignore_ascii_case(n)) {
            continue;
        }
        let (moved, kept) = move_missing(&e.path(), &new.join(&name));
        if moved > 0 {
            crate::logger::log("INFO", &format!("{moved} fichier(s) de « {} » repris depuis l'ancien dossier", name.to_string_lossy()));
        }
        for k in kept.iter().filter(|k| !k.strip_prefix(old).is_ok_and(|r| new.join(r).exists())) {
            crate::logger::log("ERROR", &format!("Fichier impossible à reprendre : {}", k.display()));
        }
    }
}

/// Remplace dans un fichier de données les chemins de l'ancien dossier par ceux du nouveau.
/// Agit sur le texte (JSON ou CSV) pour couvrir tous les champs, et rien d'autre que ce dossier.
fn rename_old_paths(text: String, base: &str) -> String {
    if !text.contains(OLD_DIR) {
        return text;
    }
    let base = base.trim_end_matches(['\\', '/']);
    let mut out = text;
    // Barres obliques inverses doublées (JSON), simples (CSV), ou barres obliques.
    for (b, sep) in [(base.replace('\\', "\\\\"), "\\\\"), (base.to_string(), "\\"), (base.replace('\\', "/"), "/")] {
        let (from, to) = (format!("{b}{sep}{OLD_DIR}"), format!("{b}{sep}RT One"));
        for end in ["\\", "/", "\"", ";", "\r", "\n"] {
            out = out.replace(&format!("{from}{end}"), &format!("{to}{end}"));
        }
    }
    out
}

/// Lit un fichier de données en y corrigeant les chemins de l'ancien dossier.
fn read_data(path: &std::path::Path) -> std::io::Result<String> {
    let text = std::fs::read_to_string(path)?;
    Ok(match std::env::var("APPDATA") {
        Ok(base) => rename_old_paths(text, &base),
        #[cfg(windows)]
        Err(_) => text,
        #[cfg(not(windows))]
        Err(_) => {
            let base = base_dir();
            rename_old_paths(leave_temp_paths(text, &std::env::temp_dir(), &base), &base.to_string_lossy())
        }
    })
}

/// Dossier de l'utilisateur où RT One range le sien.
fn base_dir() -> PathBuf {
    if let Ok(base) = std::env::var("APPDATA") {
        // Les essais n'écrivent rien dans la vraie station ni dans son journal, même lancés sans précaution.
        #[cfg(test)]
        if std::env::var_os("USERPROFILE").is_some_and(|u| PathBuf::from(&base) == PathBuf::from(u).join("AppData").join("Roaming")) {
            return std::env::temp_dir().join("rt-one-essais");
        }
        return base.into();
    }
    #[cfg(not(windows))]
    {
        // Sans APPDATA, les essais iraient dans la vraie station.
        if cfg!(test) {
            return std::env::temp_dir().join("rt-one-essais");
        }
        static BASE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
        return BASE
            .get_or_init(|| {
                #[cfg(target_os = "linux")]
                if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
                    return leave_temp(&std::env::temp_dir(), PathBuf::from(xdg));
                }
                let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) else { return std::env::temp_dir() };
                let sub = if cfg!(target_os = "macos") { "Library/Application Support" } else { ".local/share" };
                leave_temp(&std::env::temp_dir(), PathBuf::from(home).join(sub))
            })
            .clone();
    }
    #[cfg(windows)]
    std::env::temp_dir()
}

/// Les premières versions pour Mac rangeaient tout dans le dossier temporaire, que le système vide.
/// Déplace ces données et rend le dossier à utiliser : l'ancien, si le déplacement est impossible.
#[cfg(any(not(windows), test))]
fn leave_temp(temp: &std::path::Path, base: PathBuf) -> PathBuf {
    let _ = std::fs::create_dir_all(&base);
    for name in ["RT One", OLD_DIR] {
        let (old, new) = (temp.join(name), base.join(name));
        if old.join("station.json").exists() && !new.exists() && std::fs::rename(&old, &new).is_err() {
            return temp.into();
        }
    }
    base
}

/// Corrige les chemins enregistrés avant ce déplacement.
#[cfg(any(not(windows), test))]
fn leave_temp_paths(mut text: String, temp: &std::path::Path, base: &std::path::Path) -> String {
    if temp == base {
        return text;
    }
    for name in ["RT One", OLD_DIR] {
        let (from, to) = (temp.join(name).to_string_lossy().to_string(), base.join(name).to_string_lossy().to_string());
        // Sous macOS, `/var` est aussi connu comme `/private/var`.
        for from in [format!("/private{from}"), from] {
            for end in ["/", "\"", ";", "\r", "\n"] {
                text = text.replace(&format!("{from}{end}"), &format!("{to}{end}"));
            }
        }
    }
    text
}

pub fn data_dir() -> PathBuf {
    let base = base_dir();
    let app_dir = if cfg!(target_os = "linux") { "rt-one" } else { "RT One" };
    let d = base.join(app_dir);
    #[cfg(target_os = "linux")]
    {
        let legacy = base.join("RT One");
        if legacy.exists() && !d.exists() {
            let _ = std::fs::rename(&legacy, &d);
        }
    }
    let _ = std::fs::create_dir_all(&d);
    // Première ouverture après le changement de nom : on reprend la base de l'ancien dossier.
    let old = base.join(OLD_DIR);
    if old.exists() && !d.join("station.json").exists() && old.join("station.json").exists() {
        let _ = std::fs::copy(old.join("station.json"), d.join("station.json"));
    }
    d
}

pub fn db_path() -> PathBuf {
    data_dir().join("station.json")
}

pub fn sections_dir() -> PathBuf {
    let d = data_dir().join("data");
    let _ = std::fs::create_dir_all(&d);
    d
}

pub fn backups_dir() -> PathBuf {
    let d = data_dir().join("backups");
    let _ = std::fs::create_dir_all(&d);
    d
}

pub(crate) fn write_atomic<T: Serialize>(path: &std::path::Path, value: &T) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    write_replace(path, &path.with_extension("tmp"), &text, false)
}

/// Écrit à côté, puis remplace d'un coup : l'ancien fichier reste entier en cas de coupure. `sync` : attend que
/// tout soit vraiment sur le disque (long, donc réservé au fichier principal).
fn write_replace(path: &std::path::Path, tmp: &std::path::Path, text: &str, sync: bool) -> Result<(), String> {
    use std::io::Write;
    let mut f = std::fs::File::create(tmp).map_err(|e| e.to_string())?;
    f.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    if sync {
        f.sync_data().map_err(|e| e.to_string())?;
    }
    drop(f);
    std::fs::rename(tmp, path).map_err(|e| e.to_string())
}

pub(crate) fn read_json<T: serde::de::DeserializeOwned>(path: &std::path::Path) -> Option<T> {
    let text = read_data(path).ok()?;
    serde_json::from_str::<T>(&text).ok()
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct PubliciteFile {
    clients: Vec<Client>,
    spots: Vec<Spot>,
    sequences: Vec<Sequence>,
    spot_plan: Vec<Placement>,
    ad_packaging: AdPackaging,
    ad_packagings: Vec<AdPackaging>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct HistoryFile {
    history: Vec<LogEntry>,
    spot_log: Vec<LogEntry>,
}

/// Ce qui n'a pas de fichier à soi.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct OthersFile {
    scheduled_recordings: Vec<ScheduledRecording>,
    scheduled_downloads: Vec<crate::download::ScheduledDownload>,
    play_log: Vec<SongPlay>,
    cart_bank: u64,
}

/// MB Studio range « Différent de la chanson précédente » parmi ses langues : c'est un critère de tirage, pas la
/// langue d'une chanson.
pub fn real_language(s: &str) -> bool {
    const NOT: [&str; 6] = [
        "différent de la chanson précédente",
        "different from the previous song",
        "diferente a la canción anterior",
        "diversa dalla canzone precedente",
        "anders dan het vorige nummer",
        "diferente da música anterior",
    ];
    !NOT.contains(&s.trim().trim_end_matches('.').to_lowercase().as_str())
}

fn migrate_db(db: &mut Database) {
    if db.settings.station == OLD_NAME {
        db.settings.station = "RT One".into();
    }
    if db.webcast.name == OLD_NAME {
        db.webcast.name = "RT One".into();
    }
    if db.webcast.description == OLD_NAME {
        db.webcast.description = "RT One".into();
    }
    for s in &mut db.songs {
        if s.artist == "ONDE" {
            s.artist = "RT One".into();
        }
        if !real_language(&s.language) {
            s.language.clear();
        }
    }
    db.settings.languages.retain(|l| real_language(l));
    // L'ancien et le nouveau dossier pouvaient figurer tous les deux dans la liste.
    let mut seen = std::collections::HashSet::new();
    db.settings.music_folders.retain(|f| seen.insert(f.to_lowercase()));
    // Une chanson est toujours diffusée à 100 %, même si un volume avait été réglé autrefois.
    let lists = db.playlists.iter_mut().flat_map(|p| p.items.iter_mut().chain(p.template_items.iter_mut()));
    for it in db.queue.iter_mut().chain(lists).filter(|i| i.kind == ItemKind::Song) {
        it.volume = 100;
    }
}

/// Un `songs.csv` sans colonnes « category » et « liner » (versions précédentes) garde celles déjà connues.
fn keep_missing_columns(csv: &PathBuf, mut new: Vec<Song>, old: &[Song]) -> Vec<Song> {
    let has = read_data(csv).is_ok_and(|t| t.lines().next().is_some_and(|h| h.split(';').any(|c| c.trim() == "category")));
    if !has {
        let known: std::collections::HashMap<u64, &Song> = old.iter().map(|s| (s.id, s)).collect();
        for s in &mut new {
            if let Some(o) = known.get(&s.id) {
                (s.category, s.liner) = (o.category.clone(), o.liner.clone());
            }
        }
    }
    new
}

pub fn load_db() -> Database {
    let dir = data_dir();
    adopt_old_files(&dir.with_file_name(OLD_DIR), &dir);
    let sdir = sections_dir();
    let main_path = db_path();
    let has_main = main_path.exists();
    let has_sections = sdir.join("songs.csv").exists()
        || sdir.join("songs.json").exists()
        || sdir.join("settings.json").exists();

    let mut db_opt: Option<Database> = None;
    if has_main {
        match read_data(&main_path) {
            Ok(text) => match serde_json::from_str::<Database>(&text) {
                Ok(db) => db_opt = Some(db),
                Err(e) => {
                    // Sauvegarde d'urgence du fichier corrompu : ne JAMAIS l'écraser silencieusement !
                    let ts = crate::ntp::now().format("%Y%m%d-%H%M%S").to_string();
                    let bak = backups_dir().join(format!("station-corrupt-{ts}.json"));
                    let _ = std::fs::write(&bak, &text);
                    crate::logger::log("ERROR", &format!("Échec lecture station.json ({e}) — sauvegarde dans {}", bak.display()));
                }
            },
            Err(e) => crate::logger::log("ERROR", &format!("Impossible d'ouvrir station.json : {e}")),
        }
    }

    if db_opt.is_none() && !has_sections {
        return crate::demo::demo_database();
    }

    let main_lost = db_opt.is_none();
    let mut db = db_opt.unwrap_or_default();
    // Restauration par section si station.json était corrompu ou incomplet
    // Si songs.csv / jingles.csv a été modifié à la main après station.json, on le recharge en priorité.
    let main_mtime = std::fs::metadata(&main_path).and_then(|m| m.modified()).ok();
    let songs_csv = sdir.join("songs.csv");
    let songs_csv_newer = songs_csv.exists()
        && match (std::fs::metadata(&songs_csv).and_then(|m| m.modified()).ok(), main_mtime) {
            (Some(cm), Some(mm)) => cm > mm,
            (Some(_), None) => true,
            _ => false,
        };
    if songs_csv_newer || db.songs.is_empty() {
        if let Some(v) = read_songs_csv(&songs_csv) {
            // Un fichier vidé ou tronqué n'efface jamais la base.
            if !v.is_empty() {
                crate::logger::log("INFO", &format!("Chansons chargées depuis songs.csv ({} titres)", v.len()));
                db.songs = keep_missing_columns(&songs_csv, v, &db.songs);
            }
        }
    }
    if db.songs.is_empty() {
        if let Some(v) = read_json::<Vec<Song>>(&sdir.join("songs.json")) {
            db.songs = v;
        }
    }
    let jingles_csv = sdir.join("jingles.csv");
    let jingles_csv_newer = jingles_csv.exists()
        && match (std::fs::metadata(&jingles_csv).and_then(|m| m.modified()).ok(), main_mtime) {
            (Some(cm), Some(mm)) => cm > mm,
            (Some(_), None) => true,
            _ => false,
        };
    if jingles_csv_newer || db.jingles.is_empty() {
        if let Some(v) = read_jingles_csv(&jingles_csv) {
            if !v.is_empty() {
                crate::logger::log("INFO", &format!("Jingles chargés depuis jingles.csv ({} fichiers)", v.len()));
                db.jingles = v;
            }
        }
    }
    if db.jingles.is_empty() {
        if let Some(v) = read_json::<Vec<Jingle>>(&sdir.join("jingles.json")) {
            db.jingles = v;
        }
    }
    if db.ext_streams.is_empty() {
        if let Some(v) = read_json(&sdir.join("ext_streams.json")) {
            db.ext_streams = v;
        }
    }
    if db.playlists.is_empty() {
        let pdir = playlists_dir();
        let per_file = load_playlist_files(&pdir);
        if !per_file.is_empty() {
            db.playlists = per_file;
        } else if let Some(v) = read_json::<Vec<SavedPlaylist>>(&sdir.join("playlists.json")) {
            db.playlists = v;
        }
    }
    if db.clients.is_empty() && db.spots.is_empty() && db.sequences.is_empty() {
        if let Some(pf) = read_json::<PubliciteFile>(&sdir.join("publicite.json")) {
            db.clients = pf.clients;
            db.spots = pf.spots;
            db.sequences = pf.sequences;
            db.spot_plan = pf.spot_plan;
            db.ad_packaging = pf.ad_packaging;
        db.ad_packagings = pf.ad_packagings;
        }
    }
    if db.bulletins.is_empty() {
        if let Some(v) = read_json(&sdir.join("news.json")) {
            db.bulletins = v;
        }
    }
    if db.events.is_empty() {
        if let Some(v) = read_json::<Vec<Event>>(&sdir.join("events.json")) {
            db.events = v;
        }
    }
    if db.carts.is_empty() {
        if let Some(v) = read_json::<Vec<Cart>>(&sdir.join("carts.json")) {
            db.carts = v;
        }
    }
    if db.cart_banks.is_empty() {
        if let Some(v) = read_json(&sdir.join("cart_banks.json")) {
            db.cart_banks = v;
        }
    }
    if db.queue.is_empty() {
        if let Some(v) = read_json::<Vec<PlaylistItem>>(&sdir.join("queue.json")) {
            db.queue = v;
        }
    }
    if db.history.is_empty() && db.spot_log.is_empty() {
        if let Some(hf) = read_json::<HistoryFile>(&sdir.join("history.json")) {
            db.history = hf.history;
            db.spot_log = hf.spot_log;
        }
    }
    // Fichier principal absent ou abîmé : ses réglages sont repris eux aussi.
    if main_lost {
        if let Some(st) = read_json::<Settings>(&sdir.join("settings.json")) {
            db.settings = st;
        }
        if let Some(wc) = read_json::<crate::streaming::WebcastCfg>(&sdir.join("webcast.json")) {
            db.webcast = wc;
        }
        if let Some(f) = read_json::<crate::ftp::FtpCfg>(&sdir.join("ftp.json")) {
            db.ftp = f;
        }
        if let Some(o) = read_json::<OthersFile>(&sdir.join("divers.json")) {
            (db.scheduled_recordings, db.scheduled_downloads, db.play_log, db.cart_bank) = (o.scheduled_recordings, o.scheduled_downloads, o.play_log, o.cart_bank);
        }
    }
    if db.bed_presets.is_empty() {
        db.bed_presets = read_json(&sdir.join("points_fichiers.json")).unwrap_or_default();
    }
    crate::secret::show(&mut db);
    migrate_db(&mut db);
    db.recall_points();
    db.align_packs();
    let now = crate::ntp::now().timestamp();
    db.songs.iter_mut().for_each(|s| s.date_added(now));
    // Une liste rechargée à part ne doit pas voir ses numéros redonnés.
    db.next_id = db.next_id.max(db.last_id());
    db
}

pub fn touch_folder(settings: &mut Settings, file_path: &str) {
    // L'adresse d'un flux n'est pas un dossier.
    if file_path.contains("://") {
        return;
    }
    let p = std::path::Path::new(file_path);
    let Some(dir) = p.parent().and_then(|d| d.to_str()).filter(|s| !s.is_empty()) else {
        return;
    };
    let dir_s = dir.to_string();
    let now = crate::ntp::now().timestamp();
    add_folder(settings, &dir_s, now);
}

/// Ajoute un dossier à la liste, sauf si l'un d'eux le contient déjà : rend alors celui-là.
/// Son usage est noté dans tous les cas, il compte pour le dossier principal.
pub fn add_folder(settings: &mut Settings, dir: &str, now: i64) -> Option<String> {
    let root = settings.music_folders.iter().find(|f| crate::files::covers(f, dir)).cloned();
    if root.is_none() {
        settings.music_folders.push(dir.to_string());
    }
    settings.folder_last_used.insert(dir.to_string(), now);
    root
}

/// Retire de la liste les sous-dossiers d'un dossier qui y est aussi, et les rend. Leur dernier usage
/// est gardé : il compte pour le dossier principal.
pub fn merge_folders(settings: &mut Settings) -> Vec<String> {
    let mut keep = crate::files::top_roots(&settings.music_folders);
    let gone = std::mem::replace(&mut settings.music_folders, keep.clone());
    // Le même nom deux fois : un seul reste, l'autre est rendu.
    gone.into_iter().filter(|f| keep.iter().position(|k| k == f).map(|i| keep.remove(i)).is_none()).collect()
}

/// Cherche sous `root` un fichier du même nom que `path`, d'où que vienne ce chemin.
pub fn find_file_recursive(root: &std::path::Path, path: &str, max_depth: usize) -> Option<PathBuf> {
    if max_depth == 0 || !root.is_dir() {
        return None;
    }
    let Ok(rd) = std::fs::read_dir(root) else {
        return None;
    };
    let target = crate::files::key(path);
    let mut subdirs = vec![];
    for entry in rd.flatten() {
        // Type lu avec la liste du dossier : interroger chaque fichier prend plus d'une seconde sur
        // une grande bibliothèque.
        let Ok(mut kind) = entry.file_type() else { continue };
        if kind.is_symlink() {
            let Ok(m) = std::fs::metadata(entry.path()) else { continue };
            kind = m.file_type();
        }
        if kind.is_file() {
            if crate::files::key(&entry.file_name().to_string_lossy()) == target {
                return Some(entry.path());
            }
        } else if kind.is_dir() {
            subdirs.push(entry.path());
        }
    }
    for d in subdirs {
        if let Some(hit) = find_file_recursive(&d, path, max_depth - 1) {
            return Some(hit);
        }
    }
    None
}

pub fn resolve_audio_path(settings: &mut Settings, path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    if crate::files::exists(path) {
        touch_folder(settings, path);
        return path.to_string();
    }
    if crate::files::name(path).is_empty() {
        return path.to_string();
    }
    // Appelé au moment d'enchaîner : avec l'index, le disque n'est pas parcouru.
    match crate::files::lookup(path) {
        crate::files::Lookup::Found(f) if crate::files::exists(&f) => {
            touch_folder(settings, &f);
            return f;
        }
        crate::files::Lookup::Absent => return path.to_string(),
        _ => {}
    }
    let mut roots: Vec<String> = settings.music_folders.clone();
    if !settings.voice_folder.is_empty() {
        roots.push(settings.voice_folder.clone());
    }
    for r in roots {
        if let Some(found) = find_file_recursive(std::path::Path::new(&r), path, 6) {
            let s = found.to_string_lossy().to_string();
            touch_folder(settings, &s);
            return s;
        }
    }
    path.to_string()
}

/// Dernière utilisation d'un dossier ou d'un de ses sous-dossiers : un dossier principal, dont les sons
/// sont rangés plus bas, sert autant qu'eux.
pub fn folder_used(settings: &Settings, folder: &str) -> Option<i64> {
    let f = folder.trim_end_matches(['\\', '/']).to_lowercase();
    let inside = |k: &str| k.to_lowercase().strip_prefix(&f).is_some_and(|r| r.is_empty() || r.starts_with(['\\', '/']));
    settings.folder_last_used.iter().filter(|(k, _)| inside(k)).map(|(_, t)| *t).max()
}

/// Dossiers non utilisés depuis plus de `FOLDER_DAYS` jours : retirés de la liste, jamais du disque.
pub const FOLDER_DAYS: i64 = 60;

/// Le tri automatique attend plus d'un an : le dossier de Noël doit encore être là au Noël suivant.
pub const FOLDER_DAYS_AUTO: i64 = 400;

/// Rend les dossiers retirés de la liste.
pub fn optimize_folders(settings: &mut Settings, now: i64, days: i64) -> Vec<String> {
    let cutoff = now - days * 86_400;
    let all = std::mem::take(&mut settings.music_folders);
    let (kept, gone): (Vec<_>, Vec<_>) = all.into_iter().partition(|f| folder_used(settings, f).is_none_or(|t| t >= cutoff));
    settings.music_folders = kept;
    for f in &gone {
        settings.folder_last_used.remove(f);
    }
    gone
}

/// Même tri, une fois par 24 heures. Le temps où RT One était fermé ne compte pas : sinon tout
/// disparaîtrait au retour d'une longue pause. Rend les dossiers inutilisés, puis les sous-dossiers en double.
pub fn optimize_folders_daily(settings: &mut Settings, now: i64) -> (Vec<String>, Vec<String>) {
    let gap = now - settings.folders_checked;
    if (0..86_400).contains(&gap) {
        return Default::default();
    }
    if settings.folders_checked > 0 && gap > 7 * 86_400 {
        settings.folder_last_used.values_mut().for_each(|t| *t = (*t + gap).min(now));
    }
    settings.folders_checked = now;
    if !settings.folders_auto {
        return Default::default();
    }
    // Jamais utilisé : son délai commence maintenant.
    for f in settings.music_folders.clone() {
        if folder_used(settings, &f).is_none() {
            settings.folder_last_used.insert(f, now);
        }
    }
    (optimize_folders(settings, now, FOLDER_DAYS_AUTO), merge_folders(settings))
}

/// Active ou désactive le lancement automatique de RT One au démarrage du système
/// (Windows : Registre HKCU\...\Run, macOS : LaunchAgent, Linux : XDG autostart).
pub fn set_autostart(enabled: bool) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| tf!("Chemin introuvable : {e}"))?;
    let exe_str = exe.to_string_lossy().to_string();

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        const NAME: &str = "RT One";
        let mut cmd = std::process::Command::new("reg.exe");
        if enabled {
            let val = format!("\"{exe_str}\"");
            cmd.args(["add", KEY, "/v", NAME, "/t", "REG_SZ", "/d", &val, "/f"]);
        } else {
            cmd.args(["delete", KEY, "/v", NAME, "/f"]);
        }
        cmd.creation_flags(CREATE_NO_WINDOW);
        let status = cmd.status().map_err(|e| tf!("Erreur reg.exe : {e}"))?;
        if enabled && !status.success() {
            return Err(t!("Impossible d'ajouter l'entrée de démarrage Windows.").into());
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        let home = std::env::var("HOME").map_err(|_| t!("HOME introuvable").to_string())?;
        let dir = PathBuf::from(home).join("Library").join("LaunchAgents");
        let plist = dir.join("be.radiotools.rt-one.plist");
        if enabled {
            let _ = std::fs::create_dir_all(&dir);
            let xml = exe_str.replace('&', "&amp;").replace('<', "&lt;");
            let content = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>be.radiotools.rt-one</string>
    <key>ProgramArguments</key>
    <array>
        <string>{xml}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
</dict>
</plist>
"#
            );
            std::fs::write(&plist, content).map_err(|e| tf!("Erreur macOS LaunchAgent : {e}"))?;
        } else if plist.exists() {
            let _ = std::fs::remove_file(&plist);
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    {
        let base = std::env::var("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|_| std::env::var("HOME").map(|h| PathBuf::from(h).join(".config")))
            .map_err(|_| t!("Dossier de configuration introuvable").to_string())?;
        let dir = base.join("autostart");
        let desktop = dir.join("rt-one.desktop");
        if enabled {
            let _ = std::fs::create_dir_all(&dir);
            // Règles du format : ces signes sont protégés, « % » est doublé, puis chaque barre l'est encore.
            let mut arg = String::new();
            for c in exe_str.chars().filter(|c| !c.is_control()) {
                match c {
                    '"' | '`' | '$' => arg.extend(["\\\\".to_string(), c.to_string()]),
                    '\\' => arg.push_str("\\\\\\\\"),
                    '%' => arg.push_str("%%"),
                    c => arg.push(c),
                }
            }
            let content = format!(
                "[Desktop Entry]\nType=Application\nName=RT One\nExec=\"{arg}\"\nTerminal=false\nX-GNOME-Autostart-enabled=true\n"
            );
            std::fs::write(&desktop, content).map_err(|e| tf!("Erreur Linux autostart : {e}"))?;
        } else if desktop.exists() {
            let _ = std::fs::remove_file(&desktop);
        }
        Ok(())
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (enabled, exe_str);
        Err(t!("Démarrage automatique non pris en charge sur ce système.").into())
    }
}

/// Dossier contenant un fichier JSON autonome par playlist, modèle ou archive.
pub fn playlists_dir() -> PathBuf {
    let d = sections_dir().join("playlists");
    let _ = std::fs::create_dir_all(&d);
    d
}

/// Charge toutes les playlists autonomes (`data/playlists/<id>.json`).
pub fn load_playlist_files(dir: &std::path::Path) -> Vec<SavedPlaylist> {
    let mut out = vec![];
    let Ok(rd) = std::fs::read_dir(dir) else { return out };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_file() && p.extension().is_some_and(|x| x == "json") {
            if let Some(pl) = read_json::<SavedPlaylist>(&p) {
                out.push(pl);
            }
        }
    }
    out.sort_by_key(|p| (p.start_minute, p.id));
    out
}

/// Écrit chaque playlist dans son propre fichier `data/playlists/<id>.json` et retire les anciens fichiers supprimés.
pub fn sync_playlist_files(playlists: &[SavedPlaylist]) -> Result<(), String> {
    let dir = playlists_dir();
    let mut failed = Ok(());
    let keep: std::collections::HashSet<String> = playlists.iter().map(|p| format!("{}.json", p.id)).collect();
    for pl in playlists {
        let path = dir.join(format!("{}.json", pl.id));
        let sum = sum(pl);
        if written(&path, sum) {
            continue;
        }
        match write_atomic(&path, pl) {
            Ok(()) => note_written(&path, sum),
            Err(e) => failed = failed.and(Err(format!("{}.json : {e}", pl.id))),
        }
    }
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let p = e.path();
            let name = p.file_name().unwrap_or_default().to_string_lossy().to_string();
            if p.is_file() && p.extension().is_some_and(|x| x == "json") && !keep.contains(&name) {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
    failed
}

/// Empreinte d'une partie de la base, sans garder son texte.
pub(crate) fn sum<T: Serialize>(v: &T) -> u64 {
    struct Eat(std::collections::hash_map::DefaultHasher);
    impl std::io::Write for Eat {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            std::hash::Hasher::write(&mut self.0, b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut eat = Eat(Default::default());
    let _ = serde_json::to_writer(std::io::BufWriter::new(&mut eat), v);
    std::hash::Hasher::finish(&eat.0)
}

/// Fichier déjà écrit : son contenu, puis sa taille et sa date, pour voir s'il a été touché depuis.
type Written = (u64, u64, Option<std::time::SystemTime>);

/// Ce que RT One a écrit depuis son lancement : une partie inchangée n'est pas réécrite.
static WRITTEN: std::sync::Mutex<std::collections::BTreeMap<PathBuf, Written>> = std::sync::Mutex::new(std::collections::BTreeMap::new());

fn written(p: &std::path::Path, sum: u64) -> bool {
    let known = WRITTEN.lock().ok().and_then(|w| w.get(p).copied());
    known.is_some_and(|(s, len, at)| s == sum && std::fs::metadata(p).is_ok_and(|m| m.len() == len && m.modified().ok() == at))
}

fn note_written(p: &std::path::Path, sum: u64) {
    if let (Ok(m), Ok(mut w)) = (std::fs::metadata(p), WRITTEN.lock()) {
        w.insert(p.into(), (sum, m.len(), m.modified().ok()));
    }
}

/// Attente avant d'écrire ce qui bouge à chaque titre (passages, historique) quand rien d'autre n'a changé.
const SLOW: std::time::Duration = std::time::Duration::from_secs(600);

/// Change avec la base, mais pas à chaque titre joué : RT Link y voit qu'il doit relire son catalogue. 0 : pas encore connu.
pub static BASE_NO: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn save_db(db: &mut Database) -> Result<(), String> {
    save_parts(db, true)
}

/// Écrit les parties de la base qui ont changé, et elles seules. Sans `all`, les compteurs de passage et
/// l'historique attendent jusqu'à dix minutes : ils changent à chaque titre, et la file a son propre fichier.
/// `queue.json` n'en fait pas partie : `save_on_air` l'écrit à chaque changement, parfois au même moment.
/// Rend la première erreur ; la partie en cause est reprise à la sauvegarde suivante.
pub fn save_parts(db: &mut Database, all: bool) -> Result<(), String> {
    static LAST: std::sync::Mutex<Option<(u64, std::time::Instant)>> = std::sync::Mutex::new(None);
    let sdir = sections_dir();
    let main = db_path();
    // Avant le chiffrement des mots de passe, dont le résultat change à chaque fois. Les réglages passent par une
    // valeur : l'ordre des dossiers y est toujours le même.
    let set = |s: &Settings| sum(&serde_json::to_value(s).unwrap_or_default());
    let (songs, jingles, streams, lists) = (sum(&db.songs), sum(&db.jingles), sum(&db.ext_streams), sum(&db.playlists));
    let ads = sum(&(&db.clients, &db.spots, &db.sequences, &db.spot_plan, &db.ad_packaging, &db.ad_packagings));
    let (news, events, carts, banks) = (sum(&db.bulletins), sum(&db.events), sum(&db.carts), sum(&db.cart_banks));
    let (settings, webcast, ftp, points) = (set(&db.settings), sum(&db.webcast), sum(&db.ftp), sum(&db.bed_presets));
    let past = sum(&(&db.history, &db.spot_log));
    let others = sum(&(&db.scheduled_recordings, &db.scheduled_downloads, &db.play_log, db.cart_bank));
    let whole = sum(&([songs, jingles, streams, lists, ads, news, events, carts, banks, settings, webcast, ftp, points, past, others], db.next_id, &db.queue, &db.called_ads));
    if written(&main, whole) {
        return Ok(());
    }
    let (steady, st, ads_still) = {
        let still = |s: &Song| sum(&Song { plays: 0, last_play: 0, ..s.clone() });
        let spots: Vec<u64> = db.spots.iter().map(|s| sum(&Spot { plays_today: 0, plays_total: 0, plays_date: String::new(), ..s.clone() })).collect();
        let list: Vec<u64> = db.songs.iter().map(still).collect();
        let st = set(&Settings { folder_last_used: Default::default(), ..db.settings.clone() });
        let ads = sum(&(&db.clients, spots, &db.sequences, &db.spot_plan, &db.ad_packaging, &db.ad_packagings));
        (sum(&([jingles, streams, lists, ads, news, events, carts, banks, st, webcast, ftp, points], list, sum(&(&db.scheduled_recordings, &db.scheduled_downloads, db.cart_bank)))), st, ads)
    };
    // La sonie seule, mesurée titre par titre pendant des heures, ne fait pas relire toute la base à chaque RT Link : il la
    // recevra avec le prochain vrai changement.
    let heard = {
        let songs: Vec<u64> = db.songs.iter().map(|s| sum(&Song { plays: 0, last_play: 0, lufs: None, peak: None, ..s.clone() })).collect();
        let jingles: Vec<u64> = db.jingles.iter().map(|j| sum(&Jingle { lufs: None, peak: None, ..j.clone() })).collect();
        let mut banks = db.cart_banks.clone();
        banks.iter_mut().flat_map(|b| &mut b.carts).for_each(|c| (c.lufs, c.peak) = (None, None));
        sum(&([streams, lists, ads_still, news, events, carts, st, webcast, ftp, points], songs, jingles, banks, sum(&(&db.scheduled_recordings, &db.scheduled_downloads, db.cart_bank))))
    };
    BASE_NO.store(heard.max(1), std::sync::atomic::Ordering::Relaxed);
    if !all && LAST.lock().is_ok_and(|l| l.is_some_and(|(s, at)| s == steady && at.elapsed() < SLOW)) && main.exists() {
        return Ok(());
    }
    // Les mots de passe ne sont en clair qu'en mémoire : cette copie de la base ne sert qu'à être écrite.
    crate::secret::hide(&mut db.settings, &mut db.webcast, &mut db.ftp);
    let db = &*db;
    // Fichiers séparés par section (indépendants, faciles à sauvegarder / restaurer). Ils passent avant le
    // fichier global : un `songs.csv` plus récent que lui a donc été modifié à la main (`load_db`).
    let mut failed: Option<String> = None;
    let mut part = |name: &str, sum: u64, write: &dyn Fn(&PathBuf) -> Result<(), String>| {
        let p = sdir.join(name);
        if written(&p, sum) {
            return;
        }
        match write(&p) {
            Ok(()) => note_written(&p, sum),
            Err(e) => {
                crate::logger::log("ERROR", &format!("{name} n'a pas pu être écrit : {e}"));
                failed.get_or_insert(format!("{name} : {e}"));
            }
        }
    };
    part("songs.csv", songs, &|p| write_songs_csv(p, &db.songs));
    part("jingles.csv", jingles, &|p| write_jingles_csv(p, &db.jingles));
    part("songs.json", songs, &|p| write_atomic(p, &db.songs));
    part("jingles.json", jingles, &|p| write_atomic(p, &db.jingles));
    part("ext_streams.json", streams, &|p| write_atomic(p, &db.ext_streams));
    part("playlists.json", lists, &|p| {
        sync_playlist_files(&db.playlists)?;
        write_atomic(p, &db.playlists)
    });
    part("publicite.json", ads, &|p| {
        let file = PubliciteFile {
            clients: db.clients.clone(),
            spots: db.spots.clone(),
            sequences: db.sequences.clone(),
            spot_plan: db.spot_plan.clone(),
            ad_packaging: db.ad_packaging.clone(),
            ad_packagings: db.ad_packagings.clone(),
        };
        write_atomic(p, &file)
    });
    part("news.json", news, &|p| write_atomic(p, &db.bulletins));
    part("events.json", events, &|p| write_atomic(p, &db.events));
    part("carts.json", carts, &|p| write_atomic(p, &db.carts));
    part("cart_banks.json", banks, &|p| write_atomic(p, &db.cart_banks));
    part("settings.json", settings, &|p| write_atomic(p, &db.settings));
    part("webcast.json", webcast, &|p| write_atomic(p, &db.webcast));
    part("ftp.json", ftp, &|p| write_atomic(p, &db.ftp));
    part("points_fichiers.json", points, &|p| write_atomic(p, &db.bed_presets));
    part("history.json", past, &|p| write_atomic(p, &HistoryFile { history: db.history.clone(), spot_log: db.spot_log.clone() }));
    part("divers.json", others, &|p| {
        let file = OthersFile {
            scheduled_recordings: db.scheduled_recordings.clone(),
            scheduled_downloads: db.scheduled_downloads.clone(),
            play_log: db.play_log.clone(),
            cart_bank: db.cart_bank,
        };
        write_atomic(p, &file)
    });
    let text = serde_json::to_string_pretty(db).map_err(|e| e.to_string())?;
    write_replace(&main, &main.with_extension("tmp"), &text, true)?;
    if let Some(e) = failed {
        return Err(e);
    }
    note_written(&main, whole);
    if let Ok(mut l) = LAST.lock() {
        *l = Some((steady, std::time::Instant::now()));
    }
    Ok(())
}

/// État persistant de la playlist à l'antenne pour reprise après fermeture ou plantage.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct OnAirState {
    /// Élément en cours de lecture (sera relancé depuis le début au redémarrage).
    pub current: Option<PlaylistItem>,
    /// Heure où il a commencé ; zéro : inconnue.
    pub started: i64,
    /// File d'attente à suivre.
    pub queue: Vec<PlaylistItem>,
    /// Nom affiché de la playlist en cours.
    pub playlist: String,
    /// Playlist en boucle à reprendre.
    pub looping: Option<u64>,
    /// Listes déjà en file : leur nom et leurs lignes.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub coming: Vec<crate::engine::Coming>,
}

/// Sauvegarde atomique et légère de la playlist à l'antenne (`sections/on_air.json` + `sections/queue.json`).
pub fn save_on_air(current: Option<(&PlaylistItem, i64)>, queue: &[PlaylistItem], (playlist, looping, coming): crate::engine::OnAirList) -> Result<(), String> {
    let sdir = sections_dir();
    let state = OnAirState {
        current: current.map(|c| c.0.clone()),
        started: current.map_or(0, |c| c.1),
        queue: queue.to_vec(),
        playlist: playlist.to_string(),
        looping,
        coming: coming.to_vec(),
    };
    write_atomic(&sdir.join("on_air.json"), &state)?;
    let _ = write_atomic(&sdir.join("queue.json"), &state.queue);
    Ok(())
}

/// Recharge l'état de la playlist à l'antenne sauvegardé avant la fermeture ou le plantage.
pub fn load_on_air() -> Option<OnAirState> {
    let p = sections_dir().join("on_air.json");
    let data = read_data(&p).ok()?;
    serde_json::from_str(&data).ok()
}

fn write_text_atomic(path: &PathBuf, text: &str) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    write_replace(path, &path.with_extension("csv.tmp"), text, false)
}

fn csv_esc(s: &str) -> String {
    let s = &*crate::csv_io::guard(s);
    if s.contains(';') || s.contains('"') || s.contains('\n') || s.contains('\r') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn csv_parse(text: &str) -> Vec<Vec<String>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut chars = text.chars().peekable();
    let mut in_quotes = false;
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(c);
            }
        } else if c == '"' && field.is_empty() {
            in_quotes = true;
        } else if c == ';' {
            row.push(crate::csv_io::unguard(std::mem::take(&mut field)));
        } else if c == '\n' {
            row.push(crate::csv_io::unguard(std::mem::take(&mut field)));
            if !(row.len() == 1 && row[0].is_empty()) {
                rows.push(std::mem::take(&mut row));
            } else {
                row.clear();
            }
        } else if c != '\r' {
            field.push(c);
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(crate::csv_io::unguard(field));
        rows.push(row);
    }
    rows
}

fn bools_to_bits(v: &[bool]) -> String {
    v.iter().map(|b| if *b { '1' } else { '0' }).collect()
}

fn bits_to_bools(s: &str, len: usize) -> Vec<bool> {
    if s.is_empty() {
        return vec![true; len];
    }
    let mut out: Vec<bool> = s.chars().take(len).map(|c| c == '1' || c == 't' || c == 'T').collect();
    out.resize(len, true);
    out
}

fn fmt_opt_f32(v: Option<f32>) -> String {
    v.map(|x| format!("{x:.2}")).unwrap_or_default()
}

fn parse_opt_f32(s: &str) -> Option<f32> {
    let s = s.trim().replace(',', ".");
    if s.is_empty() { None } else { s.parse::<f32>().ok() }
}

fn parse_f64_or(s: &str, d: f64) -> f64 {
    s.trim().replace(',', ".").parse::<f64>().unwrap_or(d)
}

fn parse_f32_or(s: &str, d: f32) -> f32 {
    s.trim().replace(',', ".").parse::<f32>().unwrap_or(d)
}

fn parse_bool(s: &str, d: bool) -> bool {
    match s.trim().to_lowercase().as_str() {
        "1" | "true" | "oui" | "yes" => true,
        "0" | "false" | "non" | "no" => false,
        _ => d,
    }
}

pub fn write_songs_csv(path: &PathBuf, songs: &[Song]) -> Result<(), String> {
    let mut out = String::from("\u{feff}id;artist;title;album;style1;style2;style3;language;year;bpm;rating;priority;enabled;rotation_hits;hit_days;hit_until;duration;start;intro;refrain_in;refrain_out;outro;next;fade_out;lufs;peak;active_from;expiration;plays;last_play;comment;path;hours;days;points;fade_in;added;category;liner;months\r\n");
    for s in songs {
        let cols = [
            s.id.to_string(),
            csv_esc(&s.artist),
            csv_esc(&s.title),
            csv_esc(&s.album),
            csv_esc(&s.genre),
            csv_esc(&s.style),
            csv_esc(&s.genre3),
            csv_esc(&s.language),
            s.year.to_string(),
            format!("{:.1}", s.bpm),
            s.rating.to_string(),
            s.weight.to_string(),
            if s.enabled { "1" } else { "0" }.to_string(),
            if s.hitlist { "1" } else { "0" }.to_string(),
            s.hit_days.to_string(),
            csv_esc(&s.hit_until),
            format!("{:.3}", s.duration),
            format!("{:.3}", s.marks.start),
            format!("{:.3}", s.marks.intro),
            format!("{:.3}", s.marks.refrain_in),
            format!("{:.3}", s.marks.refrain_out),
            format!("{:.3}", s.marks.outro),
            format!("{:.3}", s.marks.end),
            format!("{:.3}", s.fade_out),
            fmt_opt_f32(s.lufs),
            fmt_opt_f32(s.peak),
            csv_esc(&s.active_from),
            csv_esc(&s.expiration),
            s.plays.to_string(),
            s.last_play.to_string(),
            csv_esc(&s.comment),
            csv_esc(&s.path),
            bools_to_bits(&s.hours),
            bools_to_bits(&s.days),
            s.points.code().into(),
            format!("{:.3}", s.marks.fade_in),
            s.added.to_string(),
            csv_esc(&s.category),
            csv_esc(&s.liner),
            bools_to_bits(&s.months),
        ];
        out.push_str(&cols.join(";"));
        out.push_str("\r\n");
    }
    write_text_atomic(path, &out)
}

fn csv_get<'a>(header: &[String], r: &'a [String], name: &str) -> &'a str {
    header
        .iter()
        .position(|h| h.trim().eq_ignore_ascii_case(name))
        .and_then(|i| r.get(i))
        .map(|s| s.as_str())
        .unwrap_or("")
}

pub fn read_songs_csv(path: &PathBuf) -> Option<Vec<Song>> {
    let text = read_data(path).ok()?;
    let rows = csv_parse(&text);
    if rows.is_empty() {
        return None;
    }
    let header = &rows[0];
    let mut out = Vec::with_capacity(rows.len().saturating_sub(1));
    for r in rows.iter().skip(1) {
        let g = |name: &str| csv_get(header, r, name);
        let path_s = g("path").to_string();
        let title_s = g("title").to_string();
        if path_s.is_empty() && title_s.is_empty() {
            continue;
        }
        let mut s = Song::default();
        s.id = g("id").trim().parse().unwrap_or(0);
        s.artist = g("artist").to_string();
        s.title = title_s;
        s.album = g("album").to_string();
        s.genre = g("style1").to_string();
        s.style = g("style2").to_string();
        s.genre3 = g("style3").to_string();
        s.language = g("language").to_string();
        s.year = g("year").trim().parse().unwrap_or(0);
        s.bpm = parse_f32_or(g("bpm"), 0.0);
        s.rating = g("rating").trim().parse().unwrap_or(5).clamp(1, 10);
        s.weight = g("priority").trim().parse().unwrap_or(5).min(10);
        s.enabled = parse_bool(g("enabled"), true);
        s.hitlist = parse_bool(g("rotation_hits"), false);
        s.hit_days = g("hit_days").trim().parse().unwrap_or(0);
        s.hit_until = g("hit_until").to_string();
        s.duration = parse_f64_or(g("duration"), 0.0);
        s.points = crate::automix::Points::from_code(g("points"));
        s.marks = Marks {
            start: parse_f64_or(g("start"), 0.0),
            intro: parse_f64_or(g("intro"), 0.0),
            refrain_in: parse_f64_or(g("refrain_in"), 0.0),
            refrain_out: parse_f64_or(g("refrain_out"), 0.0),
            outro: parse_f64_or(g("outro"), 0.0),
            end: parse_f64_or(g("next"), s.duration),
            fade_in: parse_f64_or(g("fade_in"), 0.0),
        };
        s.fade_out = parse_f64_or(g("fade_out"), 0.0);
        s.lufs = parse_opt_f32(g("lufs"));
        s.peak = parse_opt_f32(g("peak"));
        s.active_from = g("active_from").to_string();
        s.expiration = g("expiration").to_string();
        s.plays = g("plays").trim().parse().unwrap_or(0);
        s.last_play = g("last_play").trim().parse().unwrap_or(0);
        s.added = g("added").trim().parse().unwrap_or(0);
        s.comment = g("comment").to_string();
        s.path = path_s;
        // Absentes des fichiers écrits par les versions précédentes : `load_db` les reprend de station.json.
        if header.iter().any(|h| h.trim() == "category") {
            s.category = g("category").to_string();
            s.liner = g("liner").to_string();
        }
        s.hours = bits_to_bools(g("hours"), 24);
        s.days = bits_to_bools(g("days"), 7);
        s.months = bits_to_bools(g("months"), 12);
        out.push(s);
    }
    Some(out)
}

pub fn write_jingles_csv(path: &PathBuf, jingles: &[Jingle]) -> Result<(), String> {
    let mut out = String::from("\u{feff}id;title;family;group;enabled;volume;duration;start;intro;refrain_in;refrain_out;outro;next;fade_out;lufs;peak;comment;path;points;fade_in;hours;days;months\r\n");
    for j in jingles {
        let cols = [
            j.id.to_string(),
            csv_esc(&j.title),
            csv_esc(&j.family),
            csv_esc(&j.group),
            if j.enabled { "1" } else { "0" }.to_string(),
            j.volume.to_string(),
            format!("{:.3}", j.duration),
            format!("{:.3}", j.marks.start),
            format!("{:.3}", j.marks.intro),
            format!("{:.3}", j.marks.refrain_in),
            format!("{:.3}", j.marks.refrain_out),
            format!("{:.3}", j.marks.outro),
            format!("{:.3}", j.marks.end),
            format!("{:.3}", j.fade_out),
            fmt_opt_f32(j.lufs),
            fmt_opt_f32(j.peak),
            csv_esc(&j.comment),
            csv_esc(&j.path),
            j.points.code().into(),
            format!("{:.3}", j.marks.fade_in),
            bools_to_bits(&j.hours),
            bools_to_bits(&j.days),
            bools_to_bits(&j.months),
        ];
        out.push_str(&cols.join(";"));
        out.push_str("\r\n");
    }
    write_text_atomic(path, &out)
}

pub fn read_jingles_csv(path: &PathBuf) -> Option<Vec<Jingle>> {
    let text = read_data(path).ok()?;
    let rows = csv_parse(&text);
    if rows.is_empty() {
        return None;
    }
    let header = &rows[0];
    let mut out = Vec::with_capacity(rows.len().saturating_sub(1));
    for r in rows.iter().skip(1) {
        let g = |name: &str| csv_get(header, r, name);
        let path_s = g("path").to_string();
        let title_s = g("title").to_string();
        if path_s.is_empty() && title_s.is_empty() {
            continue;
        }
        let duration = parse_f64_or(g("duration"), 0.0);
        out.push(Jingle {
            id: g("id").trim().parse().unwrap_or(0),
            title: title_s,
            family: g("family").to_string(),
            group: g("group").to_string(),
            enabled: parse_bool(g("enabled"), true),
            volume: g("volume").trim().parse().unwrap_or(100).clamp(20, 150),
            duration,
            marks: Marks {
                start: parse_f64_or(g("start"), 0.0),
                intro: parse_f64_or(g("intro"), 0.0),
                refrain_in: parse_f64_or(g("refrain_in"), 0.0),
                refrain_out: parse_f64_or(g("refrain_out"), 0.0),
                outro: parse_f64_or(g("outro"), 0.0),
                end: parse_f64_or(g("next"), duration),
                fade_in: parse_f64_or(g("fade_in"), 0.0),
            },
            fade_out: parse_f64_or(g("fade_out"), 0.0),
            lufs: parse_opt_f32(g("lufs")),
            peak: parse_opt_f32(g("peak")),
            comment: g("comment").to_string(),
            path: path_s,
            points: crate::automix::Points::from_code(g("points")),
            hours: bits_to_bools(g("hours"), 24),
            days: bits_to_bools(g("days"), 7),
            months: bits_to_bools(g("months"), 12),
        });
    }
    Some(out)
}

pub fn short_name(p: &str) -> String {
    match crate::files::name(p) {
        "" => p.to_string(),
        n => n.to_string(),
    }
}

/// « --:11 », « -:03:41 » : format d'affichage des durées comme dans la grille d'origine
pub fn fmt_neg(secs: f64) -> String {
    if secs <= 0.0 {
        return String::new();
    }
    let s = secs.round() as i64;
    let m = s / 60;
    let ss = s % 60;
    if m == 0 {
        format!("--:{:02}", ss)
    } else {
        format!("-:{:02}:{:02}", m, ss)
    }
}

pub fn fmt_outro(secs: f64) -> String {
    if secs <= 0.0 {
        return String::new();
    }
    let s = secs.round() as i64;
    let m = s / 60;
    let ss = s % 60;
    if m == 0 {
        format!("-:--:{:02}", ss)
    } else {
        format!("-:{:02}:{:02}", m, ss)
    }
}

/// Valeur de `last_fired` pour un passage : le jour et l'heure prévue, pour qu'un horaire modifié repasse le jour même.
pub fn fired(today: &str, at: i64) -> String {
    format!("{today} {}", fmt_hms(at))
}

pub fn fmt_hms(secs_of_day: i64) -> String {
    let s = secs_of_day.rem_euclid(86400);
    format!("{:02}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
}

pub fn fmt_ms(secs: f64) -> String {
    let s = secs.max(0.0).round() as i64;
    format!("{:02}:{:02}", s / 60, s % 60)
}

pub fn fmt_mmss_cent(secs: f64) -> String {
    let neg = secs < 0.0;
    let v = secs.abs();
    let m = (v / 60.0).floor() as i64;
    let s = v - (m as f64) * 60.0;
    format!("{}{:02}:{:05.2}", if neg { "-" } else { "" }, m, s)
}

pub fn parse_hms(s: &str) -> Option<u32> {
    let parts: Vec<&str> = s.trim().split(':').collect();
    let nums: Option<Vec<u32>> = parts.iter().map(|p| p.trim().parse::<u32>().ok()).collect();
    let nums = nums?;
    if nums[0] > 23 || nums[1..].iter().any(|n| *n > 59) {
        return None;
    }
    match nums.len() {
        1 => Some(nums[0] * 3600),
        2 => Some(nums[0] * 3600 + nums[1] * 60),
        3 => Some(nums[0] * 3600 + nums[1] * 60 + nums[2]),
        _ => None,
    }
    .filter(|v| *v < 86400)
}

/// Petit générateur pseudo-aléatoire (xorshift) pour le générateur de playlist.
pub struct Rng(pub u64);
impl Rng {
    pub fn seeded() -> Self {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(12345);
        Rng(t | 1)
    }
    pub fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    pub fn f64(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    pub fn range(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next() % n as u64) as usize
        }
    }
}

pub fn hash_str(s: &str) -> u64 {
    let mut h: u64 = 1469598103934665603;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    h
}

#[cfg(test)]
mod old_name_tests {
    use super::*;

    #[test]
    fn recherche_d_evenement() {
        let e = Event { name: "Flash infos".into(), comment: "Météo".into(), time: 8 * 3600, action: EventAction::PlayFile("C:/Sons/Bulletin.mp3".into()), ..Default::default() };
        for q in ["", "flash", "météo", "08:00", "bulletin"] {
            assert!(e.matches(q), "{q}");
        }
        assert!(!e.matches("sons") && !e.matches("09:00"));
    }

    #[test]
    fn chemins_de_l_ancien_dossier() {
        let base = r"C:\Users\Moi\AppData\Roaming";
        let mut db = Database::default();
        db.webcast.logger.folder = format!(r"{base}\OndeStudio\Pige");
        db.settings.voice_folder = format!(r"{base}\OndeStudio");
        db.settings.music_folders = vec![format!(r"{base}\OndeStudio\VoiceTracks"), r"D:\OndeStudio\Sons".into(), format!(r"{base}\OndeStudio2")];
        db.settings.folder_last_used.insert(format!(r"{base}\OndeStudio\VoiceTracks"), 5);
        db.scheduled_recordings = vec![ScheduledRecording { folder: format!("{}/OndeStudio/Rec", base.replace('\\', "/")), ..Default::default() }];
        db.queue = vec![PlaylistItem { path: format!(r"{base}\OndeStudio\VoiceTracks\a.wav"), ..Default::default() }];
        let text = rename_old_paths(serde_json::to_string_pretty(&db).unwrap(), base);
        let db: Database = serde_json::from_str(&text).unwrap();
        assert_eq!(db.webcast.logger.folder, format!(r"{base}\RT One\Pige"));
        assert_eq!(db.settings.voice_folder, format!(r"{base}\RT One"));
        assert_eq!(db.settings.music_folders[0], format!(r"{base}\RT One\VoiceTracks"));
        // Un vrai dossier de l'utilisateur, ailleurs ou au nom voisin, garde son nom.
        assert_eq!(db.settings.music_folders[1], r"D:\OndeStudio\Sons");
        assert_eq!(db.settings.music_folders[2], format!(r"{base}\OndeStudio2"));
        assert_eq!(db.settings.folder_last_used[&format!(r"{base}\RT One\VoiceTracks")], 5);
        assert!(db.scheduled_recordings[0].folder.ends_with("Roaming/RT One/Rec"));
        assert_eq!(db.queue[0].path, format!(r"{base}\RT One\VoiceTracks\a.wav"));
        let csv = rename_old_paths(format!("1;{base}\\OndeStudio\\Pige\\a.ogg;x\n"), base);
        assert_eq!(csv, format!("1;{base}\\RT One\\Pige\\a.ogg;x\n"));
    }

    #[test]
    fn fichiers_de_l_ancien_dossier() {
        let root = std::env::temp_dir().join(format!("rtone_nom_{}", std::process::id()));
        let (old, new) = (root.join(OLD_DIR), root.join("RT One"));
        let put = |p: PathBuf, t: &str| {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, t).unwrap();
        };
        put(old.join("Pige/jour/a.ogg"), "pige");
        put(old.join("VoiceTracks/b.wav"), "ancien");
        put(new.join("VoiceTracks/b.wav"), "nouveau");
        put(old.join("data/songs.json"), "[]");
        put(old.join("station.json"), "{}");
        adopt_old_files(&old, &new);
        let read = |p: PathBuf| std::fs::read_to_string(p).unwrap();
        assert_eq!(read(new.join("Pige/jour/a.ogg")), "pige");
        assert!(!old.join("Pige/jour/a.ogg").exists());
        // Rien n'est écrasé ni perdu.
        assert_eq!(read(new.join("VoiceTracks/b.wav")), "nouveau");
        assert_eq!(read(old.join("VoiceTracks/b.wav")), "ancien");
        assert!(old.join("station.json").exists() && old.join("data/songs.json").exists());
        assert!(!new.join("data").exists());
        // Un fichier supprimé ensuite ne revient pas au lancement suivant.
        std::fs::remove_file(new.join("Pige/jour/a.ogg")).unwrap();
        adopt_old_files(&old, &new);
        assert!(!new.join("Pige/jour/a.ogg").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn donnees_sorties_du_dossier_temporaire() {
        let root = std::env::temp_dir().join(format!("rtone_temp_{}", std::process::id()));
        let (temp, base) = (root.join("T"), root.join("Application Support"));
        // Rien à reprendre.
        assert_eq!(leave_temp(&temp, base.clone()), base);
        let put = |t: &str| {
            std::fs::create_dir_all(temp.join("RT One/VST")).unwrap();
            std::fs::write(temp.join("RT One/station.json"), t).unwrap();
        };
        put("1");
        assert_eq!(leave_temp(&temp, base.clone()), base);
        assert!(base.join("RT One/VST").is_dir() && !temp.join("RT One").exists());
        // Des données déjà en place ne sont jamais remplacées.
        put("2");
        assert_eq!(leave_temp(&temp, base.clone()), base);
        assert_eq!(std::fs::read_to_string(base.join("RT One/station.json")).unwrap(), "1");
        std::fs::remove_dir_all(&root).unwrap();

        let old = temp.join("RT One").to_string_lossy().to_string();
        let new = base.join("RT One").to_string_lossy().to_string();
        let text = format!("\"{old}/Pige/a.ogg\" \"{old}\" \"/private{old}/b\" \"{old}2/c\"");
        assert_eq!(leave_temp_paths(text, &temp, &base), format!("\"{new}/Pige/a.ogg\" \"{new}\" \"{new}/b\" \"{old}2/c\""));
    }

    #[test]
    fn dossiers_inutilises_retires_chaque_jour() {
        const D: i64 = 86_400;
        let now = 1000 * D;
        let mut s = Settings { folders_checked: now - D, ..Default::default() };
        s.music_folders = [r"E:\Musiques", r"E:\Musiques\1980", r"E:\Vieux", r"E:\Musiques2", r"E:\Neuf"].map(String::from).to_vec();
        for (f, days) in [(r"E:\Musiques", 300), (r"e:\musiques\1980", 1), (r"E:\Vieux", 401), (r"E:\Musiques2", 399)] {
            s.folder_last_used.insert(f.into(), now - days * D);
        }
        // Le dossier principal reste : un de ses sous-dossiers sert. Un dossier jamais utilisé a 400 jours devant lui.
        // Déjà compris dans E:\Musiques, le sous-dossier quitte la liste ; son usage compte toujours.
        assert_eq!(optimize_folders_daily(&mut s, now), (vec![r"E:\Vieux".to_string()], vec![r"E:\Musiques\1980".to_string()]));
        assert_eq!(s.music_folders, [r"E:\Musiques", r"E:\Musiques2", r"E:\Neuf"]);
        // Rien de plus avant 24 heures, puis Musiques2 passe les 400 jours.
        assert_eq!(optimize_folders_daily(&mut s, now + D - 1), Default::default());
        let mut off = Settings { folders_auto: false, ..s.clone() };
        assert_eq!(optimize_folders_daily(&mut off, now + 2 * D), Default::default());
        assert_eq!(optimize_folders_daily(&mut s, now + 2 * D).0, [r"E:\Musiques2"]);
        // Trois mois sans ouvrir RT One : rien ne disparaît au retour.
        assert_eq!(optimize_folders_daily(&mut s, now + 92 * D), Default::default());
        assert_eq!(s.music_folders.len(), 2);
    }

    #[test]
    fn sous_dossiers_deja_compris() {
        // Les mêmes dossiers, écrits comme le système les écrit.
        let at = |p: &str| if cfg!(windows) { p.to_string() } else { format!("/{}", p.replace(':', "").replace('\\', "/")) };
        let mut s = Settings { music_folders: vec![at(r"E:\Musiques")], ..Default::default() };
        // Un son joué dans un sous-dossier n'ajoute rien, mais fait servir le dossier principal.
        touch_folder(&mut s, &at(r"e:\musiques\1980\Été\a.mp3"));
        assert_eq!(s.music_folders, [at(r"E:\Musiques")]);
        assert!(folder_used(&s, &at(r"E:\Musiques")).is_some());
        assert_eq!(add_folder(&mut s, &at(r"E:\Musiques\"), 1), Some(at(r"E:\Musiques")));
        // Un nom qui commence pareil est un autre dossier ; trop profond, la recherche n'y descend pas.
        touch_folder(&mut s, &at(r"E:\Musiques2\a.mp3"));
        touch_folder(&mut s, &at(r"E:\Musiques\1\2\3\4\5\a.mp3"));
        touch_folder(&mut s, &at(r"E:\Musiques\1\2\3\4\5\6\a.mp3"));
        assert_eq!(s.music_folders, [at(r"E:\Musiques"), at(r"E:\Musiques2"), at(r"E:\Musiques\1\2\3\4\5\6")]);
        // Le dossier principal ajouté après les autres, un disque entier, et le même dossier deux fois.
        s.music_folders = [at(r"D:\Sons\Rock"), at(r"D:\"), at(r"F:\Pubs"), at(r"f:\pubs\"), at(r"D:\Jingles")].to_vec();
        assert_eq!(merge_folders(&mut s), [at(r"D:\Sons\Rock"), at(r"f:\pubs\"), at(r"D:\Jingles")]);
        assert_eq!(s.music_folders, [at(r"D:\"), at(r"F:\Pubs")]);
        assert!(merge_folders(&mut s).is_empty());
        // Le dossier du milieu s'en va, mais le plus profond est hors de portée du premier : il reste.
        s.music_folders = [at(r"E:\a"), at(r"E:\a\b\c\d"), at(r"E:\a\b\c\d\e\f\g")].to_vec();
        assert_eq!(merge_folders(&mut s), [at(r"E:\a\b\c\d")]);
    }

    #[test]
    fn points_des_fonds_sonores() {
        let it = |uid, kind, path: &str, intro, end| PlaylistItem { uid, kind, path: path.into(), marks: Marks { intro, end, ..Default::default() }, ..Default::default() };
        // Intro posée dans la fiche du jingle, ligne du modèle restée sans point : elle la prend à l'ouverture.
        let mut db = Database::default();
        db.jingles = vec![Jingle { id: 1, path: r"E:\J\Fond.ogg".into(), marks: Marks { intro: 10.0, end: 268.647, ..Default::default() }, ..Default::default() }];
        let items = vec![it(1, ItemKind::Bed, r"e:\j\fond.ogg", 0.0, 268.64673), it(2, ItemKind::Bed, r"E:\J\Fond.ogg", 4.0, 268.6), it(3, ItemKind::Jingle, r"E:\J\Fond.ogg", 0.0, 268.6), it(4, ItemKind::Bed, r"E:\J\Fond.ogg", 0.0, 60.0)];
        db.playlists = vec![SavedPlaylist { kind: PlaylistKind::Template, items, ..Default::default() }];
        db.recall_points();
        let intros = |db: &Database| db.playlists[0].items.iter().map(|i| i.intro_len()).collect::<Vec<_>>();
        assert_eq!(intros(&db), [10.0, 4.0, 0.0, 0.0]);
        assert_eq!(db.playlists[0].items[0].properties(), "Fond sonore - Intro : 10 s");
        // Réglage changé : les lignes qui avaient l'ancien suivent, pas celle réglée à part.
        let old = db.jingles[0].marks.clone();
        db.spread_points(r"E:\J\Fond.ogg", &old, &Marks { intro: 8.0, end: 268.647, ..Default::default() }, 0.0);
        assert_eq!(intros(&db)[..2], [8.0, 4.0]);
        // Nouvel ajout : l'intro de la fiche, ou celle retenue pour ce fichier.
        let mut new = it(5, ItemKind::Bed, r"E:\J\Fond.ogg", 0.0, 268.6);
        db.apply_bed_preset(&mut new);
        assert_eq!(new.intro_len(), 10.0);
        db.remember_bed(&it(6, ItemKind::Bed, r"E:\J\Fond.ogg", 3.0, 268.6));
        let mut new = it(5, ItemKind::Bed, r"E:\J\Fond.ogg", 0.0, 268.7);
        db.apply_bed_preset(&mut new);
        assert_eq!(new.intro_len(), 3.0);
        // Même nom, autre dossier : fichier déplacé, sauf si ses points n'y tiennent pas.
        for (len, intro) in [(268.6, 3.0), (20.0, 0.0)] {
            let mut new = it(7, ItemKind::File, r"D:\Ailleurs\fond.ogg", 0.0, len);
            db.apply_bed_preset(&mut new);
            assert_eq!(new.intro_len(), intro);
        }
        // Une ligne changée est retenue, une ligne nouvelle ne remplace pas ce qui est connu.
        let (a, b) = (it(8, ItemKind::File, "v.wav", 0.0, 5.0), PlaylistItem { fade_out: 1.5, ..it(8, ItemKind::File, "v.wav", 0.0, 4.0) });
        db.learn_points(&[a.clone()], &[a.clone()]);
        assert!(db.preset("v.wav", 5.0).is_none());
        db.learn_points(&[a.clone()], &[b.clone()]);
        db.learn_points(&[], &[it(9, ItemKind::File, "v.wav", 1.0, 5.0)]);
        db.queue = vec![PlaylistItem { uid: 10, ..a.clone() }, PlaylistItem { points: crate::automix::Points::Done, ..a }];
        assert!(db.recall_points() && !db.recall_points());
        assert_eq!((db.queue[0].marks.end, db.queue[0].fade_out, db.queue[1].marks.end), (4.0, 1.5, 5.0));
    }

    /// Un top horaire réglé dans les jingles garde ses points quand il est appelé comme simple fichier.
    #[test]
    fn points_du_fichier_partout() {
        use crate::automix::Points;
        let m = |start, end| Marks { start, end, ..Default::default() };
        let line = |path: &str, end| PlaylistItem { kind: ItemKind::File, path: path.into(), marks: m(0.0, end), ..Default::default() };
        let mut db = Database::default();
        db.jingles = vec![
            Jingle { id: 1, path: r"T:\Tops\14h.wav".into(), duration: 10.0, marks: m(0.4, 7.0), points: Points::Done, ..Default::default() },
            // Seul Next est posé, et une fiche pas encore calculée.
            Jingle { id: 2, path: r"T:\Tops\15h.wav".into(), duration: 10.0, marks: m(0.0, 6.0), points: Points::Done, ..Default::default() },
            Jingle { id: 3, path: r"T:\Tops\16h.wav".into(), duration: 10.0, marks: m(0.0, 10.0), points: Points::Todo, ..Default::default() },
        ];
        db.songs = vec![Song { id: 4, path: r"T:\s.mp3".into(), duration: 200.0, marks: m(1.0, 190.0), points: Points::Done, ..Default::default() }];
        let got = |db: &Database, path: &str, end| {
            let mut it = line(path, end);
            db.apply_bed_preset(&mut it).then_some((it.marks.start, it.marks.end))
        };
        assert_eq!(got(&db, "t:/tops/14H.wav", 10.0), Some((0.4, 7.0)));
        assert_eq!(got(&db, r"T:\Tops\15h.wav", 10.0), Some((0.0, 6.0)));
        assert_eq!(got(&db, r"T:\Tops\16h.wav", 10.0), None);
        assert_eq!(got(&db, r"T:\s.mp3", 200.0), Some((1.0, 190.0)));
        // Le fichier a été remplacé par un plus long : les anciens points le couperaient.
        assert_eq!(got(&db, r"T:\Tops\14h.wav", 60.0), None);
        // Points réglés sur le fichier lui-même : ils passent devant la fiche, et la suivent si on la change.
        db.remember_bed(&PlaylistItem { marks: m(0.9, 8.0), volume: 100, ..line(r"T:\Tops\14h.wav", 0.0) });
        assert_eq!(got(&db, r"T:\Tops\14h.wav", 10.0), Some((0.9, 8.0)));
        db.sync_preset(r"T:\Tops\14h.wav", &m(0.2, 9.0), 0.0);
        assert_eq!(got(&db, r"T:\Tops\14h.wav", 10.0), Some((0.2, 9.0)));
        db.sync_preset(r"T:\Tops\15h.wav", &m(0.2, 9.0), 0.0);
        assert_eq!(db.bed_presets.len(), 2, "une fiche seule ne crée pas de réglage à part");
    }

    /// Le même fichier dans les jingles et dans l'habillage des publicités : un seul jeu de points.
    #[test]
    fn un_fichier_a_deux_endroits() {
        use crate::automix::Points;
        let m = |start, end| Marks { start, end, ..Default::default() };
        let row = |uid, kind, marks| PlaylistItem { uid, kind, path: "t:/pub/OUTRO.wav".into(), title: "OUTRO".into(), marks, points: Points::Done, ..Default::default() };
        let base = || {
            let mut db = Database::default();
            db.jingles = vec![Jingle { id: 1, title: "Outro pub".into(), path: r"T:\Pub\outro.wav".into(), duration: 10.0, marks: m(0.4, 7.0), fade_out: 0.5, points: Points::Done, ..Default::default() }];
            db.ad_packaging.after = vec![row(2, ItemKind::File, m(0.0, 10.0))];
            db.ad_packagings = vec![AdPackaging { id: 3, between: vec![row(4, ItemKind::Jingle, m(0.0, 10.0))], ..Default::default() }];
            db
        };
        let packs = |db: &Database| db.all_packs().flat_map(|p| p.between.iter().chain(&p.after)).map(|i| (i.title.clone(), i.marks.start, i.marks.end, i.fade_out)).collect::<Vec<_>>();
        // À l'ouverture, l'habillage reprend la fiche du jingle.
        let mut db = base();
        db.align_packs();
        assert_eq!(packs(&db), vec![("Outro pub".to_string(), 0.4, 7.0, 0.5); 2]);
        // Réglé à la main dans l'habillage : c'est la fiche qui suit.
        let mut db = base();
        db.ad_packaging.after[0].marks = m(0.2, 8.0);
        let hand = db.ad_packaging.after[0].clone();
        db.remember_bed(&hand);
        db.align_packs();
        assert_eq!((db.jingles[0].marks.clone(), packs(&db)[1].2), (m(0.2, 8.0), 8.0));
        // Changé quelque part : tout suit, publicité et chanson comprises. L'intro de la chanson reste.
        db.spots = vec![Spot { id: 5, path: r"T:\Pub\Outro.wav".into(), duration: 10.0, ..Default::default() }];
        db.songs = vec![Song { id: 6, path: r"T:\Pub\Outro.wav".into(), duration: 10.0, marks: Marks { intro: 3.0, ..m(0.0, 10.0) }, ..Default::default() }];
        db.queue = vec![row(7, ItemKind::Jingle, m(0.2, 8.0)), row(8, ItemKind::File, m(1.0, 5.0))];
        let from = row(9, ItemKind::File, m(0.6, 6.0));
        for old in db.share_points(&from, May::ALL) {
            db.spread_points(&from.path, &old, &from.marks, from.fade_out);
        }
        assert!(packs(&db).iter().all(|p| (p.1, p.2) == (0.6, 6.0)));
        assert_eq!((db.jingles[0].marks.end, db.spots[0].length(), db.songs[0].marks.intro, db.songs[0].marks.end), (6.0, 5.4, 3.0, 6.0));
        assert_eq!((db.queue[0].marks.end, db.queue[1].marks.end), (6.0, 5.0), "une ligne réglée à part garde ses points");
        assert_eq!(db.file_points(ItemKind::File, &from.path, 10.0).unwrap().marks, from.marks);
        assert!(db.share_points(&from, May::ALL).is_empty());
        // Un fond sonore ne coupe pas la publicité ; une section verrouillée ne change pas.
        db.share_points(&row(9, ItemKind::Bed, m(1.0, 9.0)), May { jingles: false, ..May::ALL });
        assert_eq!((db.spots[0].marks.end, db.jingles[0].marks.end, packs(&db)[0].2), (6.0, 6.0, 9.0));
    }

    #[test]
    fn evenements_en_alternance() {
        let day = |d: u32| chrono::NaiveDate::from_ymd_opt(2026, 12, d).unwrap();
        let ev = |id: u64, h: u32, c: &str| Event {
            id,
            name: if id == 2 { " agenda ".into() } else { "Agenda".into() },
            comment: c.into(),
            time: h * 3600,
            alternate: true,
            timing: EventTiming::Last,
            action: if c.is_empty() { EventAction::Nothing } else { EventAction::PlayFile(c.into()) },
            ..Default::default()
        };
        let mut l = vec![ev(1, 9, "A"), ev(2, 12, "B"), ev(3, 16, "")];
        l.push(Event { id: 4, name: "Flash".into(), ..ev(4, 10, "F") });
        l.push(Event { enabled: false, ..ev(5, 18, "X") });
        l.push(Event { alternate: false, ..ev(6, 20, "Y") });
        let play = |l: &[Event], d: u32| l.iter().filter(|e| e.id < 4).map(|e| event_on(l, e, day(d)).comment).collect::<Vec<_>>();
        // Chaque contenu passe une fois par jour, et trois jours suffisent pour qu'il ait eu les trois horaires.
        let days: Vec<_> = (26..29).map(|d| play(&l, d)).collect();
        for k in 0..3 {
            for set in [days[k].clone(), days.iter().map(|d| d[k].clone()).collect()] {
                let mut s = set;
                s.sort();
                assert_eq!(s, ["", "A", "B"]);
            }
        }
        assert_eq!(play(&l, 29), days[0]);
        assert!(l[3..].iter().all(|e| event_on(&l, e, day(26)).comment == e.comment), "seuls dans leur groupe, éteints ou sans alternance");
        // L'horaire reste, le vide ne compte pas comme prochain événement.
        let k = days[0].iter().position(|c| c.is_empty()).unwrap();
        let real = event_on(&l, &l[k], day(26));
        assert_eq!((real.id, real.time, real.action.clone()), (l[k].id, l[k].time, EventAction::Nothing));
        l.truncate(3);
        let hours: Vec<i64> = [8, 9, 12, 16].iter().map(|h| next_event(&l, day(26).and_hms_opt(*h, 30, 0).unwrap()).unwrap().1 / 3600).collect();
        let full = |d: usize| (0..3).filter(|i| !days[d][*i].is_empty()).map(|i| l[i].time as i64 / 3600).collect::<Vec<_>>();
        let want: Vec<i64> = [8, 9, 12, 16].iter().map(|h| full(0).into_iter().find(|x| x > h).unwrap_or(24 + full(1)[0])).collect();
        assert_eq!(hours, want);
        // Le lundi seulement, à sept : l'alternance avance quand même d'une semaine à l'autre.
        let mut w: Vec<Event> = (1..8).map(|i| Event { name: "Agenda".into(), days: (0..7).map(|d| d == 0).collect(), ..ev(i, i as u32, &i.to_string()) }).collect();
        assert_ne!(play(&w, 21), play(&w, 28));
        // Un événement qui ne passe pas ce jour-là ne donne pas son contenu.
        w[1].date_from = "2026-12-21".into();
        assert!(w.iter().filter(|e| e.id != 2).all(|e| event_on(&w, e, day(28)).comment != "2"));
    }

    #[test]
    fn trait_des_fonds_sonores() {
        use ItemKind::*;
        let draw = |l: &[PlaylistItem], live| bed_links(l, live).iter().map(|b| b.map_or('.', |b| if !b.above { '┌' } else if b.below { '│' } else { '└' })).collect::<String>();
        let list = |k: &[ItemKind]| k.iter().map(|k| PlaylistItem { kind: *k, ..Default::default() }).collect::<Vec<_>>();
        let mut l = list(&[Song, Bed, VoiceTrack, Overlay, VoiceTrack, Comment, Song, Bed, Song, Bed, VoiceTrack, Bed, VoiceTrack]);
        assert_eq!(draw(&l, false), ".┌││└....┌└┌└");
        // Une voix ne coupe pas son propre fond, mais celui des autres.
        // Une chanson ou un jingle superposé ne coupe pas le fond ; à sa place, son remplaçant non plus.
        let mut o = list(&[Bed, Song, Jingle, VoiceTrack, Song]);
        (o[1].over_bed, o[2].over_bed) = (true, true);
        assert_eq!(draw(&o, false), "┌││└.");
        assert!(o[1].properties().contains(t!("Superposition")));
        let mut new = PlaylistItem { kind: Song, ..Default::default() };
        new.keep_actions(&o[2]);
        assert!(new.on_bed() && !new.ends_bed());
        new.keep_actions(&o[4]);
        assert!(!new.on_bed() && new.ends_bed());
        l[2].stop_bed = true;
        assert!(draw(&l, false).starts_with(".┌││└."));
        l[4].stop_bed = true;
        assert!(draw(&l, false).starts_with(".┌│└.."));
        (l[2].stop_bed, l[4].stop_bed) = (false, false);
        // Fond déjà à l'antenne, puis rien d'autre que des commentaires.
        assert_eq!((draw(&l[2..4], true), draw(&list(&[Comment, Song]), true)), ("│└".into(), "..".into()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heures_impossibles() {
        assert_eq!((parse_hms("12:59:59"), parse_hms("7"), parse_hms("0:05")), (Some(46_799), Some(25_200), Some(300)));
        assert_eq!((parse_hms("12:99:99"), parse_hms("24:00"), parse_hms("1:60"), parse_hms("99999999")), (None, None, None, None));
        assert!(crate::engine::date_in("2026-12-27", " 2026-12-27", "2026-12-27 "));
    }

    /// Catégorie et liner reviennent du fichier ; un ancien fichier, qui ne les a pas, les prend dans la base.
    #[test]
    fn categorie_et_liner_relus() {
        let p = std::env::temp_dir().join(format!("rtone_cat_{}.csv", std::process::id()));
        let song = |id, cat: &str, liner: &str| Song { id, title: format!("T{id}"), category: cat.into(), liner: liner.into(), ..Default::default() };
        let songs = vec![song(1, "Or", "Bonjour; \"toi\""), song(2, "Nouveauté", "")];
        write_songs_csv(&p, &songs).unwrap();
        let back = |old: &[Song]| keep_missing_columns(&p, read_songs_csv(&p).unwrap(), old).iter().map(|s| (s.category.clone(), s.liner.clone())).collect::<Vec<_>>();
        let want: Vec<_> = songs.iter().map(|s| (s.category.clone(), s.liner.clone())).collect();
        assert_eq!(back(&[]), want);
        std::fs::write(&p, "id;artist;title\n1;A;T1\n2;B;T2\n").unwrap();
        assert_eq!(back(&songs), want);
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn numeros_jamais_repris() {
        let mut db = Database::default();
        db.songs = vec![Song { id: 5, ..Default::default() }];
        db.spots = vec![Spot { id: 900, ..Default::default() }];
        db.playlists = vec![SavedPlaylist { id: 1200, ..Default::default() }];
        assert!(db.last_id() >= 1200);
    }

    /// Copie d'une vraie station (`APPDATA` et `RTONE_COPIE` = dossier de la copie) : relue, sauvée, relue, rien ne bouge.
    #[test]
    #[ignore]
    fn vraie_station_relue() {
        let root = PathBuf::from(std::env::var("RTONE_COPIE").unwrap());
        assert!(data_dir().starts_with(&root), "jamais dans la vraie station");
        let all = |d: &Database| {
            [
                serde_json::to_value(&d.songs).unwrap(), serde_json::to_value(&d.jingles).unwrap(), serde_json::to_value(&d.playlists).unwrap(),
                serde_json::to_value(&d.spots).unwrap(), serde_json::to_value(&d.sequences).unwrap(), serde_json::to_value(&d.events).unwrap(),
                serde_json::to_value(&d.settings).unwrap(), serde_json::to_value(&d.webcast).unwrap(), serde_json::to_value(&d.ftp).unwrap(),
                serde_json::to_value(&d.queue).unwrap(), serde_json::to_value(&d.scheduled_recordings).unwrap(),
            ]
        };
        let a = load_db();
        println!("{} chansons, {} jingles, {} playlists, {} pubs, {} événements", a.songs.len(), a.jingles.len(), a.playlists.len(), a.spots.len(), a.events.len());
        let t = std::time::Instant::now();
        let mut copy = a.clone();
        println!("copie avant sauvegarde : {:?}", t.elapsed());
        save_db(&mut copy).unwrap();
        let b = load_db();
        std::fs::write(db_path(), "{").unwrap();
        let c = load_db();
        let (a, b, c) = (all(&a), all(&b), all(&c));
        for i in 0..a.len() {
            println!("partie {i} : relue {} ; après station.json abîmé {}", a[i] == b[i], a[i] == c[i]);
        }
        assert!(a == b);
    }

    /// Arrêt brutal pendant l'écriture : `station.json` est illisible, tout le reste revient des fichiers séparés.
    /// Se relance lui-même avec un autre dossier de données : celui de la station n'est jamais touché.
    #[cfg(windows)]
    #[test]
    fn station_abimee_tout_revient() {
        let mine = std::env::temp_dir().join(format!("rtone_reprise_{}", std::process::id()));
        if std::env::var("RTONE_REPRISE").is_err() {
            std::fs::create_dir_all(&mine).unwrap();
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "model::tests::station_abimee_tout_revient", "--nocapture"])
                .env("APPDATA", &mine)
                .env("RTONE_REPRISE", &mine)
                .output()
                .unwrap();
            let _ = std::fs::remove_dir_all(&mine);
            assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            return;
        }
        let root = PathBuf::from(std::env::var("RTONE_REPRISE").unwrap());
        assert!(data_dir().starts_with(&root), "jamais dans la vraie station");
        let mut db = Database::default();
        db.settings.station = "Radio Essai".into();
        db.webcast.ffmpeg = "C:/essai/ffmpeg.exe".into();
        db.songs = vec![Song { id: 11, title: "S".into(), path: "s.mp3".into(), category: "Or".into(), liner: "L".into(), ..Default::default() }];
        db.spots = vec![Spot { id: 777, title: "Pub".into(), ..Default::default() }];
        db.scheduled_recordings = vec![ScheduledRecording { id: 800, name: "Messe".into(), ..Default::default() }];
        db.next_id = 801;
        save_db(&mut db.clone()).unwrap();
        let same = |d: &Database| {
            assert_eq!((d.settings.station.as_str(), d.webcast.ffmpeg.as_str()), ("Radio Essai", "C:/essai/ffmpeg.exe"));
            assert_eq!((d.songs[0].category.as_str(), d.songs[0].liner.as_str(), d.spots[0].id), ("Or", "L", 777));
            assert_eq!(d.scheduled_recordings.len(), 1);
            assert!(d.clone().new_id() > 800);
        };
        same(&load_db());
        // Fichier des chansons réduit à ses titres de colonnes : la base n'est pas vidée.
        let csv = sections_dir().join("songs.csv");
        let head = std::fs::read_to_string(&csv).unwrap().lines().next().unwrap().to_string();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::write(&csv, head + "\n").unwrap();
        same(&load_db());
        save_db(&mut db.clone()).unwrap();
        std::fs::write(db_path(), "{ \"songs\": [ {").unwrap();
        same(&load_db());

        // Sans changement, rien n'est réécrit ; une playlist changée ne réécrit qu'elle et le fichier global.
        db.playlists = (1..=3).map(|id| SavedPlaylist { id, title: format!("P{id}"), ..Default::default() }).collect();
        save_db(&mut db.clone()).unwrap();
        let date = |n: &str| std::fs::metadata(sections_dir().join(n)).unwrap().modified().unwrap();
        let all = || [date("songs.csv"), date("songs.json"), date("playlists/1.json"), date("settings.json"), date("webcast.json"), std::fs::metadata(db_path()).unwrap().modified().unwrap(), date("playlists/2.json")];
        let before = all();
        std::thread::sleep(std::time::Duration::from_millis(50));
        save_db(&mut db.clone()).unwrap();
        assert_eq!(all(), before, "rien n'a changé");
        db.playlists[1].title = "Autre".into();
        save_db(&mut db.clone()).unwrap();
        let after = all();
        assert_eq!(after[..5], before[..5]);
        assert!(after[5] > before[5] && after[6] > before[6]);
        // Un passage à l'antenne attend la sauvegarde suivante, sauf si elle doit tout écrire (fermeture, archive).
        db.songs[0].plays += 1;
        save_parts(&mut db.clone(), false).unwrap();
        assert_eq!(all(), after);
        save_parts(&mut db.clone(), true).unwrap();
        assert!(date("songs.csv") > before[0] && load_db().songs[0].plays == 1);
        // Un fichier qui ne peut pas être écrit est signalé, et repris la fois suivante.
        let events = sections_dir().join("events.json");
        std::fs::remove_file(&events).unwrap();
        std::fs::create_dir(&events).unwrap();
        db.events.push(Event::default());
        assert!(save_db(&mut db.clone()).unwrap_err().contains("events.json"));
        std::fs::remove_dir(&events).unwrap();
        save_db(&mut db.clone()).unwrap();
        assert!(events.is_file());
    }
}

#[cfg(test)]
mod end_tests {
    use super::*;

    #[test]
    fn ce_jour_ou_a_partir_de_ce_jour() {
        let mut p = SavedPlaylist { start_date: "2027-01-04".into(), ..Default::default() };
        assert!(p.airs_on("2027-01-04", 0) && !p.airs_on("2027-01-05", 1), "date seule : ce jour-là");
        p.end_date = NO_END.into();
        assert!(!p.airs_on("2027-01-03", 6) && p.airs_on("2027-01-04", 0) && p.airs_on("2031-06-01", 6));
        assert!(!p.expired(chrono::NaiveDate::from_ymd_opt(2090, 1, 1).unwrap()));
        let mut e = Event { date_from: "2027-01-04".into(), ..Default::default() };
        assert!(e.on_day("2027-01-04", 0) && !e.on_day("2027-01-05", 1));
        e.date_to = NO_END.into();
        assert!(e.on_day("2027-01-05", 1));
    }
}

#[cfg(test)]
mod airtime_tests {
    use super::*;

    /// Les restrictions tiennent dans les fichiers de la base ; absentes d'un ancien fichier, tout est permis.
    #[test]
    fn restrictions_gardees_dans_la_base() {
        let d = std::env::temp_dir().join(format!("rt-mois-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let without = |n: usize, i: usize| (0..n).map(|k| k != i).collect::<Vec<bool>>();
        let s = Song { id: 1, title: "A".into(), months: without(12, 11), ..Default::default() };
        let j = Jingle { id: 2, title: "J".into(), hours: without(24, 3), days: without(7, 6), months: without(12, 0), ..Default::default() };
        let (ps, pj) = (d.join("s.csv"), d.join("j.csv"));
        write_songs_csv(&ps, &[s.clone()]).unwrap();
        write_jingles_csv(&pj, &[j.clone()]).unwrap();
        let (s2, j2) = (read_songs_csv(&ps).unwrap(), read_jingles_csv(&pj).unwrap());
        assert_eq!((&s2[0].months, &j2[0].hours, &j2[0].days, &j2[0].months), (&s.months, &j.hours, &j.days, &j.months));
        std::fs::write(&pj, "id;title;path\r\n3;Vieux;v.wav\r\n").unwrap();
        assert!(!read_jingles_csv(&pj).unwrap()[0].limited());
        let old: Jingle = serde_json::from_str(r#"{"id":3}"#).unwrap();
        assert!(!old.limited() && old.months.len() == 12);
        std::fs::remove_dir_all(&d).unwrap();
        // Depuis RT Link, pour plusieurs chansons.
        let set = serde_json::json!({ "months": without(12, 5), "hours": without(24, 0) });
        let n = crate::remote::with_fields(&s, set.as_object().unwrap(), 30).unwrap();
        assert_eq!((n.months, n.hours, n.days), (without(12, 5), without(24, 0), vec![true; 7]));
    }
}
