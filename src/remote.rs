//! Serveur HTTP/1.1 + JSON embarqué pour le compagnon `rtone-remote`.
//!
//! Zéro dépendance externe supplémentaire (basé sur `std::net::TcpListener` et `serde_json`).
//! Authentification par jeton (`Authorization: Bearer <token>`) sur tous les endpoints sauf `/api/ping`.

use crate::guard::Whole;
use crate::model::*;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Compte utilisateur distant avec permissions granulaires (`playlists`, `songs`, `ads`, `live`).
/// Les événements et streams externes ne sont pas éditables à distance (insertion uniquement).
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct RemoteUser {
    pub username: String,
    pub password: String,
    pub playlists: Perm,
    pub songs: Perm,
    pub ads: Perm,
    pub live: bool,
    /// Recherches par IA, faites et payées par RT One.
    #[serde(default = "yes")]
    pub ai: bool,
    /// Agenda / News. Un compte d'avant cette fonction y a les mêmes droits que sur les playlists.
    pub news: Option<Perm>,
    /// Seules playlists et seuls modèles que ce compte peut modifier ou supprimer ; vide : tous.
    pub only: Vec<u64>,
    /// Rubriques que ce compte peut consulter.
    pub reads: Reads,
}

/// Lecture, rubrique par rubrique. Un compte d'avant ce réglage lit tout. Ce qui passe à l'antenne reste visible.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct Reads {
    pub playlists: bool,
    /// Chansons et jingles.
    pub songs: bool,
    pub ads: bool,
    pub news: bool,
}

impl Default for Reads {
    fn default() -> Self {
        Self { playlists: true, songs: true, ads: true, news: true }
    }
}

impl Reads {
    /// Cette demande vise-t-elle une rubrique fermée ?
    fn denies(&self, path: &str) -> bool {
        let on = |l: &[&str]| l.iter().any(|p| path.starts_with(p));
        (!self.songs && on(&["/api/songs/", "/api/jingles/", "/api/library/", "/api/rotation", "/api/ai/"])) || (!self.playlists && on(&["/api/playlists"])) || (!self.news && on(&["/api/news"]))
    }
}

impl RemoteUser {
    pub fn news(&self) -> Perm {
        self.news.unwrap_or(self.playlists)
    }
}

fn yes() -> bool {
    true
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct RemoteCfg {
    pub enabled: bool,
    pub port: u16,
    pub token: String,
    /// Refuse ce qui n'est pas chiffré : ni RT Link en « http:// », ni une page web sans « https:// ».
    pub sealed_only: bool,
    /// Certificat reconnu, demandé à Let's Encrypt (`cert.rs`).
    pub trusted_cert: bool,
    pub users: Vec<RemoteUser>,
    /// Dossiers de réception des fichiers envoyés depuis RT Link (vide = dossier par défaut).
    #[serde(default)]
    pub voice_upload_dir: String,
    #[serde(default)]
    pub music_upload_dir: String,
    #[serde(default)]
    pub ads_upload_dir: String,
    #[serde(default)]
    pub other_upload_dir: String,
}

impl Default for RemoteCfg {
    fn default() -> Self {
        Self {
            enabled: false,
            port: 9420,
            token: String::new(),
            sealed_only: false,
            trusted_cert: false,
            users: vec![],
            voice_upload_dir: String::new(),
            music_upload_dir: String::new(),
            ads_upload_dir: String::new(),
            other_upload_dir: String::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MeReply {
    pub username: String,
    pub is_admin: bool,
    pub playlists: Perm,
    pub songs: Perm,
    pub ads: Perm,
    #[serde(default)]
    pub live: bool,
    #[serde(default)]
    pub ai: bool,
    pub news: Perm,
    /// Seules playlists qu'il peut modifier ou supprimer ; vide : toutes.
    #[serde(default)]
    pub only: Vec<u64>,
    #[serde(default)]
    pub reads: Reads,
}

impl MeReply {
    /// Cette playlist est-elle parmi celles laissées à ce compte ?
    fn reaches(&self, id: u64) -> bool {
        self.only.is_empty() || self.only.contains(&id)
    }
}

/// Ajoute aux comptes limités à certaines playlists celles qu'ils viennent de créer : sans cela, ils ne pourraient plus y
/// toucher. Rend vrai si un compte a changé.
pub fn grant(users: &mut [RemoteUser], given: &[(String, u64)]) -> bool {
    let mut changed = false;
    for (name, id) in given {
        for u in users.iter_mut().filter(|u| u.username.trim() == name && !u.only.is_empty() && !u.only.contains(id)) {
            u.only.push(*id);
            changed = true;
        }
    }
    changed
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ChatMessage {
    pub id: u64,
    pub from: String,
    pub text: String,
    pub time: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ChatReply {
    pub messages: Vec<ChatMessage>,
    pub last_id: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ChatPost {
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct LiveItem {
    pub uid: u64,
    pub kind: String,
    pub title: String,
    pub artist: String,
    pub intro: f64,
    pub outro: f64,
    pub duration: f64,
    pub song_id: Option<u64>,
    pub time_label: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct LiveSnapshot {
    pub station: String,
    pub mode: String,
    pub paused: bool,
    pub live_talk: bool,
    pub current: Option<LiveItem>,
    pub current_pos: f64,
    pub current_len: f64,
    pub current_intro_left: f64,
    pub current_outro_left: f64,
    pub queue: Vec<LiveItem>,
    pub history: Vec<LiveItem>,
    pub server_ms: u64,
    #[serde(default)]
    pub current_playlist: String,
    #[serde(default)]
    pub next_playlist: String,
    #[serde(default)]
    pub next_ad: String,
    #[serde(default)]
    pub next_event: String,
    /// État des boutons, heure de départ (secondes du jour) de la première ligne, et niveau de sortie.
    pub automatic: bool,
    pub block: bool,
    pub skip_intro: bool,
    pub loop_intro: bool,
    pub ignore_mix_end: bool,
    pub refrain: bool,
    pub repeat: bool,
    pub next_at: i64,
    pub level: f32,
    /// Point Start de l'objet en cours : sa position dans le fichier est `current_start + current_pos`.
    pub current_start: f64,
    /// Time stretch en cours.
    #[serde(default)]
    pub stretch: Option<crate::stretch::Info>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PingReply {
    pub app: String,
    pub version: String,
    pub station: String,
    pub auth_required: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct RemoteStatus {
    pub station: String,
    pub mode: String,
    pub paused: bool,
    pub current_title: String,
    pub current_pos: f64,
    pub current_len: f64,
    pub queue_len: usize,
    pub encoders_active: usize,
    pub encoders_total: usize,
    /// Un encodeur ne joint pas son serveur, ou ne reçoit aucun son.
    #[serde(default)]
    pub encoders_bad: bool,
    pub logger_active: bool,
    pub alerts: Vec<String>,
    pub updated_at: String,
    /// La file est verrouillée (« Bloc »).
    #[serde(default)]
    pub block: bool,
    /// Messages d'une action pour l'animateur.
    #[serde(default)]
    pub notices: Vec<crate::command::Notice>,
    /// Time stretch en cours.
    #[serde(default)]
    pub stretch: Option<crate::stretch::Info>,
    /// Change quand la base change : RT Link relit alors son catalogue. 0 : pas encore connu.
    #[serde(default)]
    pub base_no: u64,
    /// Playlists en cours de modification, et par qui.
    #[serde(default)]
    pub locked: Option<Vec<(u64, String)>>,
}

/// L'antenne vue par l'application web, sans ouvrir le direct.
#[derive(Serialize)]
struct AirReply<'a> {
    #[serde(flatten)]
    snap: &'a LiveSnapshot,
    queue_len: usize,
    live_user: &'a Option<String>,
}

/// Fiche d'une chanson, avec de quoi en faire une ligne de playlist prête à jouer.
#[derive(Clone, Debug, Serialize)]
pub struct RemoteSong {
    pub id: u64,
    pub artist: String,
    pub title: String,
    pub album: String,
    pub category: String,
    pub genre: String,
    pub style: String,
    pub genre3: String,
    pub language: String,
    pub year: i32,
    pub bpm: f32,
    pub rating: u8,
    pub weight: u8,
    pub enabled: bool,
    pub hitlist: bool,
    pub last_play: i64,
    pub added: i64,
    pub comment: String,
    pub path: String,
    pub marks: Marks,
    pub fade_out: f64,
    pub lufs: Option<f32>,
    pub peak: Option<f32>,
    pub duration: f64,
    /// Durée du fichier entier.
    pub file_duration: f64,
    /// Ne passe qu'à certains mois, jours, heures ou dates.
    pub limited: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct RemoteJingle {
    pub id: u64,
    pub title: String,
    pub family: String,
    pub group: String,
    pub enabled: bool,
    pub comment: String,
    pub path: String,
    pub marks: Marks,
    pub fade_out: f64,
    pub volume: u8,
    pub lufs: Option<f32>,
    pub peak: Option<f32>,
    pub duration: f64,
    /// Durée du fichier entier.
    pub file_duration: f64,
    /// Ne passe qu'à certains mois, jours, heures ou dates.
    pub limited: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RemotePlaylistSummary {
    pub id: u64,
    pub title: String,
    pub kind: String,
    pub start_minute: u32,
    pub start_second: u32,
    pub start_date: String,
    pub end_date: String,
    pub days: Vec<bool>,
    pub nonstop: bool,
    pub item_count: usize,
    /// Durée estimée, modèles intégrés compris.
    pub duration: f64,
    pub rev: u64,
    pub updated_at: String,
    pub locked_by: Option<String>,
}

/// Élaborer le modèle `id` pour plusieurs journées.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BatchRequest {
    pub id: u64,
    #[serde(flatten)]
    pub ask: crate::batch::Batch,
}

/// Playlists créées, dans l'ordre des dates. `left` : créneaux sans titre correspondant.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BatchReply {
    pub ids: Vec<u64>,
    pub left: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LockRequest {
    pub id: u64,
    pub user: String,
    /// Poste qui demande : le même compte peut servir sur deux ordinateurs. Vide : version d'avant.
    #[serde(default)]
    pub post: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LockReply {
    pub ok: bool,
    pub id: u64,
    pub locked_by: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RemoteSequenceSummary {
    pub id: u64,
    pub title: String,
    pub comment: String,
    pub time: u32,
    pub enabled: bool,
    pub days: Vec<bool>,
    pub start_date: String,
    pub end_date: String,
    pub forced: bool,
    /// Durée et nombre de spots d'aujourd'hui, habillage compris.
    pub duration: f64,
    pub spots: usize,
    /// Contenu d'aujourd'hui : client (ou nature de l'habillage), titre, durée, et publicité ou non.
    pub content: Vec<(String, String, f64, bool)>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RemoteEventSummary {
    pub id: u64,
    pub name: String,
    pub comment: String,
    pub time: u32,
    pub hourly: bool,
    pub enabled: bool,
    pub action: String,
    pub days: Vec<bool>,
    pub date_from: String,
    pub date_to: String,
    pub mode: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct RemoteStreamSummary {
    pub id: u64,
    pub name: String,
    pub group: String,
    pub url: String,
    pub volume: u8,
    pub fade_out: f64,
    pub max_min: u32,
    pub stop_on: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Default)]
pub struct RemoteCatalog {
    pub songs: Vec<RemoteSong>,
    pub jingles: Vec<RemoteJingle>,
    pub playlists: Vec<RemotePlaylistSummary>,
    pub sequences: Vec<RemoteSequenceSummary>,
    pub events: Vec<RemoteEventSummary>,
    pub ext_streams: Vec<RemoteStreamSummary>,
    pub categories: Vec<String>,
    pub genres: Vec<String>,
    pub languages: Vec<String>,
    /// Enregistreurs programmés, visés par les actions : numéro et nom.
    pub recorders: Vec<(u64, String)>,
    /// Le reste de ce que les actions peuvent viser.
    pub act: crate::command::Lists,
    pub mix: MixRules,
    /// Réglages retenus des fonds sonores et superpositions, par nom de fichier.
    pub bed_presets: std::collections::BTreeMap<String, BedPreset>,
}

/// Réglages de mixage de RT One, pour que l'écoute à distance ressemble à l'antenne.
#[derive(Clone, Debug, Serialize, Default)]
pub struct MixRules {
    /// Absentes, et non vides, tant que le catalogue n'est pas prêt : RT Link garde alors les siennes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fade_curve: Option<FadeCurve>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duck_curve: Option<FadeCurve>,
    pub bg_volume: u8,
    pub bg_fade: f64,
    pub default_fade: f64,
    /// Rappelés dans la fiche d'une chanson.
    pub gen_rating_min: u8,
    pub gen_rating_max: u8,
    pub hit_rotation_days: u32,
    pub no_double_jingles: bool,
    /// Volume visé par la normalisation, si elle est en marche.
    pub lufs: Option<f32>,
}

impl<T: Serialize + serde::de::DeserializeOwned + Clone> SheetUpdate<T> {
    /// Ce que devient la fiche `cur`. Refusé si les mêmes champs ont été changés des deux côtés.
    fn onto(&self, cur: &T) -> Result<T, Refus> {
        let Some(old) = &self.old else { return Ok(self.sheet.clone()) };
        let (new, both) = crate::merge::merge(old, &self.sheet, cur);
        if both.is_empty() || self.force {
            return Ok(new);
        }
        let error = format!("Cette fiche a été changée ailleurs pendant que vous la modifiiez ({})", both.join(", "));
        Err((409, serde_json::json!({ "error": error, "both": both, "sheet": cur })))
    }
}

/// Fiche complète envoyée à distance. `rename` : le fichier prend le nom « Interprète - Titre ».
#[derive(Deserialize)]
struct SheetUpdate<T> {
    sheet: T,
    /// La fiche telle que le demandeur l'a ouverte. Absente : version d'avant, la fiche entière est remplacée.
    #[serde(default = "Option::default")]
    old: Option<T>,
    /// Garder ma version des champs changés des deux côtés.
    #[serde(default)]
    force: bool,
    #[serde(default)]
    rename: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UploadReply {
    pub ok: bool,
    pub filename: String,
    pub bytes: usize,
    /// Ligne de playlist prête à insérer : vrai chemin sur ce PC et points mesurés.
    pub item: PlaylistItem,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MarksUpdate {
    pub marks: Marks,
    #[serde(default)]
    pub fade_out: f64,
}

/// Ce qu'un compagnon demande sur la base de chansons ; le fil principal l'applique et répond par les fiches à jour.
pub enum LibOp {
    /// `replace` : cette fiche reçoit le nouveau fichier, au lieu d'en créer une.
    Add { song: Box<Song>, replace: Option<u64> },
    Edit { ids: Vec<u64>, set: serde_json::Map<String, serde_json::Value> },
    Delete(Vec<u64>),
    /// Fiches telles qu'elles sont maintenant, points de mix calculés compris.
    Look(Vec<u64>),
    /// Points de mix à prendre dans CueRT, comme « Récupérer CueRT ». La suite se lit dans `RemoteState::cue`.
    Cue(Vec<u64>),
}

/// Recherche CueRT de RT One : celle en cours, ou la dernière.
#[derive(Clone, Default, Serialize)]
pub struct CueRun {
    /// Un numéro par recherche, jamais repris, même après un redémarrage.
    pub run: u64,
    pub busy: bool,
    pub total: usize,
    pub done: usize,
    pub found: usize,
    /// Réponse pour la dernière chanson cherchée.
    pub message: String,
    /// Fiches changées, dans l'ordre.
    #[serde(skip)]
    pub ids: Vec<u64>,
}

#[derive(Serialize)]
struct CueReply {
    #[serde(flatten)]
    run: CueRun,
    /// Chansons qui ont déjà des points : rien n'est lancé sans `sure`.
    existing: usize,
    /// Fiches changées depuis `from`, et la valeur de `from` pour la suite.
    songs: Vec<Song>,
    next: usize,
}

#[derive(Serialize)]
struct CsvReply {
    count: usize,
    text: String,
}

pub struct LibAsk {
    pub op: LibOp,
    /// Vrai dès que le fil principal s'en occupe, ou que le demandeur y renonce : le premier des deux l'emporte.
    pub taken: Arc<AtomicBool>,
    pub done: std::sync::mpsc::Sender<Vec<Song>>,
}

/// Chansons trop proches d'un autre passage, pour la place `at` (sans place : à la fin) de cette playlist, ou
/// de la file à l'antenne. `replace` : la ligne qui s'y trouve va partir.
#[derive(Default, Deserialize)]
#[serde(default)]
pub struct RotationWant {
    pub playlist: Option<SavedPlaylist>,
    pub at: Option<usize>,
    pub replace: bool,
}

impl RotationWant {
    /// `start` : départ de la première ligne de la file.
    pub fn report(&self, db: &Database, start: i64) -> crate::clash::Report {
        match &self.playlist {
            Some(p) => crate::engine::report_list(db, &db.playlists, p, self.at, self.replace, crate::ntp::now().timestamp()),
            None => crate::engine::report_air(db, start, self.at, self.replace),
        }
    }
}

/// La même demande, pour le fil principal : lui seul a la file et les passages du moment.
pub struct RotationAsk {
    pub want: RotationWant,
    pub done: std::sync::mpsc::Sender<crate::clash::Report>,
}

/// Champs de « Modifier la sélection » : les seuls qu'une modification groupée touche.
const SET_KEYS: [&str; 18] =
    ["comment", "genre", "style", "genre3", "language", "rating", "weight", "hitlist", "hit_days", "enabled", "year", "bpm", "fade_out", "active_from", "expiration", "months", "days", "hours"];

/// La fiche avec ces champs changés. `None` : une valeur n'a pas de sens.
pub fn with_fields(s: &Song, set: &serde_json::Map<String, serde_json::Value>, hit_days: u32) -> Option<Song> {
    let mut v = serde_json::to_value(s).ok()?;
    for (k, x) in set {
        if !SET_KEYS.contains(&k.as_str()) {
            return None;
        }
        v[k] = x.clone();
    }
    let mut s: Song = serde_json::from_value(v).ok()?;
    (s.rating, s.weight, s.fade_out) = (s.rating.clamp(1, 10), s.weight.min(10), s.fade_out.max(0.0));
    if set.contains_key("hitlist") {
        if s.hitlist {
            s.hit_days = if s.hit_days > 0 { s.hit_days } else { hit_days.max(1) };
            s.hit_until = (crate::ntp::now().date_naive() + chrono::Duration::days(s.hit_days as i64)).format("%Y-%m-%d").to_string();
        } else {
            s.hit_until.clear();
        }
    }
    Some(s)
}

#[derive(Deserialize)]
struct SongsReq {
    ids: Vec<u64>,
    #[serde(default)]
    sure: bool,
    #[serde(default)]
    set: serde_json::Map<String, serde_json::Value>,
}

/// Durée d'expiration automatique d'un verrou léger (soft lock) d'édition de playlist.
const LOCK_TTL: Duration = Duration::from_secs(300);
/// Un compagnon qui n'a rien demandé depuis ce temps n'est plus là : RT One ne copie plus rien pour lui.
const CLIENT_TTL: Duration = Duration::from_secs(30);
/// Taille maximale d'un son envoyé (environ 25 minutes de WAV stéréo).
const MAX_UPLOAD: usize = 256 * 1024 * 1024;
const MAX_JSON: usize = 16 * 1024 * 1024;
const AUDIO_EXT: [&str; 6] = ["wav", "mp3", "flac", "ogg", "m4a", "aac"];

/// Ce que RT Link veut des recherches par IA.
pub enum AiOp {
    /// L'historique, sauf s'il a déjà cette version.
    List(u64),
    Look(u64),
    Wish(crate::ai_view::Wish),
}

/// La demande, pour le fil principal. Un refus porte son code HTTP.
pub struct AiAsk {
    pub op: AiOp,
    pub who: String,
    pub done: std::sync::mpsc::Sender<Result<serde_json::Value, (u16, String)>>,
}

#[derive(Default)]
pub struct RemoteState {
    pub token: String,
    /// Réglage du même nom.
    pub sealed_only: bool,
    pub users: Vec<RemoteUser>,
    pub status: RemoteStatus,
    pub catalog: Arc<RemoteCatalog>,
    pub voice_folder: String,
    pub upload_voice_folder: String,
    pub upload_music_folder: String,
    pub upload_ads_folder: String,
    pub upload_other_folder: String,
    /// Copie des playlists/modèles complets pour `GET /api/playlists/:id` et la vérification de `rev`.
    pub playlists: Vec<SavedPlaylist>,
    /// Chansons, jingles, passages et réglages, pour la pré-écoute et la génération.
    pub base: Arc<Database>,
    /// Playlists créées ou modifiées à distance, à intégrer par le fil principal de `App`.
    pub pending_playlists: Vec<SavedPlaylist>,
    /// Playlists supprimées à distance, idem.
    pub pending_deletes: Vec<u64>,
    /// Playlists créées par un compte limité à certaines : à ajouter aux siennes (voir `grant`).
    pub pending_grants: Vec<(String, u64)>,
    /// Points de mix de chansons / jingles modifiés à distance.
    pub pending_song_marks: Vec<(u64, Marks, f64)>,
    pub pending_jingle_marks: Vec<(u64, Marks, f64)>,
    /// Fiches complètes modifiées à distance.
    pub pending_songs: Vec<Song>,
    pub pending_jingles: Vec<Jingle>,
    /// Demandes sur la base de chansons, et ajouts déjà faits : un envoi répété n'ajoute rien deux fois.
    pub pending_lib: Vec<LibAsk>,
    pub pending_rotation: Vec<RotationAsk>,
    pub pending_ai: Vec<AiAsk>,
    pub pending_news: Vec<crate::news_link::NewsAsk>,
    /// Agendas et flashs vus par RT Link : leurs sons et leurs actions sont connus.
    pub news: Vec<crate::news::Bulletin>,
    pub lib_done: std::collections::HashMap<String, u64>,
    /// Réponses des dernières demandes, par leur clé : la réponse a pu se perdre en route, et la demande revenir.
    pub answered: std::collections::VecDeque<(String, serde_json::Value)>,
    pub cue: CueRun,
    /// Verrous légers par `playlist_id` -> `(utilisateur, instant)`.
    pub locks: std::collections::HashMap<u64, (String, std::time::Instant)>,
    /// Poste qui tient chacune de ces playlists.
    pub lock_posts: std::collections::HashMap<u64, String>,
    /// Playlist en cours de modification dans RT One, avec des changements pas encore sauvés.
    pub host_lock: Option<u64>,
    /// Dernière demande d'un compagnon identifié.
    pub last_seen: Option<std::time::Instant>,
    /// Une demande attend un catalogue à jour ; `sync_count` augmente à chaque mise à jour.
    pub want_sync: bool,
    pub sync_count: u64,
    /// Sons déjà vus dans une playlist ou à l'antenne : une ligne supprimée puis remise reste acceptée.
    pub seen_paths: std::collections::HashSet<String>,
    /// Augmente à chaque direct ouvert : une ancienne liaison qui se ferme ne coupe pas la nouvelle.
    pub live_session: u64,
    /// --- Prise d'antenne en direct (`/api/live`) ---
    pub live_mic: Arc<crate::live_mic::LiveMic>,
    pub live_talk: bool,
    pub live_user: Option<String>,
    /// Retard total mesuré par RT Link (réseau, réserve de RT One et retour casque), en ms.
    pub live_latency: Option<u32>,
    pub live_last_pkt: Option<std::time::Instant>,
    /// Dernière trame de la liaison du direct, quelle qu'elle soit.
    pub live_seen: Option<std::time::Instant>,
    pub pending_next: bool,
    /// Micro refermé, la fin de la voix se joue encore : depuis quand, et s'il faut passer au suivant après.
    pub live_end: Option<(std::time::Instant, bool)>,
    /// Chacune attend sa réponse : rien, ou pourquoi elle est refusée.
    pub pending_queue_ops: Vec<(QueueOp, std::sync::mpsc::Sender<Option<String>>)>,
    /// Actions enregistrées à lancer.
    pub pending_sets: Vec<u64>,
    pub want_live_feed: bool,
    pub live_feed: Option<crate::bus::Feed>,
    pub live_snapshot: LiveSnapshot,
    /// Dernière demande de `/api/air` : `live_snapshot` est tenu à jour tant qu'on le regarde.
    pub air_seen: Option<std::time::Instant>,
    /// La file à l'antenne, modifiable à distance.
    pub air: crate::air_link::AirState,
    /// --- Chat studio écrit entre RT One et RT Link ---
    pub chat: Vec<ChatMessage>,
    pub chat_next_id: u64,
    /// Le serveur est arrêté : les liaisons du direct encore ouvertes se ferment.
    pub closed: bool,
}

impl RemoteState {
    /// Ce compte vient de créer cette playlist : il pourra la modifier, dès maintenant et après un redémarrage.
    fn give(&mut self, me: &MeReply, id: u64) {
        let new = [(me.username.clone(), id)];
        if !me.only.is_empty() && grant(&mut self.users, &new) {
            self.pending_grants.extend(new);
        }
    }

    /// Ajoute un message dans le chat studio (200 derniers conservés).
    pub fn push_chat(&mut self, from: &str, text: &str) -> Option<ChatMessage> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        self.chat_next_id += 1;
        let msg = ChatMessage {
            id: self.chat_next_id,
            from: from.to_string(),
            text: text.chars().take(1000).collect(),
            time: crate::ntp::now().format("%H:%M").to_string(),
        };
        self.chat.push(msg.clone());
        if self.chat.len() > 200 {
            let drop_n = self.chat.len() - 200;
            self.chat.drain(0..drop_n);
        }
        Some(msg)
    }
    pub fn prune_locks(&mut self) {
        self.locks.retain(|_, (_, at)| at.elapsed() < LOCK_TTL);
    }

    pub fn active_lock(&mut self, id: u64) -> Option<String> {
        self.prune_locks();
        if self.host_lock == Some(id) {
            return Some("le studio (RT One)".into());
        }
        self.locks.get(&id).map(|(u, _)| u.clone())
    }

    /// Qui empêche ce compte, sur ce poste, de modifier la playlist.
    fn held_against(&mut self, id: u64, user: &str, post: &str) -> Option<String> {
        let holder = self.active_lock(id)?;
        if holder != user {
            return Some(holder);
        }
        let there = self.lock_posts.get(&id).is_some_and(|p| !p.is_empty() && !post.is_empty() && p != post);
        there.then(|| format!("{user} (sur un autre poste)"))
    }

    pub fn all_locks(&mut self) -> Vec<(u64, String)> {
        self.prune_locks();
        let mut ids: Vec<u64> = self.locks.keys().copied().chain(self.host_lock).collect();
        ids.sort_unstable();
        ids.dedup();
        ids.into_iter().filter_map(|id| Some((id, self.active_lock(id)?))).collect()
    }

    /// Ce qui a été répondu à cette demande, si elle est déjà venue.
    fn answer(&self, key: &str) -> Option<&serde_json::Value> {
        self.answered.iter().rev().find(|a| a.0 == key).map(|a| &a.1)
    }
    fn note_answer(&mut self, key: String, v: serde_json::Value) {
        self.answered.retain(|a| a.0 != key);
        self.answered.push_back((key, v));
        if self.answered.len() > 200 {
            self.answered.pop_front();
        }
    }

    /// Quelqu'un regarde-t-il l'antenne sans avoir ouvert le direct ?
    pub fn air_watched(&self) -> bool {
        self.air_seen.is_some_and(|t| t.elapsed() < Duration::from_secs(5))
    }

    /// Un compagnon est-il connecté en ce moment ?
    pub fn in_use(&self) -> bool {
        self.last_seen.is_some_and(|t| t.elapsed() < CLIENT_TTL)
    }
}

pub struct RemoteServer {
    stop: Arc<AtomicBool>,
    pub port: u16,
    pub state: Arc<Mutex<RemoteState>>,
    pub error: Option<String>,
}

impl Drop for RemoteServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Ok(mut s) = self.state.lock() {
            s.closed = true;
        }
    }
}

pub fn generate_token() -> String {
    // Le générateur du chiffrement : le jeton ne se devine pas.
    let abc = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let rng = rustls::crypto::ring::default_provider().secure_random;
    let mut out = String::new();
    while out.len() < 24 {
        let mut b = [0u8; 32];
        rng.fill(&mut b).expect("aléa du système");
        // 252 = 7 × 36 : au-delà, certaines lettres sortiraient plus souvent.
        out.extend(b.iter().filter(|x| **x < 252).map(|x| abc[(x % 36) as usize] as char));
    }
    out.truncate(24);
    out
}

/// Liaisons ouvertes en même temps (une page web chiffrée en prend deux).
const MAX_CLIENTS: usize = 200;
/// Et depuis une même adresse : une seule machine ne prend pas toutes les places.
const MAX_PER_IP: usize = 80;

/// Place d'une adresse, rendue à la fin de sa liaison.
struct Place(Option<(std::net::IpAddr, Arc<Mutex<std::collections::HashMap<std::net::IpAddr, usize>>>)>);

impl Drop for Place {
    fn drop(&mut self) {
        let Some((a, all)) = &self.0 else { return };
        let mut l = all.whole();
        if let Some(n) = l.get_mut(a) {
            *n -= 1;
            if *n == 0 {
                l.remove(a);
            }
        }
    }
}

/// Mots de passe refusés, par adresse : au bout de `TRIES` en `WINDOW`, elle attend.
const TRIES: usize = 10;
const WINDOW: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Guesses(std::collections::HashMap<std::net::IpAddr, Vec<std::time::Instant>>);

impl Guesses {
    fn blocked(&mut self, ip: std::net::IpAddr) -> bool {
        self.0.retain(|_, l| {
            l.retain(|t| t.elapsed() < WINDOW);
            !l.is_empty()
        });
        self.0.get(&ip).is_some_and(|l| l.len() >= TRIES)
    }
    fn failed(&mut self, ip: std::net::IpAddr) {
        self.0.entry(ip).or_default().push(std::time::Instant::now());
    }
}

fn guesses() -> &'static Mutex<Guesses> {
    static G: std::sync::OnceLock<Mutex<Guesses>> = std::sync::OnceLock::new();
    G.get_or_init(Default::default)
}

pub fn start_server(cfg: &RemoteCfg) -> RemoteServer {
    let state = Arc::new(Mutex::new(RemoteState {
        token: cfg.token.clone(),
        sealed_only: cfg.sealed_only,
        ..Default::default()
    }));
    let stop = Arc::new(AtomicBool::new(false));
    let addr = format!("0.0.0.0:{}", cfg.port);
    let listener = match TcpListener::bind(&addr) {
        Ok(l) => l,
        Err(e) => {
            crate::logger::log("ERROR", &format!("Serveur Remote ({addr}) : {e}"));
            return RemoteServer {
                stop,
                port: cfg.port,
                state,
                error: Some(tf!("Port {} indisponible : {e}", cfg.port)),
            };
        }
    };
    let _ = listener.set_nonblocking(true);
    crate::logger::log("INFO", &format!("Serveur Remote démarré sur {addr}"));
    let stop2 = stop.clone();
    let state2 = state.clone();
    let open = Arc::new(());
    let by_ip: Arc<Mutex<std::collections::HashMap<std::net::IpAddr, usize>>> = Default::default();
    clean_uploads();
    std::thread::spawn(move || {
        while !stop2.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, peer)) => {
                    // Chaque liaison a son fil : une rafale de connexions ne doit pas étouffer l'antenne.
                    if Arc::strong_count(&open) > MAX_CLIENTS {
                        continue;
                    }
                    // Ce PC lui-même n'est pas compté : une liaison chiffrée ou un relais passent par lui.
                    let ip = Some(peer.ip()).filter(|a| !a.is_loopback());
                    if let Some(a) = ip {
                        let mut l = by_ip.whole();
                        let n = l.entry(a).or_default();
                        if *n >= MAX_PER_IP {
                            continue;
                        }
                        *n += 1;
                    }
                    let place = Place(ip.map(|a| (a, by_ip.clone())));
                    let (st, open) = (state2.clone(), open.clone());
                    std::thread::spawn(move || {
                        let _place = place;
                        let end = stream.try_clone();
                        handle_client(stream, st);
                        if let Ok(e) = end {
                            let _ = e.shutdown(std::net::Shutdown::Write);
                        }
                        drop(open);
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(40));
                }
                Err(_) => {
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        }
    });
    RemoteServer {
        stop,
        port: cfg.port,
        state,
        error: None,
    }
}

pub fn build_catalog(db: &Database) -> RemoteCatalog {
    let today = crate::ntp::now().date_naive();
    let st = &db.settings;
    RemoteCatalog {
        recorders: db.scheduled_recordings.iter().map(|r| (r.id, r.name.clone())).collect(),
        act: crate::command_run::lists(db),
        mix: MixRules {
            fade_curve: Some(st.fade_curve),
            duck_curve: Some(st.duck_curve),
            bg_volume: st.bg_volume,
            bg_fade: st.bg_fade,
            default_fade: st.default_fade,
            gen_rating_min: st.gen_rating_min,
            gen_rating_max: st.gen_rating_max,
            hit_rotation_days: st.hit_rotation_days,
            no_double_jingles: st.no_double_jingles,
            lufs: st.normalize_enabled.then_some(st.normalize_lufs),
        },
        bed_presets: db.shared_points(true),
        songs: db
            .songs
            .iter()
            .map(|s| RemoteSong {
                id: s.id,
                artist: s.artist.clone(),
                title: s.title.clone(),
                album: s.album.clone(),
                category: s.category.clone(),
                genre: s.genre.clone(),
                style: s.style.clone(),
                genre3: s.genre3.clone(),
                language: s.language.clone(),
                year: s.year,
                bpm: if s.bpm.is_finite() { s.bpm } else { 0.0 },
                rating: s.rating,
                weight: s.weight,
                enabled: s.enabled,
                hitlist: s.hitlist,
                last_play: s.last_play,
                added: s.added,
                comment: s.comment.clone(),
                path: s.path.clone(),
                marks: s.marks.clone(),
                fade_out: s.fade_out,
                lufs: s.lufs.filter(|v| v.is_finite()),
                peak: s.peak.filter(|v| v.is_finite()),
                duration: (s.marks.end - s.marks.start).max(0.0),
                file_duration: s.duration,
                limited: s.limited(),
            })
            .collect(),
        jingles: db
            .jingles
            .iter()
            .map(|j| RemoteJingle {
                id: j.id,
                title: j.title.clone(),
                family: j.family.clone(),
                group: j.group.clone(),
                enabled: j.enabled,
                comment: j.comment.clone(),
                path: j.path.clone(),
                marks: j.marks.clone(),
                fade_out: j.fade_out,
                volume: j.volume,
                lufs: j.lufs.filter(|v| v.is_finite()),
                peak: j.peak.filter(|v| v.is_finite()),
                duration: (j.marks.end - j.marks.start).max(0.0),
                file_duration: j.duration,
                limited: j.limited(),
            })
            .collect(),
        playlists: db
            .playlists
            .iter()
            .map(|p| RemotePlaylistSummary {
                id: p.id,
                title: p.title.clone(),
                kind: match p.kind {
                    PlaylistKind::Scheduled => "scheduled".into(),
                    PlaylistKind::Template => "template".into(),
                    PlaylistKind::Archived => "archived".into(),
                    PlaylistKind::Trashed => "trashed".into(),
                },
                start_minute: p.start_minute,
                start_second: p.start_second,
                start_date: p.start_date.clone(),
                end_date: p.end_date.clone(),
                days: p.days.clone(),
                nonstop: p.nonstop,
                item_count: p.items.len(),
                duration: db.estimated_length(p),
                rev: p.rev,
                updated_at: p.updated_at.clone(),
                locked_by: None,
            })
            .collect(),
        sequences: db
            .sequences
            .iter()
            .map(|s| (s, db.sequence_content(s, today, s.time as usize / 3600)))
            .map(|(s, lines)| RemoteSequenceSummary {
                id: s.id,
                title: s.title.clone(),
                comment: s.comment.clone(),
                time: s.time,
                enabled: s.enabled,
                days: s.days.clone(),
                start_date: s.start_date.clone(),
                end_date: s.end_date.clone(),
                forced: s.forced,
                duration: db.sequence_duration_on(s, today),
                spots: crate::ads_content::totals(&lines).0,
                content: lines.into_iter().filter(|l| l.state == crate::ads_content::State::Airs).map(|l| (l.who, l.title, l.secs, l.part == crate::ads_content::Part::Ad)).collect(),
            })
            .collect(),
        events: db
            .events
            .iter()
            .map(|e| RemoteEventSummary {
                id: e.id,
                name: e.name.clone(),
                comment: e.comment.clone(),
                time: e.time,
                hourly: e.hourly,
                enabled: e.enabled,
                action: e.summary(),
                days: e.days.clone(),
                date_from: e.date_from.clone(),
                date_to: e.date_to.clone(),
                mode: if matches!(e.action, EventAction::Nothing | EventAction::Run(_)) { "—".into() } else { e.timing.label().to_string() },
            })
            .collect(),
        ext_streams: db
            .ext_streams
            .iter()
            .map(|s| RemoteStreamSummary {
                id: s.id,
                name: s.name.clone(),
                group: s.group.clone(),
                url: s.url.clone(),
                volume: s.volume,
                fade_out: s.fade_out,
                max_min: s.max_min,
                stop_on: s.stop_on.clone(),
            })
            .collect(),
        categories: db.settings.categories.clone(),
        genres: db.settings.genres.clone(),
        languages: db.settings.languages.clone(),
    }
}

/// Copie de la base réduite à ce que demandent la pré-écoute et la génération.
pub fn light_base(db: &Database) -> Database {
    Database {
        songs: db.songs.clone(),
        jingles: db.jingles.clone(),
        play_log: db.play_log.clone(),
        settings: db.settings.clone(),
        spots: db.spots.clone(),
        ext_streams: db.ext_streams.clone(),
        ..Default::default()
    }
}

/// Une chanson reçue sans son fichier ne passerait pas à l'antenne : la fiche de la base complète la ligne.
pub(crate) fn complete_songs(base: &Database, items: &mut [PlaylistItem]) {
    for it in items.iter_mut().filter(|i| i.kind == ItemKind::Song && i.path.trim().is_empty()) {
        if let Some(s) = it.song_id.and_then(|id| base.song(id)) {
            let mut full = PlaylistItem::from_song(s, it.uid);
            full.keep_actions(it);
            full.rule = it.rule.take();
            full.note = std::mem::take(&mut it.note);
            *it = full;
        }
    }
}

/// Donne un numéro propre à chaque ligne reçue qui n'en a pas, ou qui a celui d'une autre.
pub fn renumber(db: &mut Database, p: &mut SavedPlaylist) {
    for list in [&mut p.items, &mut p.template_items] {
        let mut seen = std::collections::HashSet::new();
        for it in list.iter_mut() {
            if it.uid == 0 || !seen.insert(it.uid) {
                it.uid = db.new_id();
                seen.insert(it.uid);
            }
        }
    }
}

type Shared = Arc<Mutex<RemoteState>>;
/// Refus : code HTTP et corps JSON.
type Refus = (u16, serde_json::Value);

fn refus(code: u16, msg: impl Into<String>) -> Refus {
    (code, serde_json::json!({ "error": msg.into() }))
}

/// `body` compressé, s'il est assez long pour que cela serve. Un catalogue de 11 Mo n'en fait plus qu'un ou deux.
fn zipped(body: &str) -> Option<Vec<u8>> {
    if body.len() < 4096 {
        return None;
    }
    let mut z = flate2::write::GzEncoder::new(Vec::with_capacity(body.len() / 6), flate2::Compression::fast());
    z.write_all(body.as_bytes()).ok()?;
    z.finish().ok()
}

fn write_json(stream: &mut TcpStream, code: u16, body: &str) {
    write_body(stream, code, body.as_bytes(), "");
}

/// `more` : en-têtes de plus, chacun avec sa fin de ligne.
fn write_body(stream: &mut TcpStream, code: u16, body: &[u8], more: &str) {
    let text = match code {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        429 => "Too Many Requests",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    };
    let resp = format!(
        "HTTP/1.1 {code} {text}\r\nContent-Type: application/json; charset=utf-8\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: Authorization, Content-Type\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\n{more}Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes()).and_then(|_| stream.write_all(body)).and_then(|_| stream.flush());
}

fn write_cors_preflight(stream: &mut TcpStream) {
    let resp = "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: Authorization, Content-Type\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Max-Age: 86400\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let _ = stream.write_all(resp.as_bytes()).and_then(|_| stream.flush());
}

fn constant_eq(a: &str, b: &str) -> bool {
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    // Le temps ne dépend que de ce qui a été envoyé : il ne dit rien sur la longueur du vrai mot de passe.
    let at = |i: usize| bb.get(i % bb.len().max(1)).copied().unwrap_or(0);
    let diff = ab.iter().enumerate().fold(0u8, |d, (i, x)| std::hint::black_box(d | (x ^ at(i))));
    (diff == 0) & (ab.len() == bb.len())
}

/// Valeur d'un paramètre d'adresse, caractères « %xx » décodés.
fn param(query: &str, name: &str) -> Option<String> {
    query.split('&').find_map(|kv| kv.split_once('=').filter(|(k, _)| *k == name).map(|(_, v)| decode(v)))
}

fn decode(raw: &str) -> String {
    let b = raw.as_bytes();
    let (mut out, mut i) = (Vec::with_capacity(b.len()), 0);
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| b.get(i + 1..i + 3)).flatten().and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(v) => {
                out.push(v);
                i += 3;
            }
            None => {
                out.push(if b[i] == b'+' { b' ' } else { b[i] });
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Qui demande : le jeton général (accès complet), ou un compte avec ses autorisations.
/// « User nom:mot de passe » porte les deux textes encodés comme dans une adresse, car un accent
/// ne passe pas dans un en-tête HTTP. « Bearer jeton » et « Bearer nom:mot de passe » restent acceptés.
fn who_is(auth: &str, s: &RemoteState) -> Option<MeReply> {
    let token = s.token.trim();
    let is_token = |p: &str| !token.is_empty() && constant_eq(p, token);
    let admin = |name: &str| MeReply {
        username: if name.is_empty() { "admin".into() } else { name.into() },
        is_admin: true,
        playlists: Perm::default(),
        songs: Perm::default(),
        ads: Perm::default(),
        live: true,
        ai: true,
        news: Perm::default(),
        only: vec![],
        reads: Reads::default(),
    };
    let (user, pass) = if let Some(v) = auth.strip_prefix("Session ") {
        session_of(v, s)?
    } else if let Some(v) = auth.strip_prefix("User ") {
        let (u, p) = v.trim().split_once(':')?;
        (decode(u), decode(p))
    } else {
        let v = auth.strip_prefix("Bearer ")?.trim();
        if is_token(v) {
            return Some(admin(""));
        }
        let (u, p) = v.split_once(':')?;
        (u.to_string(), p.to_string())
    };
    let (user, pass) = (user.trim(), pass.trim());
    let same = |a: &RemoteUser| !user.is_empty() && a.username.trim().to_lowercase() == user.to_lowercase();
    if let Some(a) = s.users.iter().find(|a| same(a) && !a.password.trim().is_empty() && constant_eq(pass, a.password.trim())) {
        return Some(MeReply { username: a.username.trim().into(), is_admin: false, playlists: a.playlists, songs: a.songs, ads: a.ads, live: a.live, ai: a.ai, news: a.news(), only: a.only.clone(), reads: a.reads });
    }
    // Le nom d'un compte ne sert pas avec le jeton : ses autorisations sembleraient ignorées.
    (is_token(pass) && !s.users.iter().any(same)).then(|| admin(user))
}

/// Durée d'une session de l'application web. Elle est prolongée à chaque ouverture.
const SESSION_DAYS: i64 = 30;

/// Signature d'une session : elle tient au nom, à la fin et au mot de passe. Le changer dans RT One la ferme.
fn session_sign(user: &str, end: i64, pass: &str) -> String {
    let tag = ring::hmac::sign(crate::web::session_key(), format!("{}\0{end}\0{}", user.trim().to_lowercase(), pass.trim()).as_bytes());
    tag.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// Ce que l'application web garde à la place du mot de passe, pour un compte déjà reconnu.
fn new_session(auth: &str, me: &MeReply, s: &RemoteState) -> Option<String> {
    let token = s.token.trim();
    // Le jeton général ouvre lui aussi une session, sous le nom choisi.
    let user = if me.is_admin { me.username.as_str() } else { me.username.trim() };
    let pass = if me.is_admin { token.to_string() } else { s.users.iter().find(|a| a.username.trim().eq_ignore_ascii_case(user) || a.username.trim().to_lowercase() == user.to_lowercase())?.password.clone() };
    if pass.trim().is_empty() || auth.is_empty() {
        return None;
    }
    let end = chrono::Utc::now().timestamp() + SESSION_DAYS * 86_400;
    Some(format!("Session {}:{end}:{}", crate::cuert::url_encode(user), session_sign(user, end, &pass)))
}

/// Le compte d'une session encore valable, et son mot de passe actuel.
fn session_of(v: &str, s: &RemoteState) -> Option<(String, String)> {
    let mut p = v.trim().splitn(3, ':');
    let (user, end, sign) = (decode(p.next()?), p.next()?.parse::<i64>().ok()?, p.next()?);
    if end < chrono::Utc::now().timestamp() {
        return None;
    }
    let known = s.users.iter().find(|a| a.username.trim().to_lowercase() == user.trim().to_lowercase());
    let pass = known.map_or(s.token.as_str(), |a| a.password.as_str()).trim();
    (!pass.is_empty() && constant_eq(sign, &session_sign(&user, end, pass))).then(|| (user, pass.to_string()))
}

/// Caractère invisible ou qui retourne le texte : il cacherait la vraie extension d'un fichier.
fn hidden(c: char) -> bool {
    c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

/// Le début du texte, sans dépasser `max` octets : Linux refuse un nom de plus de 255, et un kanji en prend trois.
fn at_most(s: &str, max: usize) -> &str {
    let mut n = s.len().min(max);
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    &s[..n]
}
const NAME_MAX: usize = 230;

/// Nom de fichier sans danger : ni dossier, ni caractère interdit par Windows. Les accents et le japonais restent.
fn sanitize_name(name: &str) -> String {
    let fine = |c: &char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ' ' | '\'' | '(' | ')') || (!c.is_ascii() && !hidden(*c));
    let out: String = name.chars().filter(fine).collect();
    let out = out.trim().trim_matches('.').trim();
    let (stem, ext) = out.rsplit_once('.').unwrap_or((out, ""));
    let stem: String = stem.trim().chars().take(90).collect();
    let stem = at_most(&stem, NAME_MAX).trim_end();
    // « CON », « NUL », « COM1 »... désignent des appareils sous Windows.
    let device = ["con", "prn", "aux", "nul"].contains(&stem.to_lowercase().as_str())
        || (stem.len() == 4 && ["com", "lpt"].iter().any(|d| stem.to_lowercase().starts_with(d)));
    if stem.is_empty() || device {
        format!("vt_{}.{ext}", crate::ntp::now().format("%Y%m%d_%H%M%S"))
    } else {
        format!("{stem}.{ext}")
    }
}

/// Nom d'une chanson envoyée : gardé tel quel, sauf ce qu'un nom de fichier interdit.
fn song_file_name(name: &str) -> String {
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
    let out: String = stem.chars().take(150).map(|c| if hidden(c) || "\\/:*?\"<>|".contains(c) { '-' } else { c }).collect();
    let out = at_most(out.trim().trim_matches('.').trim(), NAME_MAX).trim_end();
    // Un nom vide, ou celui d'un appareil : la règle des autres sons s'en occupe.
    if out.len() < 5 { sanitize_name(&format!("{out}.{ext}")) } else { format!("{out}.{ext}") }
}

/// Fait appliquer une demande par le fil principal, et tient à jour la copie d'ici avec sa réponse.
fn ask_library(state: &Shared, op: LibOp) -> Result<Vec<Song>, Refus> {
    let gone = if let LibOp::Delete(ids) = &op { ids.clone() } else { vec![] };
    let (tx, rx) = std::sync::mpsc::channel();
    let off = || refus(500, "État serveur indisponible");
    let taken = Arc::new(AtomicBool::new(false));
    state.lock().map_err(|_| off())?.pending_lib.push(LibAsk { op, taken: taken.clone(), done: tx });
    let songs = match rx.recv_timeout(Duration::from_secs(20)) {
        Ok(l) => l,
        Err(_) if !taken.swap(true, Ordering::AcqRel) => return Err(refus(503, "RT One est occupé : réessayez dans un instant")),
        Err(_) => rx.recv().map_err(|_| off())?,
    };
    let mut s = state.lock().map_err(|_| off())?;
    let base = Arc::make_mut(&mut s.base);
    base.songs.retain(|x| !gone.contains(&x.id));
    for n in &songs {
        match base.song_mut(n.id) {
            Some(dst) => *dst = n.clone(),
            None => base.songs.push(n.clone()),
        }
    }
    Ok(songs)
}

/// Son en cours de réception : rangé sur le disque à mesure qu'il arrive, jamais en entier en mémoire.
/// Effacé dès qu'il a été copié à sa place, ou si l'envoi est interrompu.
struct Upload(std::path::PathBuf);

impl Drop for Upload {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn upload_dir() -> std::path::PathBuf {
    data_dir().join("Reception")
}

/// Au démarrage du serveur : restes d'un envoi interrompu par une coupure de courant. Ceux de ce lancement-ci
/// peuvent être en cours (serveur redémarré sur un autre port) et restent.
fn clean_uploads() {
    let ours = format!("{}-", std::process::id());
    for e in std::fs::read_dir(upload_dir()).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.ends_with(".part") && !name.starts_with(&ours) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

impl Upload {
    fn receive(from: &mut impl Read, len: usize) -> std::io::Result<Upload> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        std::fs::create_dir_all(upload_dir())?;
        let up = Upload(upload_dir().join(format!("{}-{}.part", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))));
        let mut f = std::fs::File::create(&up.0)?;
        let n = std::io::copy(&mut from.take(len as u64), &mut f)?;
        f.flush()?;
        if n == len as u64 { Ok(up) } else { Err(std::io::ErrorKind::UnexpectedEof.into()) }
    }
    fn open(&self) -> std::io::Result<std::fs::File> {
        std::fs::File::open(&self.0)
    }
}

/// Crée un fichier neuf : un nom déjà pris reçoit un numéro, rien n'est jamais écrasé.
fn save_new(dir: &std::path::Path, name: &str, mut from: impl Read) -> std::io::Result<std::path::PathBuf> {
    std::fs::create_dir_all(dir)?;
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, "wav"));
    for n in 1..1000 {
        let path = dir.join(if n == 1 { name.to_string() } else { format!("{stem} ({n}).{ext}") });
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut f) => {
                if let Err(e) = std::io::copy(&mut from, &mut f).and_then(|_| f.flush()) {
                    drop(f);
                    let _ = std::fs::remove_file(&path);
                    return Err(e);
                }
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

/// Ligne de playlist pour un son reçu, avec les mêmes réglages que depuis RT One.
fn received_item(path: &std::path::Path, kind: ItemKind) -> Result<PlaylistItem, Refus> {
    let p = path.to_string_lossy().to_string();
    let Some(len) = crate::audio::quick_duration(&p).filter(|d| *d > 0.0) else {
        return Err(refus(400, "Fichier audio illisible par RT One"));
    };
    let mut it = PlaylistItem { kind, title: short_name(&p), marks: Marks { end: len, ..Default::default() }, ..Default::default() };
    if kind.is_voice() {
        let (start, end, _) = crate::recorder::voice_points(&p, len);
        it.marks = Marks { start, end, ..Default::default() };
        it.speech_end = end;
        it.fit = true;
        it.points = crate::automix::Points::Done;
    }
    it.path = p;
    Ok(it)
}

/// Demande au fil principal des copies à jour, et les attend un peu.
fn refresh(state: &Shared) {
    let Ok(before) = state.lock().map(|mut s| {
        s.want_sync = true;
        s.sync_count
    }) else {
        return;
    };
    for _ in 0..100 {
        std::thread::sleep(Duration::from_millis(30));
        if state.lock().map(|s| s.sync_count != before).unwrap_or(true) {
            return;
        }
    }
}

fn handle_client(stream: TcpStream, state: Shared) {
    // Sous Windows et macOS, la connexion hérite du mode non bloquant de l'écoute : sans cette ligne,
    // une demande qui n'est pas arrivée d'un seul coup serait abandonnée.
    if stream.set_nonblocking(false).is_err() {
        return;
    }
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));
    if crate::web::is_tls(&stream) {
        crate::web::tls(stream);
        return;
    }
    let Ok(copy) = stream.try_clone() else { return };
    let mut stream = stream;
    let mut reader = BufReader::new(copy);

    let (mut method, mut target, mut auth, mut range_hdr, mut ws_key, mut len) = (String::new(), String::new(), String::new(), String::new(), String::new(), 0usize);
    let (mut host, mut gzip) = (String::new(), false);
    {
        // Vingt secondes en tout, et non à chaque octet.
        let until = crate::web::Until { r: &mut reader, end: std::time::Instant::now() + Duration::from_secs(20) };
        let mut head = until.take(32 * 1024);
        let mut line = String::new();
        if head.read_line(&mut line).is_err() || line.is_empty() {
            return;
        }
        let mut parts = line.split_whitespace();
        method.push_str(parts.next().unwrap_or(""));
        target.push_str(parts.next().unwrap_or("/"));
        loop {
            line.clear();
            if head.read_line(&mut line).is_err() || !line.ends_with('\n') {
                return;
            }
            if line.trim().is_empty() {
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                match k.trim().to_ascii_lowercase().as_str() {
                    "authorization" => auth = v.trim().to_string(),
                    "host" => host = v.trim().to_string(),
                    "accept-encoding" => gzip = v.to_ascii_lowercase().contains("gzip"),
                    "range" => range_hdr = v.trim().to_string(),
                    "sec-websocket-key" => ws_key = v.trim().to_string(),
                    "content-length" => len = v.trim().parse().unwrap_or(0),
                    _ => {}
                }
            }
        }
    }
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));

    // Une liaison chiffrée arrive ici par l'intérieur de ce PC, comme un relais (Caddy, Tailscale) installé dessus.
    if state.lock().is_ok_and(|s| s.sealed_only) && !stream.peer_addr().is_ok_and(|a| a.ip().is_loopback()) {
        // Les lettres d'une adresse, et rien qui ajoute un en-tête.
        let ok = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-._~:/?#[]@!$&'()*+,;=%".contains(c));
        if method == "GET" && !path.starts_with("/api/") && ok(&host) && ok(&target) && target.starts_with('/') {
            let _ = stream.write_all(format!("HTTP/1.1 307 Temporary Redirect\r\nLocation: https://{host}{target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes());
        } else {
            write_json(&mut stream, 403, &refus(403, "RT One n'accepte que les liaisons chiffrées : l'adresse commence par https://").1.to_string());
        }
        return;
    }

    if method == "OPTIONS" {
        write_cors_preflight(&mut stream);
        return;
    }

    // L'application web : ses pages se lisent avant de se connecter.
    if method == "GET" && !path.starts_with("/api/") && crate::web::page(&mut stream, path) {
        return;
    }
    if method == "GET" && path == "/api/live/web" && !ws_key.is_empty() {
        let who = |auth: &str| state.lock().ok().and_then(|s| who_is(auth, &s)).map(|m| m.username.to_lowercase());
        crate::web::live(stream, reader, &ws_key, &who);
        return;
    }

    if method == "GET" && path == "/api/ping" {
        // Avant la connexion, ni le nom de la station ni la version : seulement que c'est bien RT One.
        let reply = PingReply { app: "RT One".into(), version: String::new(), station: String::new(), auth_required: true };
        write_json(&mut stream, 200, &serde_json::to_string(&reply).unwrap_or_default());
        return;
    }

    let from = crate::web::real_ip(&stream);
    if from.is_some_and(|ip| guesses().lock().is_ok_and(|mut g| g.blocked(ip))) {
        write_json(&mut stream, 429, &refus(429, "Trop de mots de passe refusés : attendez une minute").1.to_string());
        return;
    }
    let Some(me) = state.lock().ok().and_then(|s| who_is(&auth, &s)) else {
        if let (Some(ip), Ok(mut g), false) = (from, guesses().lock(), auth.is_empty()) {
            g.failed(ip);
            if g.blocked(ip) {
                crate::logger::log("WARN", &format!("Contrôle à distance : trop de mots de passe refusés depuis {ip}, bloqué une minute"));
            }
        }
        std::thread::sleep(Duration::from_millis(400));
        write_json(&mut stream, 401, &refus(401, "Nom d'utilisateur, mot de passe ou jeton refusé").1.to_string());
        return;
    };
    if method == "GET" && path == "/api/me" {
        write_json(&mut stream, 200, &serde_json::to_string(&me).unwrap_or_default());
        return;
    }
    if method == "GET" && path == "/api/session" {
        let session = state.lock().ok().and_then(|s| new_session(&auth, &me, &s));
        match session {
            Some(v) => write_json(&mut stream, 200, &serde_json::json!({ "session": v }).to_string()),
            None => write_json(&mut stream, 409, &refus(409, "Session impossible").1.to_string()),
        }
        return;
    }
    if let Ok(mut s) = state.lock() {
        s.last_seen = Some(std::time::Instant::now());
    }
    if method == "GET" && path == "/api/live" {
        if !me.live {
            write_json(&mut stream, 403, &refus(403, "Permission refusée : prise d'antenne en direct").1.to_string());
            return;
        }
        handle_live_ws(stream, state, me, auth, param(query, "v").is_some_and(|v| v == "2"), param(query, "son").is_some_and(|v| v == "2"));
        return;
    }

    let sound = method == "POST" && matches!(path, "/api/voicetracks" | "/api/library/add");
    let max = if sound { MAX_UPLOAD } else { MAX_JSON };
    if len > max {
        write_json(&mut stream, 413, &refus(413, format!("Envoi trop gros ({} Mo au maximum)", max / 1024 / 1024)).1.to_string());
        return;
    }
    let mut body = vec![];
    // Un son n'est reçu qu'une fois les droits vérifiés.
    if !sound && ((&mut reader).take(len as u64).read_to_end(&mut body).is_err() || body.len() != len) {
        return;
    }

    // Application stricte des permissions utilisateur côté serveur.
    let denied = match (method.as_str(), path) {
        (_, p) if p.starts_with("/api/ai/") && !me.ai => Some("Permission refusée : recherches par IA"),
        ("POST", "/api/playlists/lock") if !me.playlists.edit => Some("Permission refusée : édition des playlists"),
        ("POST", "/api/playlists/delete") if !me.playlists.delete => Some("Permission refusée : suppression des playlists"),
        ("POST", "/api/playlists/generate") if !(me.playlists.add || me.playlists.edit || me.live) => Some("Permission refusée : génération des playlists"),
        ("POST", "/api/playlists/batch") if !me.playlists.add => Some("Permission refusée : création de playlists"),
        ("POST", "/api/actions/run") if !me.live => Some("Permission refusée : actions à l'antenne"),
        ("POST", "/api/queue/action") if !me.live => Some("Permission refusée : modification de la file à l'antenne"),
        ("POST", "/api/voicetracks") if !(me.playlists.add || me.playlists.edit || me.songs.edit || me.live || me.news.add || me.news.edit) => Some("Permission refusée : envoi de voice tracks"),
        ("POST", "/api/library/add") if !me.songs.add && param(query, "replace").is_none() => Some("Permission refusée : ajout de chansons à la base"),
        ("POST", "/api/library/add") if !me.songs.edit && param(query, "replace").is_some() => Some("Permission refusée : modification des chansons"),
        ("POST", "/api/library/edit" | "/api/library/cuert") if !me.songs.edit => Some("Permission refusée : modification des chansons"),
        ("POST", "/api/library/delete") if !me.songs.delete => Some("Permission refusée : suppression des chansons de la base"),
        ("POST", p) if p.starts_with("/api/songs/") && !me.songs.edit => {
            Some("Permission refusée : modification des chansons")
        }
        ("POST", p) if p.starts_with("/api/jingles/") && !me.songs.edit => {
            Some("Permission refusée : modification des jingles")
        }
        ("POST", "/api/playlists") => {
            let is_new = serde_json::from_slice::<serde_json::Value>(&body)
                .ok()
                .and_then(|v| v.get("id").and_then(|x| x.as_u64()))
                .unwrap_or(0)
                == 0;
            if is_new && !me.playlists.add {
                Some("Permission refusée : création de playlists")
            } else if !is_new && !me.playlists.edit {
                Some("Permission refusée : modification de playlists")
            } else {
                None
            }
        }
        _ => None,
    };
    let denied = denied.or_else(|| me.reads.denies(path).then_some("Permission refusée : consultation de cette rubrique"));
    // Compte limité à certaines playlists. Une nouvelle (sans numéro) dépend seulement du droit d'en créer.
    let denied = denied.or_else(|| {
        let aimed = method == "POST" && matches!(path, "/api/playlists" | "/api/playlists/lock" | "/api/playlists/delete");
        let id = serde_json::from_slice::<serde_json::Value>(&body).ok().filter(|_| aimed)?["id"].as_u64().filter(|id| *id != 0)?;
        (!me.reaches(id)).then_some("Permission refusée : votre compte ne peut modifier que certaines playlists")
    });
    if let Some(msg) = denied {
        if sound {
            // Lu sans être gardé : sinon la liaison se coupe avant que le compagnon ne lise la réponse.
            let _ = std::io::copy(&mut (&mut reader).take(len as u64), &mut std::io::sink());
        }
        write_json(&mut stream, 403, &refus(403, msg).1.to_string());
        return;
    }

    if let ("GET", Some(id)) = (method.as_str(), path.strip_prefix("/api/audio/")) {
        match audio_file(&state, id, query, &me) {
            Ok((ct, file, total)) => send_file(&mut stream, ct, file, total, &range_hdr),
            Err((code, body)) => write_json(&mut stream, code, &body.to_string()),
        }
        return;
    }
    let mut upload = None;
    if sound {
        match Upload::receive(&mut reader, len) {
            Ok(u) => upload = Some(u),
            Err(e) => {
                crate::logger::log("ERROR", &format!("Réception d'un son envoyé à distance : {e}"));
                write_json(&mut stream, 500, &refus(500, format!("Écriture impossible : {e}")).1.to_string());
                return;
            }
        }
    }
    match answer(&method, path, query, &body, upload.as_ref(), len, &state, &me) {
        Ok(json) => match gzip.then(|| zipped(&json)).flatten() {
            Some(z) => write_body(&mut stream, 200, &z, "Content-Encoding: gzip\r\n"),
            None => write_json(&mut stream, 200, &json),
        },
        Err((code, body)) => write_json(&mut stream, code, &body.to_string()),
    }
}

fn parse_range(hdr: &str, total: usize) -> Option<(usize, usize)> {
    if total == 0 {
        return None;
    }
    let spec = hdr.trim().strip_prefix("bytes=")?;
    let (a, b) = spec.split_once('-')?;
    if a.is_empty() {
        let suffix: usize = b.trim().parse().ok()?;
        let start = total.saturating_sub(suffix);
        return Some((start, total - 1));
    }
    let start: usize = a.trim().parse().ok()?;
    if start >= total {
        return None;
    }
    let end = if b.trim().is_empty() {
        total - 1
    } else {
        b.trim().parse::<usize>().ok()?.min(total - 1)
    };
    (start <= end).then_some((start, end))
}

/// Envoie un fichier au fil de sa lecture : il n'est jamais gardé entier en mémoire, et l'écoute à
/// distance commence dès les premiers octets. `range` permet de reprendre un envoi coupé.
fn send_file(stream: &mut TcpStream, ct: &str, mut file: std::fs::File, total: usize, range: &str) {
    let part = parse_range(range, total);
    let (from, len) = part.map_or((0, total), |(a, b)| (a, b + 1 - a));
    let head = match part {
        Some((a, b)) => format!("HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {a}-{b}/{total}\r\n"),
        None => "HTTP/1.1 200 OK\r\n".to_string(),
    };
    let head = format!("{head}Content-Type: {ct}\r\nAccept-Ranges: bytes\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n");
    if from > 0 && std::io::Seek::seek(&mut file, std::io::SeekFrom::Start(from as u64)).is_err() {
        return;
    }
    if stream.write_all(head.as_bytes()).is_err() {
        return;
    }
    let (mut left, mut buf) = (len, vec![0u8; 64 * 1024]);
    while left > 0 {
        let want = left.min(buf.len());
        match file.read(&mut buf[..want]) {
            Ok(n) if n > 0 && stream.write_all(&buf[..n]).is_ok() => left -= n,
            _ => return,
        }
    }
    let _ = stream.flush();
}

const AUDIO_TYPES: [(&str, &str); 11] = [
    ("wav", "audio/wav"),
    ("mp3", "audio/mpeg"),
    ("ogg", "audio/ogg"),
    ("oga", "audio/ogg"),
    ("opus", "audio/ogg"),
    ("flac", "audio/flac"),
    ("m4a", "audio/mp4"),
    ("mp4", "audio/mp4"),
    ("aac", "audio/aac"),
    ("wma", "audio/x-ms-wma"),
    ("aif", "audio/aiff"),
];

/// Type d'un fichier son. `None` : pas un son, il ne s'envoie pas.
fn audio_type(path: &str) -> Option<&'static str> {
    let ext = std::path::Path::new(path).extension()?.to_string_lossy().to_lowercase();
    AUDIO_TYPES.iter().find(|(e, _)| *e == ext).map(|(_, t)| *t)
}

/// Vrai emplacement d'un son. Une base importée de MB Studio ne donne que le nom du fichier : comme
/// à l'antenne, il est cherché dans les dossiers musicaux.
fn locate(path: &str) -> Option<String> {
    locate_in(path.trim(), crate::files::lookup)
}

fn locate_in(path: &str, index: impl Fn(&str) -> crate::files::Lookup) -> Option<String> {
    use crate::files::Lookup;
    if path.is_empty() {
        return None;
    }
    if path.contains(['\\', '/']) && std::path::Path::new(path).is_file() {
        return Some(path.to_string());
    }
    match index(path) {
        Lookup::Found(p) => std::path::Path::new(&p).is_file().then_some(p),
        // L'index connaît tous les dossiers : les parcourir encore ralentirait le disque de l'antenne.
        Lookup::Absent => None,
        Lookup::Unknown => crate::audio::find_moved(path),
    }
}

/// « 12 » : chanson 12 ; « j12 » : jingle 12 ; « vt?name=... » : voice track du dossier dédié ;
/// « file?path=... » : son d'une playlist enregistrée, ou du dossier des voix.
fn audio_file(state: &Shared, id: &str, query: &str, me: &MeReply) -> Result<(&'static str, std::fs::File, usize), Refus> {
    let (base, allowed_dirs) = state
        .lock()
        .map(|s| (s.base.clone(), sound_dirs(&s, me)))
        .map_err(|_| refus(500, "État serveur indisponible"))?;
    let own = id == "vt" || id == "file";
    if !me.reads.songs && !own {
        return Err(refus(403, "Permission refusée : consultation de cette rubrique"));
    }
    let path = if id == "vt" {
        let name = sanitize_name(&param(query, "name").unwrap_or_default());
        allowed_dirs
            .iter()
            .map(|d| d.join(&name))
            .find(|p| p.is_file())
            .map(|p| p.to_string_lossy().to_string())
    } else if id == "file" {
        // Le chemin demandé doit déjà être connu de RT One : les autres fichiers du PC restent privés.
        param(query, "path").filter(|p| {
            let sent = std::path::Path::new(p.as_str());
            let in_upload = sent.file_name().is_some() && allowed_dirs.iter().any(|d| sent.parent() == Some(d.as_path()));
            in_upload || state.lock().is_ok_and(|s| s.air.paths.contains(p) || (me.reads.news && news_sounds(&s).any(|x| x == p)) || me.reads.playlists && s.playlists.iter().any(|l| l.items.iter().chain(&l.template_items).any(|i| i.path == *p)))
        })
    } else {
        match id.strip_prefix('j') {
            Some(j) => j.parse().ok().and_then(|n: u64| base.jingles.iter().find(|j| j.id == n)).map(|j| j.path.clone()),
            None => id.parse().ok().and_then(|n| base.song(n)).map(|s| s.path.clone()),
        }
    };
    let path = path.ok_or_else(|| refus(404, "Son inconnu de RT One"))?;
    let name = crate::files::name(&path);
    let ct = audio_type(&path).ok_or_else(|| refus(415, format!("« {name} » n'est pas un fichier audio")))?;
    let missing = || refus(404, format!("« {name} » est introuvable sur le PC de RT One : son dossier n'est pas dans les dossiers musicaux, ou le fichier a été déplacé"));
    let full = locate(&path).ok_or_else(missing)?;
    let file = std::fs::File::open(&full).map_err(|_| missing())?;
    let total = file.metadata().map_err(|_| missing())?.len() as usize;
    Ok((ct, file, total))
}

/// Dossier des voix, où arrivent aussi les fichiers envoyés à distance par défaut.
fn voices_dir(folder: &str) -> std::path::PathBuf {
    let folder = folder.trim();
    if folder.is_empty() { data_dir().join("VoiceTracks") } else { folder.into() }
}

/// Dossier de réception des fichiers envoyés depuis RT Link selon leur type.
fn upload_dir_for(s: &RemoteState, kind: ItemKind) -> std::path::PathBuf {
    let pick = |custom: &str, default: std::path::PathBuf| {
        let c = custom.trim();
        if c.is_empty() { default } else { c.into() }
    };
    match kind {
        ItemKind::VoiceTrack | ItemKind::VoiceIntro | ItemKind::VoiceOutro => {
            pick(&s.upload_voice_folder, voices_dir(&s.voice_folder))
        }
        ItemKind::Song => pick(&s.upload_music_folder, data_dir().join("Musiques")),
        ItemKind::Spot => pick(&s.upload_ads_folder, data_dir().join("Publicites")),
        _ => pick(&s.upload_other_folder, data_dir().join("Divers")),
    }
}

/// Nom du dossier où arrivent les envois d'un compte.
fn user_folder(user: &str) -> String {
    let name: String = user.chars().take(60).map(|c| if hidden(c) || "\\/:*?\"<>|".contains(c) { '-' } else { c }).collect();
    // Windows retire lui-même les points et les espaces de la fin.
    let name = at_most(name.trim().trim_matches('.').trim(), NAME_MAX).trim_end_matches(['.', ' ']).to_string();
    let first = name.split('.').next().unwrap_or_default().trim().to_lowercase();
    let device = ["con", "prn", "aux", "nul"].contains(&first.as_str())
        || first.strip_prefix("com").or(first.strip_prefix("lpt")).is_some_and(|n| n.chars().count() == 1 && n.chars().all(char::is_numeric));
    if name.is_empty() || device { format!("Compte {name}").trim_end().to_string() } else { name }
}

/// Où ce compte peut prendre un son reçu : son dossier d'abord, puis les autres. Seuls les sous-dossiers des comptes
/// comptent : un dossier de réception choisi au milieu d'une musicothèque n'ouvre pas tout le reste.
fn sound_dirs(s: &RemoteState, me: &MeReply) -> Vec<std::path::PathBuf> {
    let base = upload_dirs(s);
    let users = std::iter::once(me.username.as_str()).chain(s.users.iter().map(|u| u.username.trim()));
    let mut all: Vec<std::path::PathBuf> = users.flat_map(|u| base.iter().map(move |d| d.join(user_folder(u)))).collect();
    all.extend(base.iter().cloned());
    all
}

/// Tous les dossiers de réception autorisés (voix par défaut + 4 dossiers configurés).
fn upload_dirs(s: &RemoteState) -> Vec<std::path::PathBuf> {
    let mut dirs = vec![voices_dir(&s.voice_folder)];
    for d in [
        upload_dir_for(s, ItemKind::VoiceTrack),
        upload_dir_for(s, ItemKind::Song),
        upload_dir_for(s, ItemKind::Spot),
        upload_dir_for(s, ItemKind::File),
    ] {
        if !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    dirs
}

/// Fichier d'une fiche envoyée : celui qu'elle avait, ou un son que RT One a reçu. Aucun autre fichier du PC.
fn check_file(old: &str, new: &str, allowed: &[std::path::PathBuf]) -> Result<(), Refus> {
    let sent = std::path::Path::new(new);
    let received = || sent.is_file() && audio_type(new).is_some() && allowed.iter().any(|d| sent.parent() == Some(d.as_path()));
    if old == new || received() { Ok(()) } else { Err(refus(400, "Ce fichier n'est pas connu de RT One")) }
}

/// Une ligne reçue ne désigne qu'un son que RT One connaît : base, playlists, antenne, dossiers musicaux et de
/// réception. Sinon un compte distant pourrait se faire envoyer n'importe quel son du PC, ou lui faire ouvrir un
/// partage réseau étranger (« \\\\serveur\\... »), auquel Windows enverrait ses identifiants.
fn sound_known(s: &RemoteState, path: &str) -> bool {
    let p = path.trim();
    if p.is_empty() || !p.contains(['\\', '/', ':']) {
        // Un simple nom se cherche dans les dossiers musicaux.
        return true;
    }
    let b = &s.base;
    let same = |x: &str| x == path || x.trim() == p;
    if s.seen_paths.contains(path)
        || s.air.paths.iter().any(|x| same(x))
        || b.ext_streams.iter().any(|x| same(&x.url))
        || b.spots.iter().any(|x| same(&x.path))
        || b.jingles.iter().any(|x| same(&x.path))
        || b.songs.iter().any(|x| same(&x.path))
        || s.playlists.iter().flat_map(|l| l.items.iter().chain(&l.template_items)).any(|i| sounds_of(i).any(same))
        || news_sounds(s).any(same)
    {
        return true;
    }
    if p.contains("://") || p.split(['\\', '/']).any(|c| c == "..") {
        return false;
    }
    let Some(dir) = std::path::Path::new(p).parent() else { return false };
    let dir = dir.to_string_lossy();
    let mut dirs = b.settings.music_folders.clone();
    dirs.extend(upload_dirs(s).iter().map(|d| d.to_string_lossy().into_owned()));
    // `p` peut être lui-même un dossier (« Fichier aléatoire d'un dossier »).
    dirs.iter().any(|d| crate::files::covers(d, &dir) || crate::files::covers(d, p))
}

fn news_rows(s: &RemoteState) -> impl Iterator<Item = &PlaylistItem> {
    s.news.iter().flat_map(|b| b.pack.before.iter().chain(&b.pack.between).chain(&b.pack.after))
}

/// Sons des agendas et des flashs.
fn news_sounds(s: &RemoteState) -> impl Iterator<Item = &str> {
    s.news.iter().flat_map(|b| &b.stories).map(|x| x.path.as_str()).chain(news_rows(s).flat_map(sounds_of))
}

/// Tout ce qu'une ligne ferait jouer.
pub(crate) fn sounds_of(it: &PlaylistItem) -> impl Iterator<Item = &str> {
    use crate::command::Command;
    let beds = it.command.iter().chain(&it.on_start).chain(&it.on_end).filter_map(|c| match c.inner() {
        Command::Wait { bed, .. } => Some(bed.as_str()),
        // Son dossier. Le moteur refuse un fichier qui n'y serait pas.
        Command::RandomFile { folder, .. } => Some(folder.as_str()),
        Command::DatedFile { what, .. } => Some(crate::tags::root(&what.path)),
        _ => None,
    });
    let spares = it.command.iter().chain(&it.on_start).chain(&it.on_end).filter_map(|c| if let Command::DatedFile { what, .. } = c.inner() { Some(what.spare.as_str()) } else { None });
    let beds = beds.chain(spares);
    [it.path.as_str(), it.carpet.as_str()].into_iter().chain(beds).filter(|p| !p.is_empty())
}

/// Ce qu'une ligne reçue ne doit pas contenir : un son inconnu, ou une action que ce compte n'a pas le droit d'ajouter.
pub(crate) fn vet<'a>(s: &RemoteState, me: &MeReply, items: impl Iterator<Item = &'a PlaylistItem> + Clone) -> Result<(), String> {
    if let Some(p) = items.clone().flat_map(sounds_of).find(|p| !sound_known(s, p)) {
        return Err(format!("Ce fichier n'est pas connu de RT One : « {} »", short_name(p)));
    }
    let known = |c: &crate::command::Command| crate::command_run::has_command(s.playlists.iter().flat_map(|p| p.items.iter().chain(&p.template_items)).chain(news_rows(s)), c);
    match crate::command_run::refused_command(items, me.live, &known).filter(|_| !me.is_admin) {
        Some(c) => Err(format!("Votre compte n'a pas le droit d'ajouter l'action « {c} »")),
        None => Ok(()),
    }
}

/// Renomme le fichier d'une chanson en « Interprète - Titre », sans jamais en écraser un autre.
fn rename_file(s: &Song) -> Result<String, Refus> {
    let bad = |e: String| refus(409, format!("Le fichier n'a pas pu être renommé, rien n'a été enregistré : {e}"));
    if s.artist.trim().is_empty() || s.title.trim().is_empty() {
        return Err(bad("l'interprète et le titre doivent être remplis".into()));
    }
    let from = locate(&s.path).ok_or_else(|| bad("il est introuvable sur le PC de RT One".into()))?;
    let from = std::path::Path::new(&from);
    let ext = from.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default();
    // Ces signes sont interdits dans un nom de fichier.
    let name: String = format!("{} - {}", s.artist.trim(), s.title.trim()).chars().map(|c| if hidden(c) || "\\/:*?\"<>|".contains(c) { '-' } else { c }).collect();
    let to = from.with_file_name(format!("{}.{ext}", at_most(name.trim().trim_end_matches('.'), NAME_MAX).trim_end()));
    if to == from {
        return Ok(from.to_string_lossy().into());
    }
    // Un simple changement de majuscules désigne le même fichier.
    let same = to.to_string_lossy().to_lowercase() == from.to_string_lossy().to_lowercase();
    if to.exists() && !same {
        return Err(bad(format!("« {} » existe déjà", short_name(&to.to_string_lossy()))));
    }
    std::fs::rename(from, &to).map_err(|e| bad(e.to_string()))?;
    Ok(to.to_string_lossy().into())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct QueueActionReq {
    pub action: String,
    #[serde(default)]
    pub uid: u64,
    #[serde(default)]
    pub at: usize,
    #[serde(default)]
    pub items: Vec<PlaylistItem>,
}

/// Demande de modification de la file à l'antenne reçue depuis RT Link (`Direct`).
pub enum QueueOp {
    MoveTop(u64),
    Remove(u64),
    Insert(usize, Vec<PlaylistItem>),
}

/// Trame binaire bidirectionnelle `/api/live` sur le port unique `9420`.
/// Format : `[kind: u8][len: u32 LE][payload: len octets]`.
const LIVE_MIC_AUDIO: u8 = 1;
const LIVE_TALK_STATE: u8 = 2;
const LIVE_CMD_NEXT: u8 = 3;
const LIVE_PING: u8 = 4;
/// Voix micro compressée IMA ADPCM 24 kHz mono (~96 kbit/s, 8× plus léger que PCM 48 kHz).
const LIVE_MIC_ADPCM_24K: u8 = 5;
/// NEXT sans couper le micro (enchaîne le titre suivant tout en restant ON AIR).
const LIVE_CMD_NEXT_KEEP: u8 = 6;
/// Modification de la file, et boutons (`air_link.rs`), en JSON.
const LIVE_EDIT: u8 = 7;
const LIVE_CONTROL: u8 = 8;
/// La file complète, à chaque changement.
const LIVE_QUEUE: u8 = 14;
/// Le spectre de l'objet en cours, une fois par objet.
const LIVE_WAVE: u8 = 15;
/// L'accès au direct vient d'être retiré : le texte à afficher, puis la liaison se ferme.
const LIVE_KICKED: u8 = 16;
/// Voix/flux direct PCM 16 bits 48 kHz stéréo entrelacé (`[L, R, ...]`).
const LIVE_MIC_STEREO_AUDIO: u8 = 17;
const LIVE_MONITOR_AUDIO: u8 = 10;
const LIVE_PONG: u8 = 11;
const LIVE_STATUS: u8 = 12;
/// Retour Mix-Minus (N-1) compressé IMA ADPCM 24 kHz mono (~96 kbit/s).
const LIVE_MONITOR_ADPCM_24K: u8 = 13;
/// Le même en mieux : paquets de `back_sound.rs`.
const LIVE_MONITOR_CLEAN: u8 = 18;

pub const IMA_INDEX_TABLE: [i32; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];
pub const IMA_STEP_TABLE: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

/// Encode une trame PCM mono `i16` en IMA ADPCM auto-portant (en-tête 4 octets).
pub fn adpcm_encode(pcm: &[i16]) -> Vec<u8> {
    if pcm.is_empty() {
        return vec![];
    }
    let mut predictor = pcm[0] as i32;
    let mut index = 0i32;
    let mut out = Vec::with_capacity(4 + (pcm.len() + 1) / 2);
    out.extend_from_slice(&(predictor as i16).to_le_bytes());
    out.push(0);
    out.push(0);
    let mut high = false;
    let mut byte = 0u8;
    for &sample in &pcm[1..] {
        let step = IMA_STEP_TABLE[index as usize];
        let mut diff = sample as i32 - predictor;
        let mut nibble = 0u8;
        if diff < 0 {
            nibble = 8;
            diff = -diff;
        }
        let mut vpdiff = step >> 3;
        if diff >= step {
            nibble |= 4;
            diff -= step;
            vpdiff += step;
        }
        if diff >= step >> 1 {
            nibble |= 2;
            diff -= step >> 1;
            vpdiff += step >> 1;
        }
        if diff >= step >> 2 {
            nibble |= 1;
            vpdiff += step >> 2;
        }
        predictor = if nibble & 8 != 0 { predictor - vpdiff } else { predictor + vpdiff }.clamp(-32768, 32767);
        index = (index + IMA_INDEX_TABLE[nibble as usize]).clamp(0, 88);
        if !high {
            byte = nibble & 0x0F;
            high = true;
        } else {
            out.push(byte | ((nibble & 0x0F) << 4));
            high = false;
        }
    }
    if high {
        out.push(byte);
    }
    out
}

/// Décode une trame IMA ADPCM auto-portante en PCM mono `i16`.
pub fn adpcm_decode(data: &[u8]) -> Vec<i16> {
    if data.len() < 4 {
        return vec![];
    }
    let mut predictor = i16::from_le_bytes([data[0], data[1]]) as i32;
    let mut index = (data[2] as i32).clamp(0, 88);
    let mut out = Vec::with_capacity(1 + (data.len() - 4) * 2);
    out.push(predictor as i16);
    for &b in &data[4..] {
        for nibble in [b & 0x0F, (b >> 4) & 0x0F] {
            let step = IMA_STEP_TABLE[index as usize];
            let mut vpdiff = step >> 3;
            if nibble & 4 != 0 {
                vpdiff += step;
            }
            if nibble & 2 != 0 {
                vpdiff += step >> 1;
            }
            if nibble & 1 != 0 {
                vpdiff += step >> 2;
            }
            predictor = if nibble & 8 != 0 { predictor - vpdiff } else { predictor + vpdiff }.clamp(-32768, 32767);
            index = (index + IMA_INDEX_TABLE[nibble as usize]).clamp(0, 88);
            out.push(predictor as i16);
        }
    }
    out
}

fn write_frame(w: &mut TcpStream, kind: u8, payload: &[u8]) -> std::io::Result<()> {
    let mut head = [0u8; 5];
    head[0] = kind;
    head[1..5].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    w.write_all(&head)?;
    if !payload.is_empty() {
        w.write_all(payload)?;
    }
    w.flush()
}

/// Remplit `buf`. Une trame commencée est attendue jusqu'au bout : l'abandonner au milieu décalerait la suite.
fn read_whole(r: &mut TcpStream, buf: &mut [u8], started: bool) -> std::io::Result<()> {
    let (mut n, t) = (0, std::time::Instant::now());
    while n < buf.len() {
        match r.read(&mut buf[n..]) {
            Ok(0) => return Err(std::io::ErrorKind::UnexpectedEof.into()),
            Ok(k) => n += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) && (started || n > 0) => {
                if t.elapsed() > Duration::from_secs(15) {
                    return Err(std::io::ErrorKind::ConnectionAborted.into());
                }
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn read_frame(r: &mut TcpStream) -> std::io::Result<(u8, Vec<u8>)> {
    let mut head = [0u8; 5];
    read_whole(r, &mut head, false)?;
    let kind = head[0];
    let len = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
    if len > 2 * 1024 * 1024 {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "Trame trop grande"));
    }
    let mut buf = vec![0u8; len];
    read_whole(r, &mut buf, true)?;
    Ok((kind, buf))
}

/// Micro de RT Link ouvert ou fermé : noté au journal, avec ce qui est arrivé de la voix.
fn mic_note(mic: &crate::live_mic::LiveMic, on: bool, who: &str) {
    let (secs, holes) = mic.clear();
    if on {
        crate::logger::log("INFO", &format!("Direct RT Link : micro ouvert par {who}"));
    } else if secs > 0.0 {
        crate::logger::log("INFO", &format!("Direct RT Link : micro fermé ({secs:.1} s de voix reçues, {holes} coupures)"));
    }
}

/// Au plus tard, la musique revient (ou le suivant part) ce temps après la fermeture du micro.
const VOICE_END_MAX: Duration = Duration::from_millis(800);

/// La fin de la voix est passée à l'antenne : le micro se ferme, et le suivant part s'il est demandé.
/// Rend vrai s'il n'y a plus rien à attendre.
fn end_voice(s: &mut RemoteState, who: &str) -> bool {
    let Some((at, next)) = s.live_end else { return true };
    if !s.live_mic.ended() && at.elapsed() < VOICE_END_MAX {
        return false;
    }
    (s.live_end, s.live_talk) = (None, false);
    s.pending_next |= next;
    mic_note(&s.live_mic, false, who);
    true
}

/// Sans aucune trame pendant ce temps, la liaison du direct est morte.
const LIVE_DEAD: Duration = Duration::from_secs(6);

/// Paquets de 10 ms en attente au-delà desquels le retour saute au présent : la liaison est trop lente.
const BACK_LATE: usize = 20;

/// Envoie le retour casque jusqu'à la fin de la liaison.
fn send_back_sound(state: &Shared, writer: &Mutex<TcpStream>, done: &AtomicBool, clean: bool, mine: u64) {
    let mut feed: Option<crate::bus::Feed> = None;
    let mut enc = crate::back_sound::Encoder::default();
    while !done.load(Ordering::Relaxed) {
        let Some(f) = &feed else {
            feed = state.lock().ok().filter(|s| s.live_session == mine).and_then(|mut s| s.live_feed.take());
            if feed.is_none() {
                std::thread::sleep(Duration::from_millis(20));
            }
            continue;
        };
        let first = match f.rx.recv_timeout(Duration::from_millis(50)) {
            Ok(pcm) => pcm,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                // La source du son a changé dans RT One : un autre retour est demandé.
                feed = None;
                if let Ok(mut s) = state.lock() {
                    s.want_live_feed = true;
                }
                continue;
            }
        };
        let mut all = vec![first];
        all.extend(f.rx.try_iter());
        let late = if all.len() > BACK_LATE { all.len() - 3 } else { 0 };
        for pcm in all.drain(late..) {
            let (kind, bytes) = if clean {
                (LIVE_MONITOR_CLEAN, enc.packet(&pcm, f.ch, f.rate))
            } else {
                (LIVE_MONITOR_ADPCM_24K, old_back_sound(&pcm, f.ch))
            };
            if !bytes.is_empty() && writer.lock().map_or(true, |mut w| write_frame(&mut w, kind, &bytes).is_err()) {
                done.store(true, Ordering::Relaxed);
                return;
            }
        }
    }
}

/// Retour des anciens RT Link : mono, 48 kHz ramené à 24 kHz.
fn old_back_sound(pcm: &[i16], ch: u16) -> Vec<u8> {
    let ch = ch.max(1) as usize;
    let mono: Vec<i16> = pcm.chunks_exact(ch * 2).map(|f| (f.iter().map(|x| *x as i32).sum::<i32>() / (ch as i32 * 2)) as i16).collect();
    adpcm_encode(&mono)
}

/// `rows` : RT Link reçoit la file complète par `LIVE_QUEUE` ; un plus ancien garde la liste des titres.
/// `clean` : retour casque de `back_sound.rs` ; un RT Link plus ancien garde le sien.
/// `auth` est revérifié sans arrêt : retirer l'autorisation coupe le direct aussitôt.
fn handle_live_ws(mut stream: TcpStream, state: Shared, me: MeReply, auth: String, rows: bool, clean: bool) {
    let mine = {
        let Ok(mut s) = state.lock() else { return };
        if let Some(holder) = s.live_user.as_deref().filter(|h| *h != me.username) {
            let msg = format!("Antenne déjà prise en direct par {holder}");
            drop(s);
            write_json(&mut stream, 409, &refus(409, msg).1.to_string());
            return;
        }
        s.live_user = Some(me.username.clone());
        s.live_session += 1;
        s.live_latency = None;
        s.live_talk = false;
        s.live_last_pkt = Some(std::time::Instant::now());
        s.live_seen = s.live_last_pkt;
        s.want_live_feed = true;
        s.live_mic.forget();
        s.live_end = None;
        // Les numéros de modification repartent de zéro à chaque liaison.
        s.air = Default::default();
        s.live_session
    };
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let resp = "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: rt-live\r\nX-RT-Live: 2\r\n\r\n";
    if stream.write_all(resp.as_bytes()).and_then(|_| stream.flush()).is_err() {
        if let Ok(mut s) = state.lock() {
            if s.live_session == mine {
                (s.live_user, s.live_latency, s.live_talk) = (None, None, false);
            }
        }
        return;
    }
    crate::logger::log("INFO", &format!("Direct RT Link ouvert par {}", me.username));

    let Ok(w_stream) = stream.try_clone() else {
        if let Ok(mut s) = state.lock() {
            if s.live_session == mine {
                (s.live_user, s.live_latency, s.live_talk) = (None, None, false);
            }
        }
        return;
    };
    let writer = Arc::new(Mutex::new(w_stream));
    let done = Arc::new(AtomicBool::new(false));

    // Retour audio Mix-Minus (N-1), sur son propre fil : ni l'état ni la file ne doivent le retarder.
    let sound_thread = {
        let (state, writer, done) = (state.clone(), writer.clone(), done.clone());
        std::thread::spawn(move || send_back_sound(&state, &writer, &done, clean, mine))
    };

    // Fil descendant : statut live + watchdog anti-coupure.
    let state_tx = state.clone();
    let writer_tx = writer.clone();
    let done_tx = done.clone();
    let name = me.username.clone();
    let tx_thread = std::thread::spawn(move || {
        let mut last_status = std::time::Instant::now() - Duration::from_secs(1);
        let (mut sent_rev, mut sent_wave) = (0, 0);
        // Les droits du compte se relisent dix fois par seconde ; le reste, à chaque tour.
        let mut asked: Option<std::time::Instant> = None;
        while !done_tx.load(Ordering::Relaxed) {
            // Compte supprimé, mot de passe changé, « Prise d'antenne en direct » décochée, serveur arrêté.
            let out = state_tx.lock().ok().and_then(|mut s| {
                // Le même compte a repris l'antenne ailleurs : cette liaison ne touche plus à rien.
                if s.live_session != mine {
                    done_tx.store(true, Ordering::Relaxed);
                    return Some("Votre compte vient de prendre l'antenne sur un autre appareil.");
                }
                // RT Link donne un signe de vie chaque seconde : le réseau est coupé sans que rien ne l'ait dit. La place est
                // rendue tout de suite, un collègue peut reprendre l'antenne.
                if s.live_seen.is_some_and(|t| t.elapsed() > LIVE_DEAD) {
                    done_tx.store(true, Ordering::Relaxed);
                    if s.live_talk {
                        mic_note(&s.live_mic, false, &name);
                    }
                    (s.live_user, s.live_latency, s.live_talk, s.live_end) = (None, None, false, None);
                    crate::logger::log("WARN", &format!("Direct RT Link : plus de nouvelles de {name}, antenne libérée"));
                    return Some("");
                }
                let known = asked.is_some_and(|t| t.elapsed() < Duration::from_millis(100));
                let allowed = known || who_is(&auth, &s).is_some_and(|m| m.live);
                if allowed && !known {
                    asked = Some(std::time::Instant::now());
                }
                if allowed && !s.closed {
                    return None;
                }
                // Sous le verrou : plus rien de ce compte ne passe ensuite.
                done_tx.store(true, Ordering::Relaxed);
                (s.live_talk, s.pending_next, s.live_end) = (false, false, None);
                s.air.edits.clear();
                s.air.controls.clear();
                s.live_mic.clear();
                Some(if allowed { "" } else { "Votre droit de prendre l'antenne en direct vient d'être retiré dans RT One." })
            });
            if let Some(why) = out {
                if let Ok(mut w) = writer_tx.lock() {
                    if !why.is_empty() {
                        crate::logger::log("WARN", &format!("Direct RT Link coupé ({name}) : {why}"));
                        let _ = write_frame(&mut w, LIVE_KICKED, why.as_bytes());
                    }
                    let _ = w.shutdown(std::net::Shutdown::Write);
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
            // Statut live (titre, chronos, 10 prochains, 15 derniers) toutes les 120 ms.
            if last_status.elapsed() >= Duration::from_millis(120) {
                last_status = std::time::Instant::now();
                let snap = state_tx.lock().ok().map(|s| {
                    if !rows {
                        return s.live_snapshot.clone();
                    }
                    LiveSnapshot { queue: vec![], history: vec![], ..s.live_snapshot.clone() }
                });
                let snap = snap.and_then(|s| serde_json::to_vec(&s).ok());
                if let Some(bytes) = snap {
                    if let Ok(mut w) = writer_tx.lock() {
                        if write_frame(&mut w, LIVE_STATUS, &bytes).is_err() {
                            done_tx.store(true, Ordering::Relaxed);
                            break;
                        }
                    }
                }
            }
            // La file, seulement quand elle a changé.
            let list = state_tx.lock().ok().filter(|s| rows && s.air.rev != sent_rev).map(|s| (s.air.rev, s.air.frame.clone()));
            if let Some((rev, bytes)) = list {
                sent_rev = rev;
                if writer_tx.lock().map_or(true, |mut w| write_frame(&mut w, LIVE_QUEUE, &bytes).is_err()) {
                    done_tx.store(true, Ordering::Relaxed);
                    break;
                }
            }
            let wave = state_tx.lock().ok().filter(|s| rows && s.air.wave_rev != sent_wave).map(|s| (s.air.wave_rev, s.air.wave.clone()));
            if let Some((rev, bytes)) = wave {
                sent_wave = rev;
                if writer_tx.lock().map_or(true, |mut w| write_frame(&mut w, LIVE_WAVE, &bytes).is_err()) {
                    done_tx.store(true, Ordering::Relaxed);
                    break;
                }
            }
            if let Ok(mut s) = state_tx.lock() {
                if s.live_session != mine {
                    continue;
                }
                end_voice(&mut s, &name);
                // Watchdog : coupe automatiquement `live_talk` si plus de paquet depuis 1.5 s.
                if s.live_talk && s.live_last_pkt.is_some_and(|t| t.elapsed() > Duration::from_millis(1500)) {
                    (s.live_talk, s.live_end) = (false, None);
                    mic_note(&s.live_mic, false, &name);
                    crate::logger::log("WARN", "Direct RT Link : perte de signal micro (>1.5 s), musique remontée");
                }
            }
        }
    });

    // Fil montant (courant) : voix micro, bouton ON AIR, NEXT, PING/PONG.
    while !done.load(Ordering::Relaxed) {
        match read_frame(&mut stream) {
            Ok((kind, payload)) => {
                if matches!(kind, LIVE_EDIT | LIVE_CONTROL) {
                    // Presque toujours sans adresse à chercher ; la voix en cours n'attend pas plus que sa réserve.
                    crate::command_run::look_up(&payload, Duration::from_millis(700));
                }
                if let Ok(mut s) = state.lock() {
                    if done.load(Ordering::Relaxed) {
                        break;
                    }
                    // L'antenne est reprise ailleurs : l'autre fil dit pourquoi, puis ferme. Partir d'ici le ferait taire, et
                    // RT Link, croyant à une coupure, se reconnecterait en reprenant l'antenne.
                    if s.live_session != mine {
                        continue;
                    }
                    s.last_seen = Some(std::time::Instant::now());
                    s.live_seen = s.last_seen;
                    // La mesure du retard continue même quand le micro du téléphone s'est tu : elle ne compte pas.
                    if matches!(kind, LIVE_MIC_ADPCM_24K | LIVE_MIC_AUDIO | LIVE_MIC_STEREO_AUDIO | LIVE_TALK_STATE) {
                        s.live_last_pkt = Some(std::time::Instant::now());
                    }
                    match kind {
                        LIVE_MIC_ADPCM_24K => {
                            let mic = s.live_mic.clone();
                            let talking = s.live_talk;
                            drop(s);
                            if talking {
                                mic.push_24k(&adpcm_decode(&payload));
                            }
                        }
                        LIVE_MIC_AUDIO => {
                            let mic = s.live_mic.clone();
                            let talking = s.live_talk;
                            drop(s);
                            if talking {
                                mic.push_48k(payload.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])));
                            }
                        }
                        LIVE_MIC_STEREO_AUDIO => {
                            let mic = s.live_mic.clone();
                            let talking = s.live_talk;
                            drop(s);
                            if talking {
                                mic.push_48k_stereo(payload.chunks_exact(4).map(|c| [i16::from_le_bytes([c[0], c[1]]), i16::from_le_bytes([c[2], c[3]])]));
                            }
                        }
                        LIVE_TALK_STATE => {
                            let on = payload.first().copied().unwrap_or(0) != 0;
                            if on {
                                // Reprise avant la fin de la voix : le suivant demandé n'attend plus.
                                if let Some((_, next)) = s.live_end.take() {
                                    s.pending_next |= next;
                                } else if !s.live_talk {
                                    mic_note(&s.live_mic, true, &me.username);
                                }
                                s.live_mic.finish(false);
                                s.live_talk = true;
                            } else if s.live_talk && s.live_end.is_none() {
                                s.live_end = Some((std::time::Instant::now(), false));
                                s.live_mic.finish(true);
                            }
                        }
                        LIVE_CMD_NEXT => {
                            if s.live_talk {
                                let at = s.live_end.map_or_else(std::time::Instant::now, |e| e.0);
                                s.live_end = Some((at, true));
                                s.live_mic.finish(true);
                            } else {
                                s.pending_next = true;
                            }
                        }
                        LIVE_CMD_NEXT_KEEP => {
                            s.pending_next = true;
                        }
                        LIVE_EDIT => match serde_json::from_slice::<crate::air_link::AirEdit>(&payload) {
                            Ok(mut e) => {
                                // La ligne refusée est écartée seule : celle qui existait déjà reste comme elle était.
                                let base = std::mem::take(&mut e.base);
                                e.rows.retain_mut(|r| match r.item.as_ref().and_then(|i| vet(&s, &me, std::iter::once(i)).err()) {
                                    Some(why) => {
                                        s.air.say(why);
                                        r.item = None;
                                        base.contains(&r.uid)
                                    }
                                    None => true,
                                });
                                e.base = base;
                                s.air.edits.push(e);
                            }
                            Err(e) => {
                                crate::logger::log("ERROR", &format!("Modification de la file à distance illisible : {e}"));
                                // Répondu quand même, sans rien changer : RT Link attendrait cette réponse sans fin.
                                if let Some(seq) = serde_json::from_slice::<serde_json::Value>(&payload).ok().and_then(|v| v["seq"].as_u64()) {
                                    s.air.say("Modification refusée : RT One ne l'a pas comprise".into());
                                    s.air.refuse(seq as u32);
                                }
                            }
                        },
                        LIVE_CONTROL => {
                            if let Ok(c) = serde_json::from_slice::<crate::air_link::AirControl>(&payload) {
                                crate::logger::log("INFO", &format!("Direct RT Link : {} par {}", c.what, me.username));
                                match vet(&s, &me, c.items.iter()) {
                                    Ok(()) => s.air.controls.push(c),
                                    Err(why) => s.air.say(why),
                                }
                            }
                        }
                        LIVE_PING if payload.len() >= 8 => {
                            // Un RT Link plus ancien n'envoie que l'heure.
                            s.live_latency = payload.get(8..12).map(|b| u32::from_le_bytes(b.try_into().unwrap())).filter(|ms| *ms > 0);
                            let jitter_ms = s.live_mic.waiting_ms();
                            drop(s);
                            let mut pong = [0u8; 16];
                            pong[0..8].copy_from_slice(&payload[0..8]);
                            pong[8..12].copy_from_slice(&jitter_ms.to_le_bytes());
                            if let Ok(mut w) = writer.lock() {
                                let _ = write_frame(&mut w, LIVE_PONG, &pong);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => continue,
            Err(_) => break,
        }
    }

    done.store(true, Ordering::Relaxed);
    let _ = tx_thread.join();
    let _ = sound_thread.join();
    // Liaison fermée juste après la voix : sa fin passe quand même.
    while state.lock().is_ok_and(|mut s| s.live_session == mine && !end_voice(&mut s, &me.username)) {
        std::thread::sleep(Duration::from_millis(10));
    }
    if let Some(mut s) = state.lock().ok().filter(|s| s.live_session == mine) {
        s.live_talk = false;
        s.live_user = None;
        s.live_latency = None;
        s.live_feed = None;
        s.live_mic.clear();
    }
    crate::logger::log("INFO", &format!("Direct RT Link fermé ({})", me.username));
    // Ce qui arrive encore est jeté : fermer sans le lire ferait perdre à RT Link la raison de la coupure.
    let (mut junk, until) = ([0u8; 4096], std::time::Instant::now() + Duration::from_secs(2));
    while std::time::Instant::now() < until && matches!(stream.read(&mut junk), Ok(n) if n > 0) {}
}

fn json<T: Serialize>(v: &T) -> Result<String, Refus> {
    serde_json::to_string(v).map_err(|e| refus(500, e.to_string()))
}

#[allow(clippy::too_many_arguments)]
fn answer(method: &str, path: &str, query: &str, body: &[u8], upload: Option<&Upload>, len: usize, state: &Shared, me: &MeReply) -> Result<String, Refus> {
    // Un compte agit toujours sous son nom : se dire quelqu'un d'autre ouvrirait une playlist réservée.
    let name_of = |said: &str| if me.is_admin && !said.trim().is_empty() { said.trim().to_string() } else { me.username.clone() };
    let lock = || state.lock().map_err(|_| refus(500, "État serveur indisponible"));
    let read_playlist = || serde_json::from_slice::<SavedPlaylist>(body).map_err(|e| refus(400, format!("Playlist invalide : {e}")));
    let read_lock = || serde_json::from_slice::<LockRequest>(body).map_err(|_| refus(400, "Demande invalide"));
    let held = |holder: &str| (409, serde_json::json!({ "error": format!("Playlist en cours de modification par {holder}"), "locked_by": holder }));
    if method == "POST" {
        // Avant tout verrou : chercher une adresse peut prendre du temps.
        crate::command_run::look_up(body, Duration::from_secs(3));
    }
    match (method, path) {
        // Avec les droits du compte et le dernier message du tchat : une seule question toutes les deux secondes.
        ("GET", "/api/status") => {
            let (st, chat) = {
                let s = lock()?;
                (s.status.clone(), s.chat_next_id)
            };
            let mut v = serde_json::to_value(&st).map_err(|e| refus(500, e.to_string()))?;
            (v["me"], v["chat_last"]) = (serde_json::json!(me), chat.into());
            json(&v)
        }
        ("GET", "/api/air") => {
            let old = {
                let mut s = lock()?;
                let watched = s.air_watched() || s.live_user.is_some();
                s.air_seen = Some(std::time::Instant::now());
                (!watched).then_some(s.live_snapshot.server_ms)
            };
            // Personne ne regardait : la copie date peut-être d'hier.
            for _ in 0..40 {
                if old.is_none() || lock()?.live_snapshot.server_ms != old.unwrap_or(0) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            let s = lock()?;
            json(&AirReply { snap: &s.live_snapshot, queue_len: s.status.queue_len, live_user: &s.live_user })
        }
        ("GET", "/api/catalog") => {
            refresh(state);
            let (cat, locks) = {
                let mut s = lock()?;
                let ids: Vec<u64> = s.catalog.playlists.iter().map(|p| p.id).collect();
                let locks: Vec<Option<String>> = ids.into_iter().map(|id| s.active_lock(id)).collect();
                (s.catalog.clone(), locks)
            };
            // Le verrou est rendu avant d'écrire ce long texte : l'antenne ne l'attend pas.
            let mut v = serde_json::to_value(&*cat).map_err(|e| refus(500, e.to_string()))?;
            // Rubriques fermées à ce compte : leurs listes arrivent vides.
            for key in [("songs", me.reads.songs), ("jingles", me.reads.songs), ("bed_presets", me.reads.songs), ("playlists", me.reads.playlists), ("sequences", me.reads.ads)].iter().filter(|x| !x.1).map(|x| x.0) {
                v[key] = if key == "bed_presets" { serde_json::json!({}) } else { serde_json::json!([]) };
            }
            if !me.reads.news {
                v["act"]["news"] = serde_json::json!([]);
            }
            // Rien n'a changé depuis la dernière lecture : la liste, longue, ne repart pas.
            let no = format!("{:x}", crate::model::sum(&v));
            if param(query, "known").is_some_and(|k| k == no) {
                return json(&serde_json::json!({ "same": true, "no": no }));
            }
            v["no"] = no.into();
            for (p, l) in v["playlists"].as_array_mut().into_iter().flatten().zip(locks) {
                p["locked_by"] = serde_json::json!(l);
            }
            json(&v)
        }
        ("POST", "/api/queue/action") => {
            let mut req: QueueActionReq = serde_json::from_slice(body).map_err(|e| refus(400, format!("Demande invalide : {e}")))?;
            let mut s = lock()?;
            if s.status.block {
                return Err(refus(409, "La playlist est verrouillée (« Bloc ») : rien n'a été changé"));
            }
            let base = s.base.clone();
            let op = match req.action.as_str() {
                "move_top" => QueueOp::MoveTop(req.uid),
                "remove" => QueueOp::Remove(req.uid),
                "insert" => {
                    vet(&s, me, req.items.iter()).map_err(|e| refus(403, e))?;
                    complete_songs(&base, &mut req.items);
                    QueueOp::Insert(req.at, req.items)
                }
                other => return Err(refus(400, format!("Action inconnue : {other}"))),
            };
            let (tx, rx) = std::sync::mpsc::channel();
            s.pending_queue_ops.push((op, tx));
            drop(s);
            // Le résultat réel : une publicité protégée, par exemple, reste dans la file.
            if let Ok(Some(why)) = rx.recv_timeout(Duration::from_secs(3)) {
                return Err(refus(409, why));
            }
            crate::logger::log("INFO", &format!("File à l'antenne modifiée à distance ({}) par {}", req.action, me.username));
            json(&serde_json::json!({ "ok": true }))
        }
        ("POST", "/api/actions/run") => {
            let id = serde_json::from_slice::<serde_json::Value>(body).ok().and_then(|v| v["id"].as_u64()).ok_or_else(|| refus(400, "Demande invalide"))?;
            refresh(state);
            let mut s = lock()?;
            let Some(name) = s.catalog.act.sets.iter().find(|x| x.0 == id).map(|x| x.1.clone()) else {
                return Err(refus(404, "Cette action n'existe plus dans RT One"));
            };
            s.pending_sets.push(id);
            drop(s);
            crate::logger::log("INFO", &format!("Action « {name} » lancée à distance par {}", me.username));
            json(&serde_json::json!({ "ok": true }))
        }
        ("POST", "/api/playlists/lock") => {
            let req = read_lock()?;
            let user = name_of(&req.user);
            let mut s = lock()?;
            if let Some(holder) = s.held_against(req.id, &user, &req.post) {
                return Err(held(&holder));
            }
            s.locks.insert(req.id, (user.clone(), std::time::Instant::now()));
            s.lock_posts.insert(req.id, req.post);
            json(&LockReply { ok: true, id: req.id, locked_by: Some(user) })
        }
        ("POST", "/api/playlists/unlock") => {
            let req = read_lock()?;
            let mut s = lock()?;
            let user = name_of(&req.user);
            if s.locks.get(&req.id).is_some_and(|(u, _)| *u == user) && s.held_against(req.id, &user, &req.post).is_none() {
                s.locks.remove(&req.id);
                s.lock_posts.remove(&req.id);
            }
            json(&LockReply { ok: true, id: req.id, locked_by: None })
        }
        ("POST", "/api/playlists/delete") => {
            let req = read_lock()?;
            let user = name_of(&req.user);
            let mut s = lock()?;
            if let Some(holder) = s.held_against(req.id, &user, &req.post) {
                return Err(held(&holder));
            }
            let Some(at) = s.playlists.iter().position(|p| p.id == req.id) else {
                return Err(refus(404, "Playlist introuvable"));
            };
            let gone = s.playlists.remove(at);
            s.pending_playlists.retain(|p| p.id != req.id);
            s.pending_deletes.push(req.id);
            s.locks.remove(&req.id);
            s.lock_posts.remove(&req.id);
            crate::logger::log("INFO", &format!("Playlist « {} » supprimée à distance par {user}", gone.title));
            json(&LockReply { ok: true, id: req.id, locked_by: None })
        }
        ("POST", "/api/playlists") => {
            let mut incoming = read_playlist()?;
            let user = name_of(&param(query, "user").unwrap_or_default());
            let key = param(query, "key").filter(|k| !k.is_empty()).map(|k| format!("{}/{k}", me.username));
            let mut s = lock()?;
            // Cette sauvegarde est déjà arrivée une fois, et sa réponse s'est perdue : elle continue la même playlist.
            if let Some(v) = key.as_ref().and_then(|k| s.answer(k)) {
                let (id, rev) = (v["id"].as_u64().unwrap_or(0), v["rev"].as_u64().unwrap_or(0));
                if let Some(cur) = s.playlists.iter().find(|p| p.id == id).cloned() {
                    (incoming.id, incoming.rev) = (id, rev as _);
                    // Il a pu la créer sans avoir le droit de la modifier : la même sauvegarde est confirmée, une autre refusée.
                    if !(me.playlists.edit && me.reaches(id)) {
                        let base = s.base.clone();
                        complete_songs(&base, &mut incoming.items);
                        complete_songs(&base, &mut incoming.template_items);
                        (incoming.rev, incoming.updated_at, incoming.last_fired) = (cur.rev, cur.updated_at.clone(), cur.last_fired.clone());
                        if serde_json::to_value(&incoming).ok() == serde_json::to_value(&cur).ok() {
                            return json(&cur);
                        }
                        return Err(refus(403, "Permission refusée : modification de playlists"));
                    }
                }
            }
            if incoming.id == 0 {
                // L'heure en millisecondes : jamais le numéro que RT One donnerait au même moment.
                let mut id = crate::ntp::now().timestamp_millis().max(1) as u64;
                while s.playlists.iter().any(|p| p.id == id) {
                    id += 1;
                }
                incoming.id = id;
                incoming.rev = 1;
            } else {
                if let Some(holder) = s.held_against(incoming.id, &user, &param(query, "post").unwrap_or_default()) {
                    return Err(held(&holder));
                }
                let Some(cur) = s.playlists.iter().find(|p| p.id == incoming.id) else {
                    return Err((409, serde_json::json!({ "error": "Cette playlist a été supprimée dans RT One", "deleted": true })));
                };
                if incoming.kind == PlaylistKind::Trashed && cur.kind != PlaylistKind::Trashed && !me.playlists.delete {
                    return Err(refus(403, "Permission refusée : suppression des playlists"));
                }
                if incoming.rev != cur.rev {
                    return Err((
                        409,
                        serde_json::json!({ "error": "Cette playlist a été modifiée dans RT One entre-temps", "current_rev": cur.rev }),
                    ));
                }
                incoming.rev = cur.rev.saturating_add(1);
                incoming.last_fired = cur.last_fired.clone();
            }
            vet(&s, me, incoming.items.iter().chain(&incoming.template_items)).map_err(|e| refus(403, e))?;
            // Ce qui était dans l'ancienne version peut y revenir (Annuler, dans RT Link).
            let was: Vec<String> = s.playlists.iter().filter(|p| p.id == incoming.id).flat_map(|p| p.items.iter().chain(&p.template_items)).flat_map(sounds_of).map(str::to_string).collect();
            s.seen_paths.extend(was);
            incoming.updated_at = crate::ntp::now().format("%Y-%m-%d %H:%M:%S").to_string();
            let base = s.base.clone();
            complete_songs(&base, &mut incoming.items);
            complete_songs(&base, &mut incoming.template_items);
            match s.playlists.iter_mut().find(|p| p.id == incoming.id) {
                Some(dst) => *dst = incoming.clone(),
                None => {
                    s.playlists.push(incoming.clone());
                    s.give(me, incoming.id);
                }
            }
            s.pending_playlists.push(incoming.clone());
            if let Some(k) = key {
                s.note_answer(k, serde_json::json!({ "id": incoming.id, "rev": incoming.rev }));
            }
            drop(s);
            crate::logger::log("INFO", &format!("Playlist « {} » reçue à distance de {user} (rév. {})", incoming.title, incoming.rev));
            json(&incoming)
        }
        ("POST", "/api/playlists/batch") => {
            let req: BatchRequest = serde_json::from_slice(body).map_err(|e| refus(400, format!("Demande invalide : {e}")))?;
            refresh(state);
            let (base, playlists) = {
                let s = lock()?;
                (s.base.clone(), s.playlists.clone())
            };
            let Some(model) = playlists.iter().find(|p| p.id == req.id && p.kind == PlaylistKind::Template) else {
                return Err(refus(404, "Modèle introuvable dans RT One"));
            };
            let now = crate::ntp::now().timestamp();
            match req.ask.dates(now).len() {
                0 => return Err(refus(400, "Aucun jour à venir ne correspond à ces dates et à ces jours")),
                n if n > crate::batch::MAX => return Err(refus(400, format!("{} playlists au maximum à la fois : réduisez la période", crate::batch::MAX))),
                _ => {}
            }
            let mut made = crate::batch::build(&base, &playlists, model, &req.ask, now, &Default::default());
            let mut s = lock()?;
            let mut id = crate::ntp::now().timestamp_millis().max(1) as u64;
            for p in &mut made {
                while s.playlists.iter().any(|q| q.id == id) {
                    id += 1;
                }
                p.id = id;
                s.playlists.push(p.clone());
                s.pending_playlists.push(p.clone());
                s.give(me, id);
            }
            drop(s);
            crate::logger::log("INFO", &format!("Modèle « {} » élaboré à distance pour {} jour(s) par {}", model.title, made.len(), me.username));
            json(&BatchReply { ids: made.iter().map(|p| p.id).collect(), left: crate::batch::left(&made) })
        }
        ("POST", "/api/playlists/generate") => {
            let mut pl = read_playlist()?;
            refresh(state);
            let (base, playlists) = {
                let s = lock()?;
                (s.base.clone(), s.playlists.clone())
            };
            // Comme « Élaborer » dans RT One : les créneaux d'origine restent, pour « Rétablir modèle ».
            if pl.template_items.is_empty() {
                pl.template_items = pl.items.clone();
            }
            let (at, played) = crate::engine::plays_around(&base, &playlists, &pl, crate::ntp::now().timestamp());
            let items = std::mem::take(&mut pl.items);
            let mut rng = Rng::seeded();
            pl.items = crate::engine::resolve_items(&base, &mut rng, items, at, played, pl.ignore_distance);
            json(&pl)
        }
        ("POST", "/api/rotation") => {
            let want: RotationWant = serde_json::from_slice(body).map_err(|e| refus(400, format!("Demande invalide : {e}")))?;
            let (tx, rx) = std::sync::mpsc::channel();
            lock()?.pending_rotation.push(RotationAsk { want, done: tx });
            json(&rx.recv_timeout(Duration::from_secs(10)).map_err(|_| refus(503, "RT One est occupé : réessayez dans un instant"))?)
        }
        ("POST", p) if p.starts_with("/api/songs/") && p.ends_with("/marks") => {
            let id_str = p.trim_start_matches("/api/songs/").trim_end_matches("/marks");
            let id = id_str.parse::<u64>().map_err(|_| refus(400, "Numéro invalide"))?;
            let upd: MarksUpdate = serde_json::from_slice(body).map_err(|e| refus(400, format!("Points invalides : {e}")))?;
            let mut s = lock()?;
            let Some(song) = s.base.songs.iter().find(|x| x.id == id) else {
                return Err(refus(404, "Chanson introuvable"));
            };
            let title = song.display();
            s.pending_song_marks.push((id, upd.marks.clone(), upd.fade_out.max(0.0)));
            // Copiée seulement si quelqu'un la lit en ce moment.
            if let Some(dst) = Arc::make_mut(&mut s.base).songs.iter_mut().find(|x| x.id == id) {
                dst.marks = upd.marks.clone();
                dst.fade_out = upd.fade_out.max(0.0);
            }
            drop(s);
            crate::logger::log("INFO", &format!("Points de mix de « {title} » modifiés à distance par {}", me.username));
            json(&serde_json::json!({ "ok": true, "id": id, "marks": upd.marks, "fade_out": upd.fade_out.max(0.0) }))
        }
        ("POST", p) if p.starts_with("/api/jingles/") && p.ends_with("/marks") => {
            let id_str = p.trim_start_matches("/api/jingles/").trim_end_matches("/marks");
            let id = id_str.parse::<u64>().map_err(|_| refus(400, "Numéro invalide"))?;
            let upd: MarksUpdate = serde_json::from_slice(body).map_err(|e| refus(400, format!("Points invalides : {e}")))?;
            let mut s = lock()?;
            let Some(jg) = s.base.jingles.iter().find(|x| x.id == id) else {
                return Err(refus(404, "Jingle introuvable"));
            };
            let title = jg.title.clone();
            s.pending_jingle_marks.push((id, upd.marks.clone(), upd.fade_out.max(0.0)));
            if let Some(dst) = Arc::make_mut(&mut s.base).jingles.iter_mut().find(|x| x.id == id) {
                dst.marks = upd.marks.clone();
                dst.fade_out = upd.fade_out.max(0.0);
            }
            drop(s);
            crate::logger::log("INFO", &format!("Points de mix du jingle « {title} » modifiés à distance par {}", me.username));
            json(&serde_json::json!({ "ok": true, "id": id, "marks": upd.marks, "fade_out": upd.fade_out.max(0.0) }))
        }
        ("GET", p) if p.starts_with("/api/songs/") => {
            let id = p["/api/songs/".len()..].parse::<u64>().map_err(|_| refus(400, "Numéro invalide"))?;
            let base = lock()?.base.clone();
            json(base.song(id).ok_or_else(|| refus(404, "Chanson introuvable"))?)
        }
        ("GET", p) if p.starts_with("/api/jingles/") => {
            let id = p["/api/jingles/".len()..].parse::<u64>().map_err(|_| refus(400, "Numéro invalide"))?;
            let base = lock()?.base.clone();
            json(base.jingles.iter().find(|j| j.id == id).ok_or_else(|| refus(404, "Jingle introuvable"))?)
        }
        ("POST", p) if p.starts_with("/api/songs/") => {
            let id = p["/api/songs/".len()..].parse::<u64>().map_err(|_| refus(400, "Numéro invalide"))?;
            // Une fiche à la fois : pendant le renommage du fichier, une autre sauvegarde écraserait celle-ci.
            static ONE_BY_ONE: Mutex<()> = Mutex::new(());
            let _turn = ONE_BY_ONE.whole();
            let upd: SheetUpdate<Song> = serde_json::from_slice(body).map_err(|e| refus(400, format!("Fiche invalide : {e}")))?;
            let (base, allowed) = lock().map(|s| (s.base.clone(), sound_dirs(&s, me)))?;
            let old = base.song(id).ok_or_else(|| refus(404, "Chanson introuvable"))?;
            // Le nombre de passages se compte à l'antenne : une fiche ouverte depuis longtemps ne le recule pas.
            let mut new = Song { id, plays: old.plays, last_play: old.last_play, added: old.added, ..upd.onto(old)? };
            check_file(&old.path, &new.path, &allowed)?;
            new.points = crate::editors::saved_points(Some((&old.marks, old.fade_out, old.points)), &new);
            if upd.rename {
                new.path = rename_file(&new)?;
            }
            drop(base);
            let mut s = lock()?;
            if let Some(dst) = Arc::make_mut(&mut s.base).song_mut(id) {
                *dst = new.clone();
            }
            s.pending_songs.retain(|x| x.id != id);
            s.pending_songs.push(new.clone());
            drop(s);
            crate::logger::log("INFO", &format!("Fiche de « {} » modifiée à distance par {}", new.display(), me.username));
            json(&new)
        }
        ("POST", p) if p.starts_with("/api/jingles/") => {
            let id = p["/api/jingles/".len()..].parse::<u64>().map_err(|_| refus(400, "Numéro invalide"))?;
            let upd: SheetUpdate<Jingle> = serde_json::from_slice(body).map_err(|e| refus(400, format!("Fiche invalide : {e}")))?;
            let mut s = lock()?;
            let Some(old) = s.base.jingles.iter().find(|j| j.id == id) else {
                return Err(refus(404, "Jingle introuvable"));
            };
            let mut new = Jingle { id, ..upd.onto(old)? };
            let allowed = sound_dirs(&s, me);
            check_file(&old.path, &new.path, &allowed)?;
            let as_song = Song { marks: new.marks.clone(), fade_out: new.fade_out, duration: new.duration, points: new.points, ..Default::default() };
            new.points = crate::editors::saved_points(Some((&old.marks, old.fade_out, old.points)), &as_song);
            if let Some(dst) = Arc::make_mut(&mut s.base).jingles.iter_mut().find(|j| j.id == id) {
                *dst = new.clone();
            }
            s.pending_jingles.retain(|x| x.id != id);
            s.pending_jingles.push(new.clone());
            drop(s);
            crate::logger::log("INFO", &format!("Fiche du jingle « {} » modifiée à distance par {}", new.title, me.username));
            json(&new)
        }
        ("GET", p) if p.starts_with("/api/playlists/") => {
            let id = p.trim_start_matches("/api/playlists/").parse::<u64>().map_err(|_| refus(400, "Numéro invalide"))?;
            let found = lock()?.playlists.iter().find(|pl| pl.id == id).cloned();
            json(&found.ok_or_else(|| refus(404, "Playlist introuvable"))?)
        }
        ("POST", "/api/voicetracks") => {
            let name = sanitize_name(&param(query, "name").unwrap_or_else(|| "voicetrack.wav".into()));
            let ext = name.rsplit_once('.').map(|e| e.1.to_lowercase()).unwrap_or_default();
            if !AUDIO_EXT.contains(&ext.as_str()) {
                return Err(refus(400, format!("Format non accepté : envoyez un fichier {}", AUDIO_EXT.join(", "))));
            }
            let kind = match param(query, "kind").as_deref() {
                Some("VoiceIntro") => ItemKind::VoiceIntro,
                Some("VoiceOutro") => ItemKind::VoiceOutro,
                Some("Song") => ItemKind::Song,
                Some("Spot") => ItemKind::Spot,
                Some("Jingle") => ItemKind::Jingle,
                Some("File") => ItemKind::File,
                Some("Bed") => ItemKind::Bed,
                Some("Overlay") => ItemKind::Overlay,
                _ => ItemKind::VoiceTrack,
            };
            let dir = {
                let s = lock()?;
                upload_dir_for(&s, kind).join(user_folder(&me.username))
            };
            let dest = upload.ok_or(std::io::ErrorKind::InvalidInput.into()).and_then(|u| save_new(&dir, &name, u.open()?)).map_err(|e| {
                crate::logger::log("ERROR", &format!("Écriture du son reçu à distance ({name}) : {e}"));
                refus(500, format!("Écriture impossible : {e}"))
            })?;
            let item = received_item(&dest, kind).inspect_err(|_| {
                let _ = std::fs::remove_file(&dest);
            })?;
            let filename = short_name(&item.path);
            crate::logger::log("INFO", &format!("Son reçu à distance de {} : {filename} ({len} octets)", me.username));
            json(&UploadReply { ok: true, filename, bytes: len, item })
        }
        // Une chanson de plus dans la base : le fichier arrive, sa fiche se fait comme depuis RT One.
        ("POST", "/api/library/add") => {
            let name = param(query, "name").unwrap_or_default();
            let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
            let ext = name.rsplit_once('.').map(|e| e.1.to_lowercase()).unwrap_or_default();
            if !AUDIO_EXT.contains(&ext.as_str()) {
                return Err(refus(400, format!("Format non accepté : envoyez un fichier {}", AUDIO_EXT.join(", "))));
            }
            let key = param(query, "key").filter(|k| !k.is_empty());
            let (dir, fade, before) = {
                let s = lock()?;
                let before = key.as_ref().and_then(|k| s.lib_done.get(k)).and_then(|id| s.base.song(*id)).cloned();
                (upload_dir_for(&s, ItemKind::Song).join(user_folder(&me.username)), s.base.settings.default_fade, before)
            };
            if let Some(song) = before {
                return json(&song);
            }
            let replace: Option<u64> = param(query, "replace").and_then(|v| v.parse().ok());
            let gone = || refus(404, "Cette chanson n'est plus dans la base de RT One");
            if replace.is_some_and(|id| lock().is_ok_and(|s| s.base.song(id).is_none())) {
                return Err(gone());
            }
            let dest = upload.ok_or(std::io::ErrorKind::InvalidInput.into()).and_then(|u| save_new(&dir, &song_file_name(name), u.open()?)).map_err(|e| {
                crate::logger::log("ERROR", &format!("Écriture de la chanson reçue à distance ({name}) : {e}"));
                refus(500, format!("Écriture impossible : {e}"))
            })?;
            let song = crate::editors::read_song(&dest.to_string_lossy(), name, fade).song;
            let undo = |e: Refus| {
                let _ = std::fs::remove_file(&dest);
                e
            };
            if song.duration <= 0.0 {
                return Err(undo(refus(400, "Fichier audio illisible par RT One")));
            }
            let done = ask_library(state, LibOp::Add { song: Box::new(song), replace }).map_err(undo)?;
            let song = done.first().ok_or_else(|| undo(if replace.is_some() { gone() } else { refus(500, "Chanson non ajoutée") }))?;
            if let Some(k) = key {
                lock()?.lib_done.insert(k, song.id);
            }
            crate::logger::log("INFO", &format!("Chanson « {} » {} à distance par {}", song.display(), if replace == Some(song.id) { "remplacée" } else { "ajoutée à la base" }, me.username));
            json(song)
        }
        ("POST", "/api/library/edit" | "/api/library/delete" | "/api/library/look") => {
            let req: SongsReq = serde_json::from_slice(body).map_err(|e| refus(400, format!("Demande invalide : {e}")))?;
            let n = req.ids.len();
            let (op, what) = match path {
                "/api/library/edit" => {
                    if with_fields(&Song::default(), &req.set, 1).is_none() {
                        return Err(refus(400, "Modification invalide"));
                    }
                    (LibOp::Edit { ids: req.ids, set: req.set }, "modifiée(s)")
                }
                "/api/library/delete" => (LibOp::Delete(req.ids), "supprimée(s) de la base"),
                _ => (LibOp::Look(req.ids), ""),
            };
            let songs = ask_library(state, op)?;
            if !what.is_empty() {
                crate::logger::log("INFO", &format!("{n} chanson(s) {what} à distance par {}", me.username));
            }
            json(&songs)
        }
        // Points CueRT : RT One cherche, lui qui a les fichiers ; le compagnon suit l'avancement.
        ("GET", "/api/ai/list" | "/api/ai/look") | ("POST", "/api/ai/ask") => {
            let num = |k: &str| param(query, k).and_then(|v| v.parse().ok()).unwrap_or(0);
            let op = match path {
                "/api/ai/list" => AiOp::List(num("rev")),
                "/api/ai/look" => AiOp::Look(num("id")),
                _ => AiOp::Wish(serde_json::from_slice(body).map_err(|e| refus(400, format!("Demande invalide : {e}")))?),
            };
            let (tx, rx) = std::sync::mpsc::channel();
            lock()?.pending_ai.push(AiAsk { op, who: me.username.clone(), done: tx });
            let res = rx.recv_timeout(Duration::from_secs(10)).map_err(|_| refus(503, "RT One est occupé : réessayez dans un instant"))?;
            json(&res.map_err(|(code, why)| refus(code, why))?)
        }
        ("GET" | "POST", "/api/news") => {
            let op = if method == "GET" {
                crate::news_link::NewsOp::List { rev: param(query, "rev").and_then(|v| v.parse().ok()).unwrap_or(0) }
            } else {
                serde_json::from_slice(body).map_err(|e| refus(400, format!("Demande invalide : {e}")))?
            };
            let key = param(query, "key").filter(|k| !k.is_empty()).map(|k| format!("{}/{k}", me.username));
            let (tx, rx) = std::sync::mpsc::channel();
            {
                let mut s = lock()?;
                // Déjà fait, mais la réponse s'est perdue.
                if let Some(v) = key.as_ref().and_then(|k| s.answer(k)) {
                    return json(v);
                }
                s.pending_news.push(crate::news_link::NewsAsk { op, me: me.clone(), done: tx });
            }
            let res = rx.recv_timeout(Duration::from_secs(10)).map_err(|_| refus(503, "RT One est occupé : réessayez dans un instant"))?;
            let v = res.map_err(|(code, why)| refus(code, why))?;
            if let Some(k) = key {
                lock()?.note_answer(k, v.clone());
            }
            json(&v)
        }
        ("POST", "/api/library/cuert") => {
            let req: SongsReq = serde_json::from_slice(body).map_err(|e| refus(400, format!("Demande invalide : {e}")))?;
            let taken = || refus(409, "Une recherche CueRT est déjà en cours dans RT One : attendez qu'elle soit finie");
            let before = lock()?.cue.clone();
            if before.busy {
                return Err(taken());
            }
            let songs = ask_library(state, LibOp::Look(req.ids))?;
            if songs.is_empty() {
                return Err(refus(400, "Ces chansons ne sont plus dans la base"));
            }
            let existing = songs.iter().filter(|s| crate::cuert::has_mix_points(&s.marks, s.points, s.duration)).count();
            if existing > 0 && !req.sure {
                return json(&CueReply { run: CueRun::default(), existing, songs: vec![], next: 0 });
            }
            ask_library(state, LibOp::Cue(songs.iter().map(|s| s.id).collect()))?;
            let run = lock()?.cue.clone();
            if run.run == before.run {
                return Err(taken());
            }
            crate::logger::log("INFO", &format!("Points CueRT demandés à distance pour {} chanson(s) par {}", songs.len(), me.username));
            json(&CueReply { run, existing, songs: vec![], next: 0 })
        }
        ("GET", "/api/library/cuert") => {
            let run = lock()?.cue.clone();
            let from = param(query, "from").and_then(|v| v.parse().ok()).unwrap_or(0);
            let ids: Vec<u64> = run.ids.iter().skip(from).take(200).copied().collect();
            let next = from + ids.len();
            let songs = if ids.is_empty() { vec![] } else { ask_library(state, LibOp::Look(ids))? };
            json(&CueReply { run, existing: 0, songs, next })
        }
        ("GET", "/api/library/csv") => {
            refresh(state);
            let base = lock()?.base.clone();
            json(&CsvReply { count: base.songs.len(), text: crate::csv_io::export_songs_csv(&base.songs) })
        }
        ("GET", "/api/chat") => {
            let after = param(query, "after").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            let s = lock()?;
            let messages: Vec<ChatMessage> = s.chat.iter().filter(|m| m.id > after).cloned().collect();
            let last_id = s.chat_next_id;
            json(&ChatReply { messages, last_id })
        }
        ("POST", "/api/chat") => {
            let req: ChatPost = serde_json::from_slice(body).map_err(|e| refus(400, format!("Message invalide : {e}")))?;
            let mut s = lock()?;
            let msg = s.push_chat(&me.username, &req.text).ok_or_else(|| refus(400, "Message vide"))?;
            json(&msg)
        }
        _ => Err(refus(404, "Fonction inconnue : mettez RT One à jour")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noms_de_fichiers_japonais() {
        for n in ["宇多田ヒカル - 桜流し.mp3", "が・ぱ「夜」〜（ライブ）！.wav", "か\u{3099}.wav", "雨.mp3", "ｶﾞﾝﾀﾞﾑ　ＡＢＣ.flac"] {
            assert_eq!((sanitize_name(n).as_str(), song_file_name(n).as_str()), (n, n));
        }
        // Linux et Mac : 255 octets au plus, même avec « (999) » en plus.
        let long = format!("{}.mp3", "桜".repeat(200));
        for n in [sanitize_name(&long), song_file_name(&long)] {
            assert!(n.len() <= 240 && n.ends_with("桜.mp3"), "{n}");
        }
        // Un caractère qui retourne le texte ne cache pas l'extension.
        assert!(!sanitize_name("a\u{202e}3pm.exe").contains('\u{202e}') && !song_file_name("abcdef\u{202e}3pm.exe").contains('\u{202e}'));
        assert_eq!(sanitize_name("a/b\\c:d*?.wav"), "abcd.wav");
    }

    /// Un fichier que RT One ne connaît pas n'entre pas par le réseau, et ne peut donc pas être relu ensuite.
    #[test]
    fn fichiers_inconnus_refuses() {
        let srv = serveur(39491, &base());
        for p in ["C:/Windows/Media/tada.wav", "\\\\pirate\\partage\\a.mp3", "//pirate/partage/a.mp3"] {
            let v = serde_json::json!({ "id": 0, "title": "X", "items": [{ "kind": "File", "title": "x", "path": p }] });
            assert_eq!(post(39491, "/api/playlists", &v).0, 403, "{p}");
            assert_ne!(demande(39491, "GET", &format!("/api/audio/file?path={}", crate::cuert::url_encode(p)), JETON, b"", false).0, 200, "{p}");
        }
        assert!(srv.state.whole().playlists.iter().all(|p| p.title != "X"));
    }

    #[test]
    fn essais_de_mots_de_passe_limites() {
        let mut g = Guesses::default();
        let (a, b) = ("10.0.0.1".parse().unwrap(), "10.0.0.2".parse().unwrap());
        (0..TRIES).for_each(|_| {
            assert!(!g.blocked(a));
            g.failed(a);
        });
        assert!(g.blocked(a) && !g.blocked(b));
    }

    const JETON: &str = "essai";

    /// Serveur sur un port libre, avec la base de démonstration.
    fn serveur(port: u16, db: &Database) -> RemoteServer {
        let srv = start_server(&RemoteCfg { enabled: true, port, token: JETON.into(), ..Default::default() });
        assert!(srv.error.is_none(), "{:?}", srv.error);
        let mut s = srv.state.whole();
        s.catalog = Arc::new(build_catalog(db));
        s.base = Arc::new(light_base(db));
        s.playlists = db.playlists.clone();
        s.status.station = "Démo".into();
        s.voice_folder = std::env::temp_dir().join(format!("rtone-remote-test-{port}")).to_string_lossy().into();
        drop(s);
        srv
    }

    /// Joue le rôle du fil principal : répond aux demandes de mise à jour.
    fn suivi(srv: &RemoteServer) {
        let st = srv.state.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(10));
            let mut s = st.whole();
            if std::mem::take(&mut s.want_sync) {
                s.sync_count += 1;
            }
        });
    }

    /// `lent` : la demande arrive en deux morceaux, comme par Internet.
    fn demande(port: u16, method: &str, path: &str, jeton: &str, body: &[u8], lent: bool) -> (u16, Vec<u8>) {
        let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let head = format!("{method} {path} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {jeton}\r\nContent-Length: {}\r\n\r\n", body.len());
        if lent {
            std::thread::sleep(Duration::from_millis(200));
        }
        c.write_all(head.as_bytes()).unwrap();
        if lent {
            std::thread::sleep(Duration::from_millis(200));
        }
        c.write_all(body).unwrap();
        let mut out = vec![];
        c.read_to_end(&mut out).unwrap();
        let cut = out.windows(4).position(|w| w == b"\r\n\r\n").expect("réponse");
        let code = String::from_utf8_lossy(&out[9..12]).parse().unwrap();
        (code, out[cut + 4..].to_vec())
    }

    fn post(port: u16, path: &str, v: &serde_json::Value) -> (u16, serde_json::Value) {
        let (code, body) = demande(port, "POST", path, JETON, v.to_string().as_bytes(), true);
        (code, serde_json::from_slice(&body).unwrap())
    }

    fn base() -> Database {
        let mut db = crate::demo::demo_database();
        db.playlists = vec![SavedPlaylist { id: 7, title: "Matin".into(), rev: 3, ..Default::default() }];
        db
    }

    #[test]
    fn jeton_et_demandes_en_morceaux() {
        let db = base();
        let srv = serveur(39421, &db);
        suivi(&srv);
        assert_eq!(demande(39421, "GET", "/api/ping", "", b"", true).0, 200);
        assert_eq!(demande(39421, "GET", "/api/status", "faux", b"", true).0, 401);
        let (code, body) = demande(39421, "GET", "/api/catalog", JETON, b"", true);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!((code, v["songs"].as_array().unwrap().len()), (200, db.songs.len()));
        assert_eq!(demande(39421, "GET", "/api/rien", JETON, b"", false).0, 404);
    }

    /// Une rubrique fermée à un compte arrive vide, et ses pages sont refusées. Le reste ne change pas.
    #[test]
    fn lecture_par_rubrique() {
        let mut db = base();
        db.bulletins = vec![];
        let srv = serveur(39597, &db);
        suivi(&srv);
        let compte = |n: &str, reads| RemoteUser { username: n.into(), password: "x".into(), reads, ..Default::default() };
        let non = Reads { playlists: false, songs: false, ads: false, news: false };
        srv.state.whole().users = vec![compte("Tout", Reads::default()), compte("Rien", non), compte("Listes", Reads { playlists: true, ..non })];
        let voit = |qui: &str, path: &str| demande(39597, "GET", path, &format!("{qui}:x"), b"", false);
        let cat = |qui: &str| serde_json::from_slice::<serde_json::Value>(&voit(qui, "/api/catalog").1).unwrap();
        let count = |v: &serde_json::Value| ["songs", "jingles", "playlists", "sequences"].map(|k| v[k].as_array().unwrap().len());
        let (all, none, lists) = (count(&cat("Tout")), cat("Rien"), count(&cat("Listes")));
        assert!(all[0] > 0 && all[2] == 1);
        assert_eq!((count(&none), lists), ([0; 4], [0, 0, 1, 0]));
        // Un compte d'avant ce réglage lit tout.
        assert_eq!(serde_json::from_str::<RemoteUser>(r#"{"username":"A"}"#).unwrap().reads, Reads::default());
        let song = db.songs[0].id;
        for p in [format!("/api/songs/{song}"), "/api/library/csv".into(), format!("/api/audio/{song}"), "/api/news".into(), "/api/playlists/7".into()] {
            assert_eq!(voit("Rien", &p).0, 403, "{p}");
        }
        assert_eq!((voit("Listes", "/api/playlists/7").0, voit("Tout", &format!("/api/songs/{song}")).0, voit("Rien", "/api/status").0), (200, 200, 200));
    }

    /// Avant la connexion, rien ne sort sur la station. Une longue réponse est compressée pour qui le demande.
    #[test]
    fn accueil_discret_et_catalogue_compresse() {
        let db = base();
        let srv = serveur(39598, &db);
        suivi(&srv);
        srv.state.whole().status.station = "Radio Secrète".into();
        let ping = String::from_utf8(demande(39598, "GET", "/api/ping", "", b"", false).1).unwrap();
        assert!(ping.contains("RT One") && !ping.contains("Secrète") && !ping.contains(env!("CARGO_PKG_VERSION")), "{ping}");

        let plain = demande(39598, "GET", "/api/catalog", JETON, b"", false).1;
        let mut c = TcpStream::connect(("127.0.0.1", 39598)).unwrap();
        c.write_all(format!("GET /api/catalog HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {JETON}\r\nAccept-Encoding: gzip\r\n\r\n").as_bytes()).unwrap();
        let mut out = vec![];
        c.read_to_end(&mut out).unwrap();
        let cut = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        assert!(String::from_utf8_lossy(&out[..cut]).contains("Content-Encoding: gzip"));
        let mut text = vec![];
        flate2::read::GzDecoder::new(&out[cut + 4..]).read_to_end(&mut text).unwrap();
        assert!(text == plain && out.len() < plain.len() / 2, "{} octets au lieu de {}", out.len(), plain.len());
    }

    /// « Refuser les liaisons non chiffrées » : par le réseau, seul https passe ; une page y est renvoyée. L'adresse de ce
    /// PC sur son réseau sert de client extérieur.
    #[test]
    fn liaison_en_clair_refusee() {
        let ip = crate::app::local_ip();
        if ip.starts_with("127.") {
            return;
        }
        let srv = serveur(39599, &base());
        srv.state.whole().sealed_only = true;
        let ask = |to: &str, path: &str| {
            let mut c = TcpStream::connect((to, 39599)).unwrap();
            c.write_all(format!("GET {path} HTTP/1.1\r\nHost: {to}:39599\r\n\r\n").as_bytes()).unwrap();
            let mut out = String::new();
            let _ = c.read_to_string(&mut out);
            out
        };
        assert!(ask(&ip, "/api/ping").starts_with("HTTP/1.1 403"));
        let page = ask(&ip, "/");
        assert!(page.starts_with("HTTP/1.1 307") && page.contains(&format!("Location: https://{ip}:39599/\r\n")), "{page}");
        // Ce PC lui-même, par où arrivent aussi les liaisons chiffrées.
        assert!(ask("127.0.0.1", "/api/ping").starts_with("HTTP/1.1 200"));
    }

    #[test]
    fn comptes_et_autorisations() {
        let db = base();
        let srv = serveur(39426, &db);
        let non = Perm { add: false, edit: false, delete: false };
        let compte = |nom: &str, passe: &str, playlists| RemoteUser { username: nom.into(), password: passe.into(), playlists, songs: non, ads: non, live: false, ai: true, news: None, only: vec![], reads: Default::default() };
        srv.state.whole().users = vec![
            compte("Zoé M", "été:1 %", Perm::default()),
            compte("Lecteur", "abc", non),
            compte("Correcteur", "abc", Perm { edit: true, ..non }),
            compte("Créateur", "abc", Perm { add: true, ..non }),
            compte("Vide", "", Perm::default()),
        ];
        let qui = |auth: &str| who_is(auth, &srv.state.whole()).map(|m| (m.username, m.is_admin));
        let oui = |n: &str, a| Some((n.to_string(), a));
        assert_eq!(qui("User zo%C3%89%20m:%C3%A9t%C3%A9%3A1%20%25"), oui("Zoé M", false));
        assert_eq!(qui("Bearer Lecteur:abc"), oui("Lecteur", false));
        assert_eq!((qui("Bearer essai"), qui("User Thierry:essai")), (oui("admin", true), oui("Thierry", true)));
        for faux in ["", "Bearer ", "Bearer x", "User Lecteur", "User Lecteur:abd", "User Lecteur:essai", "User Vide:", "User :", "User Thierry:"] {
            assert_eq!(qui(faux), None, "{faux}");
        }

        // Session de l'application web : elle vaut le compte, et tombe avec son mot de passe.
        let session = |auth: &str| {
            let s = srv.state.whole();
            new_session(auth, &who_is(auth, &s).unwrap(), &s).unwrap()
        };
        let (zoe, tous) = (session("User zo%C3%89%20m:%C3%A9t%C3%A9%3A1%20%25"), session("User Thierry:essai"));
        assert!(zoe.starts_with("Session ") && !zoe.contains("%C3%A9t%C3%A9"), "aucun mot de passe : {zoe}");
        assert_eq!((qui(&zoe), qui(&tous)), (oui("Zoé M", false), oui("Thierry", true)));
        assert_eq!(qui(&zoe.replacen("Zo", "Le", 1)), None, "signée pour un seul nom");
        let mut p = zoe.splitn(3, ':');
        let (who, end, sign) = (p.next().unwrap(), p.next().unwrap().parse::<i64>().unwrap(), p.next().unwrap());
        assert_eq!(qui(&format!("{who}:{}:{sign}", end + 1)), None, "sa fin ne se repousse pas");
        srv.state.whole().users[0].password = "autre".into();
        assert_eq!(qui(&zoe), None, "mot de passe changé");
        srv.state.whole().users[0].password = "été:1 %".into();

        let post = |auth: &str, path: &str, v: serde_json::Value| -> u16 {
            let mut c = TcpStream::connect(("127.0.0.1", 39426)).unwrap();
            let body = v.to_string();
            write!(c, "POST {path} HTTP/1.1\r\nAuthorization: User {auth}\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            let mut out = String::new();
            c.read_to_string(&mut out).unwrap();
            out[9..12].parse().unwrap()
        };
        let id = serde_json::json!({ "id": 7, "user": "Zoé M" });
        let neuve = || serde_json::json!({ "id": 0, "title": "N", "items": [] });
        let change = |rev: u32| serde_json::json!({ "id": 7, "title": "M", "rev": rev, "items": [] });
        for chemin in ["lock", "delete", "generate"] {
            assert_eq!(post("Lecteur:abc", &format!("/api/playlists/{chemin}"), id.clone()), 403, "{chemin}");
        }
        assert_eq!(post("Lecteur:abc", "/api/voicetracks?name=a.wav", neuve()), 403);
        assert_eq!((post("Lecteur:abc", "/api/playlists", neuve()), post("Lecteur:abc", "/api/playlists", change(3))), (403, 403));
        assert_eq!((post("Cr%C3%A9ateur:abc", "/api/playlists", neuve()), post("Cr%C3%A9ateur:abc", "/api/playlists", change(3))), (200, 403));
        assert_eq!((post("Correcteur:abc", "/api/playlists", neuve()), post("Correcteur:abc", "/api/playlists", change(3))), (403, 200));
        // Se faire passer pour Zoé ne lève pas sa réservation.
        let zoe = "Zo%C3%A9%20M:%C3%A9t%C3%A9%3A1%20%25";
        assert_eq!(post(zoe, "/api/playlists/lock", id.clone()), 200);
        assert_eq!(post("Correcteur:abc", "/api/playlists?user=Zo%C3%A9%20M", change(4)), 409);
        assert_eq!(post("Correcteur:abc", "/api/playlists/lock", id.clone()), 409);
        assert_eq!((post("Correcteur:abc", "/api/playlists/delete", id.clone()), post(zoe, "/api/playlists/delete", id)), (403, 200));
    }

    /// Un compte limité ne modifie et ne supprime que ses playlists, et celles qu'il crée.
    #[test]
    fn compte_limite_a_certaines_playlists() {
        let mut db = base();
        db.playlists = [7, 8, 9].map(|id| SavedPlaylist { id, title: format!("P{id}"), rev: 1, ..Default::default() }).into();
        let srv = serveur(39493, &db);
        srv.state.whole().users = vec![RemoteUser { username: "Zoe".into(), password: "abc".into(), only: vec![7], ..Default::default() }];
        let ask = |path: &str, v: serde_json::Value| {
            let (code, body) = demande(39493, "POST", path, "Zoe:abc", v.to_string().as_bytes(), false);
            (code, serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_default())
        };
        let id = |id: u64| serde_json::json!({ "id": id, "user": "Zoe" });
        let change = |id: u64| serde_json::json!({ "id": id, "title": "M", "rev": 1, "items": [] });
        for (path, v) in [("/api/playlists/lock", id(8)), ("/api/playlists/delete", id(8)), ("/api/playlists", change(8))] {
            assert_eq!(ask(path, v).0, 403, "{path}");
        }
        assert_eq!((ask("/api/playlists/lock", id(7)).0, ask("/api/playlists?user=Zoe", change(7)).0), (200, 200));
        // Lire reste permis.
        assert_eq!(demande(39493, "GET", "/api/playlists/8", "Zoe:abc", b"", false).0, 200);
        let (code, new) = ask("/api/playlists?user=Zoe", change(0));
        let new = new["id"].as_u64().unwrap();
        assert_eq!((code, ask("/api/playlists/lock", id(new)).0), (200, 200));
        let mut s = srv.state.whole();
        assert_eq!((s.users[0].only.clone(), std::mem::take(&mut s.pending_grants)), (vec![7, new], vec![("Zoe".to_string(), new)]));
        // Rien de choisi : toutes.
        s.users[0].only.clear();
        drop(s);
        assert_eq!((ask("/api/playlists/lock", id(8)).0, ask("/api/playlists", change(0)).0), (200, 200));
        assert!(srv.state.whole().pending_grants.is_empty());
    }

    #[test]
    fn actions_enregistrees_a_distance() {
        let mut db = base();
        db.settings.action_sets = vec![ActionSet { id: 5, name: "Lampe".into(), list: vec![Command::StopBed] }];
        let srv = serveur(39434, &db);
        suivi(&srv);
        let (_, body) = demande(39434, "GET", "/api/catalog", JETON, b"", false);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["act"]["sets"], serde_json::json!([[5, "Lampe"]]));
        assert_eq!(post(39434, "/api/actions/run", &serde_json::json!({ "id": 5 })).0, 200);
        assert_eq!(post(39434, "/api/actions/run", &serde_json::json!({ "id": 6 })).0, 404);
        assert_eq!(srv.state.whole().pending_sets, [5]);
        // Sans le droit au direct, rien ne part.
        let non = Perm { add: false, edit: false, delete: false };
        srv.state.whole().users = vec![RemoteUser { username: "Zoe".into(), password: "abc".into(), playlists: Perm::default(), songs: non, ads: non, live: false, ai: true, news: None, only: vec![], reads: Default::default() }];
        assert_eq!(demande(39434, "POST", "/api/actions/run", "Zoe:abc", b"{\"id\":5}", false).0, 403);
    }

    /// RT Link apprend ce que RT One a refusé.
    #[test]
    fn refus_de_la_file_transmis() {
        let srv = serveur(39435, &base());
        let st = srv.state.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(5));
            for (op, tx) in std::mem::take(&mut st.whole().pending_queue_ops) {
                let _ = tx.send(matches!(op, QueueOp::Remove(_)).then(|| "Publicité protégée".into()));
            }
        });
        let ask = |a: &str| post(39435, "/api/queue/action", &serde_json::json!({ "action": a, "uid": 1 }));
        let (code, why) = ask("remove");
        assert_eq!(code, 409);
        assert!(why.to_string().contains("Publicité protégée"));
        assert_eq!(ask("move_top").0, 200);
    }

    #[test]
    fn direct_retire_aussitot() {
        let srv = serveur(39477, &base());
        let compte = RemoteUser { username: "Léa".into(), password: "abc".into(), playlists: Perm::default(), songs: Perm::default(), ads: Perm::default(), live: true, ai: true, news: None, only: vec![], reads: Default::default() };
        srv.state.whole().users = vec![compte];
        let ouvre = || {
            let mut c = TcpStream::connect(("127.0.0.1", 39477)).unwrap();
            c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            write!(c, "GET /api/live?v=2 HTTP/1.1\r\nAuthorization: User L%C3%A9a:abc\r\n\r\n").unwrap();
            let mut tete = vec![];
            while !tete.ends_with(b"\r\n\r\n") {
                let mut o = [0u8];
                if c.read(&mut o).unwrap() == 0 {
                    break;
                }
                tete.push(o[0]);
            }
            (c, String::from_utf8_lossy(&tete[9..12]).to_string())
        };
        let parle = |srv: &RemoteServer| {
            let (mut c, code) = ouvre();
            assert_eq!(code, "101");
            write_frame(&mut c, LIVE_TALK_STATE, &[1]).unwrap();
            let t = std::time::Instant::now();
            while !srv.state.whole().live_talk {
                assert!(t.elapsed().as_secs() < 3);
                std::thread::sleep(Duration::from_millis(5));
            }
            c
        };
        // Ce qui arrive jusqu'à la fermeture, pendant que le micro continue d'envoyer.
        let fin = |mut c: TcpStream| {
            let mut raison = None;
            while let Ok((k, p)) = read_frame(&mut c) {
                if k == LIVE_KICKED {
                    raison = Some(String::from_utf8(p).unwrap());
                }
                let _ = write_frame(&mut c, LIVE_TALK_STATE, &[1]);
            }
            raison
        };
        let mut c = parle(&srv);
        // La latence mesurée par RT Link arrive avec son horloge ; sans elle, rien n'est affiché.
        for (extra, want) in [(&[][..], None), (&85u32.to_le_bytes()[..], Some(85))] {
            write_frame(&mut c, LIVE_PING, &[&[1u8; 8][..], extra].concat()).unwrap();
            while read_frame(&mut c).unwrap().0 != LIVE_PONG {}
            assert_eq!(srv.state.whole().live_latency, want);
        }
        // La voix envoyée arrive jusqu'à ce que lit la sortie antenne.
        let mic = srv.state.whole().live_mic.clone();
        let ton: Vec<i16> = (0..240).map(|i| ((i as f64 / 24.0 * std::f64::consts::TAU).sin() * 9000.0) as i16).collect();
        (0..10).for_each(|_| write_frame(&mut c, LIVE_MIC_ADPCM_24K, &adpcm_encode(&ton)).unwrap());
        let t = std::time::Instant::now();
        while mic.waiting_ms() < 100 {
            assert!(t.elapsed().as_secs() < 3, "{} ms", mic.waiting_ms());
            std::thread::sleep(Duration::from_millis(5));
        }
        // « Stop et suivant » : la voix en attente passe d'abord, puis le micro se ferme et le suivant part.
        write_frame(&mut c, LIVE_TALK_STATE, &[0]).unwrap();
        write_frame(&mut c, LIVE_CMD_NEXT, &[]).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        {
            let s = srv.state.whole();
            assert!(s.live_talk && !s.pending_next && mic.waiting_ms() >= 100, "la fin de la voix est gardée");
        }
        let mut lu = vec![];
        mic.read(4800, 48_000, &mut lu);
        mic.read(4800, 48_000, &mut vec![]);
        let t = std::time::Instant::now();
        while !srv.state.whole().pending_next {
            assert!(t.elapsed().as_millis() < 300);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(!srv.state.whole().live_talk);
        // Personne ne lit la voix : la fermeture n'attend pas indéfiniment.
        write_frame(&mut c, LIVE_TALK_STATE, &[1]).unwrap();
        (0..10).for_each(|_| write_frame(&mut c, LIVE_MIC_ADPCM_24K, &adpcm_encode(&ton)).unwrap());
        write_frame(&mut c, LIVE_TALK_STATE, &[0]).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert!(srv.state.whole().live_talk);
        std::thread::sleep(Duration::from_millis(800));
        assert!(!srv.state.whole().live_talk);
        write_frame(&mut c, LIVE_TALK_STATE, &[1]).unwrap();
        while !srv.state.whole().live_talk {
            std::thread::sleep(Duration::from_millis(5));
        }
        let haut = lu[480..4000].iter().max().unwrap();
        assert!((8000..10_500).contains(haut), "{haut}");
        let t = std::time::Instant::now();
        srv.state.whole().users[0].live = false;
        while srv.state.whole().live_talk {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(t.elapsed().as_millis() < 300, "{:?}", t.elapsed());
        assert!(fin(c).unwrap().contains("droit"));
        assert!(t.elapsed().as_secs() < 2);
        let s = srv.state.whole();
        assert!(!s.live_talk);
        drop(s);
        assert_eq!(ouvre().1, "403");
        // Le même compte reprend l'antenne ailleurs : l'ancienne liaison sait pourquoi, et sa fin ne coupe pas la nouvelle.
        srv.state.whole().users[0].live = true;
        let ancienne = parle(&srv);
        let nouvelle = parle(&srv);
        assert!(fin(ancienne).unwrap().contains("autre appareil"));
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(srv.state.whole().live_user.as_deref(), Some("Léa"));
        drop(nouvelle);
        // Autorisé de nouveau, puis serveur arrêté : la liaison se ferme sans parler de droit.
        srv.state.whole().users[0].live = true;
        while srv.state.whole().live_user.is_some() {
            std::thread::sleep(Duration::from_millis(10));
        }
        let c = parle(&srv);
        let state = srv.state.clone();
        drop(srv);
        assert_eq!(fin(c), None);
        assert!(!state.whole().live_talk);
    }

    /// Un son joué à l'antenne arrive entier dans le retour casque, par le vrai réseau.
    /// `RTONE_RETOUR=fichier` garde ce qui est reçu, avec l'heure d'arrivée, pour RT Link (`rejoue_un_vrai_retour`).
    #[test]
    fn retour_casque_entier() {
        let mut db = base();
        db.settings.remote.users = vec![];
        let srv = serveur(39433, &db);
        srv.state.whole().users = vec![RemoteUser { username: "Léa".into(), password: "abc".into(), live: true, ..Default::default() }];
        let (air, carts) = (crate::audio::Audio::new(false, crate::audio::INTERNAL_OUT), crate::audio::Audio::new(true, ""));
        let mut bus = crate::bus::Bus::default();
        bus.sync(crate::bus::INTERNAL, &air, &carts, true, &Default::default());
        let son = air.play_live(rodio::Source::convert_samples(rodio::source::SineWave::new(440.0))).unwrap();
        son.set_volume(0.5);
        let mut c = TcpStream::connect(("127.0.0.1", 39433)).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        write!(c, "GET /api/live?v=2&son=2 HTTP/1.1\r\nAuthorization: User L%C3%A9a:abc\r\n\r\n").unwrap();
        let mut head = vec![];
        while !head.ends_with(b"\r\n\r\n") {
            let mut b = [0u8];
            c.read_exact(&mut b).unwrap();
            head.push(b[0]);
        }
        srv.state.whole().live_feed = Some(bus.subscribe_mix_minus().unwrap());
        let (mut start, mut last, mut gap, mut samples, mut bytes, mut kept) = (None, std::time::Instant::now(), 0, 0usize, 0usize, vec![]);
        while start.is_none_or(|t: std::time::Instant| t.elapsed() < Duration::from_secs(3)) {
            let (kind, p) = read_frame(&mut c).unwrap();
            assert_ne!(kind, LIVE_MONITOR_ADPCM_24K);
            if kind != LIVE_MONITOR_CLEAN {
                continue;
            }
            let t0 = *start.get_or_insert_with(std::time::Instant::now);
            gap = gap.max(last.elapsed().as_millis() * (samples > 0) as u128);
            last = std::time::Instant::now();
            samples += u16::from_le_bytes([p[4], p[5]]) as usize;
            bytes += p.len() + 5;
            kept.extend((t0.elapsed().as_micros() as u32).to_le_bytes());
            kept.extend((p.len() as u32).to_le_bytes());
            kept.extend(&p);
        }
        println!("{samples} échantillons, {} kbit/s, plus long silence {gap} ms", bytes * 8 / 3000);
        assert!((samples as f64 / 144_000.0 - 1.0).abs() < 0.03, "{samples}");
        assert!(bytes * 8 / 3000 < 230);
        if let Ok(f) = std::env::var("RTONE_RETOUR") {
            std::fs::write(f, kept).unwrap();
        }
    }

    #[test]
    fn sauver_verrouiller_supprimer() {
        let db = base();
        let srv = serveur(39422, &db);
        let song = &db.songs[0];
        let ligne = serde_json::json!({ "kind": "Song", "title": "x", "song_id": song.id });
        // Le nom a un accent et une espace : le verrou et la sauvegarde désignent la même personne.
        assert_eq!(post(39422, "/api/playlists/lock", &serde_json::json!({ "id": 7, "user": "Émile R" })).0, 200);
        let pl = serde_json::json!({ "id": 7, "title": "Matin", "rev": 3, "items": [ligne] });
        let (code, v) = post(39422, "/api/playlists?user=Zo%C3%A9", &pl);
        assert_eq!((code, v["locked_by"].as_str()), (409, Some("Émile R")));
        let (code, v) = post(39422, "/api/playlists?user=%C3%89mile%20R", &pl);
        assert_eq!((code, v["rev"].as_u64()), (200, Some(4)));
        assert_eq!(v["items"][0]["path"].as_str(), Some(song.path.as_str()));
        assert_eq!(v["items"][0]["marks"]["end"].as_f64(), Some(song.marks.end));
        // La même révision une seconde fois : refus, rien n'est écrasé.
        assert_eq!(post(39422, "/api/playlists?user=%C3%89mile%20R", &pl).0, 409);
        // Une nouvelle playlist reçoit un numéro à elle.
        let (code, neuve) = post(39422, "/api/playlists?user=a", &serde_json::json!({ "id": 0, "title": "Neuve" }));
        assert!(code == 200 && neuve["id"].as_u64().unwrap() > db.next_id);
        // Réponse perdue : la même clé continue la même playlist, sans doublon ni faux conflit.
        let cle = |v: &serde_json::Value| post(39422, "/api/playlists?user=a&key=k1", v);
        let (_, une) = cle(&serde_json::json!({ "id": 0, "title": "Perdue" }));
        let (code, deux) = cle(&serde_json::json!({ "id": 0, "title": "Perdue, reprise" }));
        assert_eq!((code, &deux["id"], deux["rev"].as_u64()), (200, &une["id"], Some(2)));
        // Catalogue inchangé : il ne repart pas.
        let lire = |k: &str| serde_json::from_slice::<serde_json::Value>(&demande(39422, "GET", &format!("/api/catalog?known={k}"), JETON, b"", false).1).unwrap();
        let cat = lire("");
        assert!(cat["songs"].is_array() && lire(cat["no"].as_str().unwrap()) == serde_json::json!({ "same": true, "no": cat["no"] }));
        // Le même compte sur deux ordinateurs : le second attend, et ne libère pas la playlist du premier.
        let poste = |what: &str, p: &str| post(39422, &format!("/api/playlists/{what}"), &serde_json::json!({ "id": une["id"], "user": "a", "post": p }));
        assert_eq!((poste("lock", "p1").0, poste("lock", "p1").0, poste("lock", "p2").0), (200, 200, 409));
        poste("unlock", "p2");
        let sauve = |p: &str| post(39422, &format!("/api/playlists?user=a&post={p}"), &serde_json::json!({ "id": une["id"], "title": "Perdue", "rev": 2 }));
        assert_eq!((sauve("p2").1["locked_by"].as_str(), poste("delete", "p2").0), (Some("a (sur un autre poste)"), 409));
        poste("unlock", "p1");
        assert_eq!((poste("lock", "p2").0, poste("unlock", "p2").0), (200, 200));
        // Modifiée au studio : ni sauvegarde, ni suppression.
        srv.state.whole().host_lock = neuve["id"].as_u64();
        let del = |id: &serde_json::Value| post(39422, "/api/playlists/delete", &serde_json::json!({ "id": id, "user": "a" })).0;
        assert_eq!(del(&neuve["id"]), 409);
        srv.state.whole().host_lock = None;
        assert_eq!(del(&neuve["id"]), 200);
        assert_eq!(del(&neuve["id"]), 404);
        let s = srv.state.whole();
        assert_eq!((s.pending_playlists.len(), s.pending_deletes.len()), (3, 1));
    }

    #[test]
    fn generation_suit_la_regle_et_garde_le_modele() {
        let db = base();
        let srv = serveur(39423, &db);
        suivi(&srv);
        let style = db.songs[0].genre.clone();
        let ligne = serde_json::json!({ "kind": "Song", "title": "Chanson aléatoire", "rule": { "styles": [style] } });
        let (code, v) = post(39423, "/api/playlists/generate", &serde_json::json!({ "id": 0, "title": "M", "ignore_distance": true, "items": [ligne] }));
        assert_eq!(code, 200);
        assert!(v["template_items"][0]["song_id"].is_null());
        if let Some(id) = v["items"][0]["song_id"].as_u64() {
            let s = db.song(id).unwrap();
            assert!([&s.genre, &s.style, &s.genre3].contains(&&style));
        }
        drop(srv);
    }

    /// RT Link demande les chansons trop proches : le fil principal répond, pour une playlist ou pour la file.
    #[test]
    fn recherches_ia_a_distance() {
        // Un compte enregistré avant cette autorisation l'a ; une fois retirée, tout est refusé.
        let ancien: RemoteUser = serde_json::from_str(r#"{ "username": "Zoé", "password": "abc" }"#).unwrap();
        assert!(ancien.ai);
        let srv = serveur(39489, &base());
        srv.state.whole().users = vec![RemoteUser { username: "Sans".into(), ai: false, ..ancien.clone() }, RemoteUser { username: "Avec".into(), ..ancien }];
        let st = srv.state.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(10));
            for a in std::mem::take(&mut st.whole().pending_ai) {
                let _ = a.done.send(match a.op {
                    AiOp::List(rev) => Ok(serde_json::json!({ "rev": rev })),
                    AiOp::Look(_) => Err((404, "perdue".into())),
                    AiOp::Wish(w) => Ok(serde_json::json!({ "who": a.who, "wish": w })),
                });
            }
        });
        let ask = serde_json::json!({ "what": "Song", "id": 4, "title": "A - B" }).to_string();
        for (m, p) in [("GET", "/api/ai/list"), ("GET", "/api/ai/look?id=1"), ("POST", "/api/ai/ask")] {
            assert_eq!(demande(39489, m, p, "Sans:abc", ask.as_bytes(), false).0, 403, "{p}");
        }
        assert_eq!(demande(39489, "GET", "/api/ai/list?rev=12", "Avec:abc", b"", false), (200, br#"{"rev":12}"#.to_vec()));
        assert_eq!(demande(39489, "GET", "/api/ai/look?id=1", "Avec:abc", b"", false).0, 404);
        let (code, body) = demande(39489, "POST", "/api/ai/ask", "Avec:abc", ask.as_bytes(), false);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!((code, v["who"].as_str(), v["wish"]["title"].as_str()), (200, Some("Avec"), Some("A - B")));
        assert_eq!(demande(39489, "POST", "/api/ai/ask", "Avec:abc", b"{}", false).0, 400);
    }

    #[test]
    fn chansons_trop_proches_demandees_a_distance() {
        let mut db = base();
        db.settings.title_sep_min = 180;
        let (a, b) = (db.songs[0].clone(), db.songs[1].clone());
        db.queue = vec![PlaylistItem::from_song(&a, 1)];
        let srv = serveur(39488, &db);
        let st = srv.state.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(10));
            for k in std::mem::take(&mut st.whole().pending_rotation) {
                let _ = k.done.send(k.want.report(&db, 1_000));
            }
        });
        let ask = |v: serde_json::Value| {
            let (code, v) = post(39488, "/api/rotation", &v);
            assert_eq!(code, 200, "{v}");
            serde_json::from_value::<crate::clash::Report>(v).unwrap()
        };
        let r = ask(serde_json::json!({}));
        assert!(r.has(a.id) && r.dated && r.at > 1_000);
        let modele = SavedPlaylist { kind: PlaylistKind::Template, items: vec![PlaylistItem::from_song(&b, 1)], ..Default::default() };
        let r = ask(serde_json::json!({ "playlist": modele, "at": 0 }));
        assert!(r.has(b.id) && !r.has(a.id) && !r.dated);
        assert!(!ask(serde_json::json!({ "playlist": modele, "at": 0, "replace": true })).has(b.id));
        assert_eq!(post(39488, "/api/rotation", &serde_json::json!({ "at": "x" })).0, 400);
    }

    #[test]
    fn modele_elabore_pour_plusieurs_jours() {
        let mut db = base();
        let ligne = PlaylistItem { uid: 1, rule: Some(Default::default()), marks: Marks { end: 180.0, ..Default::default() }, ..Default::default() };
        db.playlists.push(SavedPlaylist { id: 8, title: "Soirée".into(), kind: PlaylistKind::Template, items: vec![ligne; 3], ..Default::default() });
        let srv = serveur(39487, &db);
        suivi(&srv);
        let non = Perm { add: false, edit: false, delete: false };
        let compte = |n: &str, playlists| RemoteUser { username: n.into(), password: "x".into(), playlists, songs: non, ads: non, live: false, ai: true, news: None, only: vec![], reads: Default::default() };
        srv.state.whole().users = vec![compte("A", Perm { add: true, ..non }), compte("E", Perm { edit: true, ..non })];
        let j = |n: i64| (crate::ntp::now().date_naive() + chrono::Duration::days(n)).format("%Y-%m-%d").to_string();
        let ask = |id: u64, a: i64, b: i64| serde_json::json!({ "id": id, "start_date": j(a), "end_date": j(b), "days": [true, true, true, true, true, true, true], "start_sec": 72000 });
        let (code, v) = post(39487, "/api/playlists/batch", &ask(8, 1, 4));
        assert_eq!((code, v["ids"].as_array().unwrap().len()), (200, 4), "{v}");
        {
            let s = srv.state.whole();
            let new = &s.pending_playlists;
            assert_eq!((new.len(), s.playlists.len()), (4, 6));
            assert!(new.iter().zip(1..).all(|(p, n)| p.start_date == j(n) && p.start_minute == 1200 && p.kind == PlaylistKind::Scheduled && v["ids"][n as usize - 1] == p.id));
        }
        // Une playlist n'est pas un modèle ; une période passée ou trop longue est refusée.
        assert_eq!(post(39487, "/api/playlists/batch", &ask(7, 1, 4)).0, 404);
        assert_eq!((post(39487, "/api/playlists/batch", &ask(8, -5, -2)).0, post(39487, "/api/playlists/batch", &ask(8, 1, 300)).0), (400, 400));
        // Créer demande le droit d'ajouter ; modifier ne suffit pas.
        let par = |qui: &str| {
            let mut c = TcpStream::connect(("127.0.0.1", 39487)).unwrap();
            let b = ask(8, 1, 1).to_string();
            write!(c, "POST /api/playlists/batch HTTP/1.1\r\nHost: x\r\nAuthorization: User {qui}:x\r\nContent-Length: {}\r\n\r\n{b}", b.len()).unwrap();
            let mut out = String::new();
            c.read_to_string(&mut out).unwrap();
            out[9..12].to_string()
        };
        assert_eq!((par("A").as_str(), par("E").as_str()), ("200", "403"));
    }

    #[test]
    fn son_recu_pret_a_jouer_sans_rien_ecraser() {
        let db = base();
        let srv = serveur(39424, &db);
        let dir = std::path::PathBuf::from(srv.state.whole().voice_folder.clone());
        let _ = std::fs::remove_dir_all(&dir);
        // Une seconde de blanc, deux de son, une de blanc.
        let mut wav = std::io::Cursor::new(vec![]);
        let spec = hound::WavSpec { channels: 1, sample_rate: 44100, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::new(&mut wav, spec).unwrap();
        for i in 0..4 * 44100 {
            let on = (44100..3 * 44100).contains(&i);
            w.write_sample(if on { ((i as f32 * 0.06).sin() * 12000.0) as i16 } else { 0 }).unwrap();
        }
        w.finalize().unwrap();
        let wav = wav.into_inner();
        let envoi = |name: &str, body: &[u8]| {
            let (c, b) = demande(39424, "POST", &format!("/api/voicetracks?name={name}"), JETON, body, true);
            (c, serde_json::from_slice::<serde_json::Value>(&b).unwrap())
        };
        let (code, a) = envoi("Mon%20%C3%A9t%C3%A9.wav", &wav);
        assert_eq!((code, a["filename"].as_str()), (200, Some("Mon été.wav")));
        let it: PlaylistItem = serde_json::from_value(a["item"].clone()).unwrap();
        assert!(it.fit && std::path::Path::new(&it.path).is_file());
        assert!(it.marks.start > 0.5 && it.marks.end > it.marks.start && it.marks.end < 4.01, "{:?}", it.marks);
        assert_eq!(envoi("Mon%20%C3%A9t%C3%A9.wav", &wav).1["filename"].as_str(), Some("Mon été (2).wav"));
        // Ni programme, ni faux son, ni sortie du dossier.
        assert_eq!(envoi("x.exe", &wav).0, 400);
        assert_eq!(envoi("faux.wav", b"pas un son").0, 400);
        assert_eq!(envoi("..%2F..%2Fdehors.wav", &wav).0, 200);
        // Tout est rangé au nom de celui qui envoie ; avec le jeton seul, « admin ».
        assert!(dir.join("admin/dehors.wav").is_file() && !dir.join("admin/faux.wav").exists() && !dir.join("dehors.wav").exists());
        let droits = Perm { add: true, edit: true, delete: true };
        let compte = |n: &str| RemoteUser { username: n.into(), password: "x".into(), playlists: droits, songs: droits, ads: droits, live: true, ai: true, news: None, only: vec![], reads: Default::default() };
        srv.state.whole().users = vec![compte("Zoé: matin"), compte("Paul")];
        let de = |who: &str| {
            let (c, b) = demande(39424, "POST", "/api/voicetracks?name=info.wav&kind=File", who, &wav, false);
            assert_eq!(c, 200);
            serde_json::from_slice::<serde_json::Value>(&b).unwrap()["item"]["path"].as_str().unwrap().to_string()
        };
        srv.state.whole().upload_other_folder = dir.to_string_lossy().into();
        let paul = de("Paul:x");
        assert_eq!(std::path::Path::new(&paul), dir.join("Paul").join("info.wav"));
        // Chacun réécoute son envoi, et les autres comptes aussi ; un autre sous-dossier reste fermé.
        let lit = |who: &str, p: &str| demande(39424, "GET", &format!("/api/audio/file?path={}", crate::cuert::url_encode(p)), who, b"", false).0;
        assert_eq!((lit("Paul:x", &paul), lit(JETON, &paul)), (200, 200));
        std::fs::create_dir_all(dir.join("Privé")).unwrap();
        std::fs::copy(&paul, dir.join("Privé/info.wav")).unwrap();
        assert_ne!(lit("Paul:x", &dir.join("Privé/info.wav").to_string_lossy()), 200);
        let _ = std::fs::remove_dir_all(&dir);
        drop(srv);
    }

    #[test]
    fn dossier_au_nom_du_compte() {
        for (user, dir) in [("Zoé", "Zoé"), ("田中さん", "田中さん"), ("a/b\\c:d", "a-b-c-d"), ("..", "Compte"), (" Paul. ", "Paul"), ("con", "Compte con"), ("LPT1.x", "Compte LPT1.x"), ("", "Compte"), ("Commun", "Commun"), ("coma", "coma")] {
            assert_eq!(user_folder(user), dir);
        }
    }

    fn son(path: &std::path::Path, secs: u32, hz: f32) {
        let spec = hound::WavSpec { channels: 2, sample_rate: 22050, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(path, spec).unwrap();
        for i in 0..secs * 22050 {
            let t = i as f32 / 22050.0;
            // Un battement par demi-seconde, pour voir et entendre le calage.
            let v = (t * hz * std::f32::consts::TAU).sin() * 9000.0 * (1.0 - (t * 2.0).fract()).powi(2);
            w.write_sample(v as i16).unwrap();
            w.write_sample(v as i16).unwrap();
        }
        w.finalize().unwrap();
    }

    #[test]
    fn sons_envoyes() {
        use crate::files::Lookup;
        let dir = std::env::temp_dir().join(format!("rtone-sons-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (wav, txt) = (dir.join("Été à deux.wav"), dir.join("privé.txt"));
        son(&wav, 1, 440.0);
        std::fs::write(&txt, "secret").unwrap();
        let full = wav.to_string_lossy().to_string();

        // Base importée de MB Studio : un nom seul, retrouvé par l'index des dossiers musicaux.
        assert_eq!(locate_in("Été à deux.wav", |_| Lookup::Found(full.clone())), Some(full.clone()));
        assert_eq!(locate_in("Z:\\Ancien\\Été à deux.wav", |_| Lookup::Found(full.clone())), Some(full.clone()));
        assert_eq!(locate_in("absent.wav", |_| Lookup::Absent), None);
        assert_eq!(locate_in("", |_| Lookup::Found(full.clone())), None);

        let mut db = base();
        db.songs[0].path = full.clone();
        db.songs[1].path = "Absent de partout.mp3".into();
        let (id, lost) = (db.songs[0].id, db.songs[1].id);
        let line = |path: &std::path::Path| PlaylistItem { path: path.to_string_lossy().into(), ..Default::default() };
        db.playlists[0].items = vec![line(&wav), line(&txt)];
        let _srv = serveur(39427, &db);
        let get = |path: &str| demande(39427, "GET", path, JETON, b"", false);
        let whole = std::fs::read(&wav).unwrap();
        assert_eq!(get(&format!("/api/audio/{id}")), (200, whole.clone()));
        let (code, body) = get(&format!("/api/audio/{lost}"));
        assert_eq!(code, 404);
        assert!(String::from_utf8_lossy(&body).contains("Absent de partout.mp3"));

        let ask = |p: &str| get(&format!("/api/audio/file?path={}", p.bytes().map(|b| format!("%{b:02X}")).collect::<String>()));
        assert_eq!(ask(&full), (200, whole.clone()));
        assert_eq!(ask(&txt.to_string_lossy()).0, 415);
        std::fs::copy(&wav, dir.join("autre.wav")).unwrap();
        assert_eq!(ask(&dir.join("autre.wav").to_string_lossy()).0, 404, "un fichier hors des playlists ne s'envoie pas");

        // Reprise d'un envoi coupé.
        let mut c = TcpStream::connect(("127.0.0.1", 39427)).unwrap();
        write!(c, "GET /api/audio/{id} HTTP/1.1\r\nAuthorization: Bearer {JETON}\r\nRange: bytes=1000-\r\n\r\n").unwrap();
        let mut out = vec![];
        c.read_to_end(&mut out).unwrap();
        assert!(out.starts_with(b"HTTP/1.1 206") && out.ends_with(&whole[1000..]));
        assert!(String::from_utf8_lossy(&out).contains(&format!("Content-Range: bytes 1000-{}/{}", whole.len() - 1, whole.len())));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Une fiche complète : lue par tous, modifiée avec le droit sur les chansons, sans toucher au reste.
    #[test]
    fn fiches_completes() {
        let dir = std::env::temp_dir().join(format!("rtone-fiches-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.wav"), dir.join("Pris - Déjà.wav"));
        son(&a, 1, 440.0);
        son(&b, 1, 440.0);
        let mut db = base();
        let id = db.songs[0].id;
        (db.songs[0].path, db.songs[0].plays, db.songs[0].last_play) = (a.to_string_lossy().into(), 12, 777);
        db.jingles = vec![Jingle { id: 5, title: "Top".into(), path: b.to_string_lossy().into(), ..Default::default() }];
        let srv = serveur(39428, &db);
        srv.state.whole().users = vec![RemoteUser { username: "L".into(), password: "x".into(), playlists: Perm::default(), songs: Perm { add: false, edit: false, delete: false }, ads: Perm::default(), live: false, ai: true, news: None, only: vec![], reads: Default::default() }];
        let url = format!("/api/songs/{id}");
        let (code, body) = demande(39428, "GET", &url, "L:x", b"", false);
        let mut fiche: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!((code, fiche["plays"].as_u64(), fiche["days"].as_array().unwrap().len()), (200, Some(12), 7));

        (fiche["title"], fiche["artist"], fiche["plays"], fiche["marks"]["intro"]) = ("Déjà".into(), "Pris".into(), 0.into(), 0.4.into());
        let envoi = |f: &serde_json::Value, rename: bool| serde_json::json!({ "sheet": f, "rename": rename });
        assert_eq!(demande(39428, "POST", &url, "L:x", envoi(&fiche, false).to_string().as_bytes(), false).0, 403);
        let (code, v) = post(39428, &url, &envoi(&fiche, false));
        assert_eq!((code, v["title"].as_str(), v["plays"].as_u64(), v["last_play"].as_i64(), v["points"].as_str()), (200, Some("Déjà"), Some(12), Some(777), Some("Done")));
        // Un nom déjà pris n'est pas écrasé, et rien n'est enregistré ; un nom libre est donné.
        assert_eq!((post(39428, &url, &envoi(&fiche, true)).0, a.is_file()), (409, true));
        fiche["title"] = "Libre ?".into();
        let (code, v) = post(39428, &url, &envoi(&fiche, true));
        assert!(code == 200 && !a.exists() && v["path"].as_str().unwrap().ends_with("Pris - Libre -.wav") && dir.join("Pris - Libre -.wav").is_file(), "{v}");
        // Un fichier du PC que RT One n'a pas envoyé lui-même ne se glisse pas dans une fiche.
        fiche["path"] = b.to_string_lossy().to_string().into();
        assert_eq!(post(39428, &url, &envoi(&fiche, false)).0, 400);

        let mut j: serde_json::Value = serde_json::from_slice(&demande(39428, "GET", "/api/jingles/5", "L:x", b"", false).1).unwrap();
        j["family"] = "Tops".into();
        assert_eq!(post(39428, "/api/jingles/5", &envoi(&j, false)).1["family"].as_str(), Some("Tops"));
        assert_eq!(post(39428, "/api/jingles/6", &envoi(&j, false)).0, 404);
        // Changée ailleurs entre-temps : seuls les champs modifiés ici passent ; le même champ des deux côtés est refusé.
        let (_, vue) = post(39428, "/api/jingles/5", &envoi(&j, false));
        let mut autre = vue.clone();
        (autre["comment"], autre["volume"]) = ("du studio".into(), 80.into());
        post(39428, "/api/jingles/5", &envoi(&autre, false));
        let mut moi = vue.clone();
        moi["family"] = "Virgules".into();
        let avec = |f: &serde_json::Value, force: bool| serde_json::json!({ "sheet": f, "old": vue, "force": force });
        let (code, v) = post(39428, "/api/jingles/5", &avec(&moi, false));
        assert_eq!((code, v["family"].as_str(), v["comment"].as_str(), v["volume"].as_u64()), (200, Some("Virgules"), Some("du studio"), Some(80)));
        moi["volume"] = 60.into();
        let (code, v) = post(39428, "/api/jingles/5", &avec(&moi, false));
        assert_eq!((code, v["both"][0].as_str(), v["sheet"]["volume"].as_u64()), (409, Some("volume"), Some(80)));
        assert_eq!(post(39428, "/api/jingles/5", &avec(&moi, true)).1["volume"].as_u64(), Some(60));
        let s = srv.state.whole();
        assert_eq!((s.pending_songs.len(), s.pending_songs[0].title.as_str(), s.pending_jingles.len()), (1, "Libre ?", 1));
        assert_eq!(s.base.song(id).unwrap().title, "Libre ?");
        drop(s);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Chansons ajoutées, remplacées, modifiées et supprimées à distance, chacune avec son autorisation.
    #[test]
    fn base_de_chansons_a_distance() {
        let dir = std::env::temp_dir().join(format!("rtone-ajouts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.wav");
        son(&a, 1, 440.0);
        let sound = std::fs::read(&a).unwrap();
        let mut db = base();
        db.songs[1].marks.intro = 5.0;
        let (old, mixed) = (db.songs[0].clone(), db.songs[1].id);
        let srv = serveur(39431, &db);
        srv.state.whole().upload_music_folder = dir.to_string_lossy().into();
        let non = Perm { add: false, edit: false, delete: false };
        srv.state.whole().users = [("Ajout", Perm { add: true, ..non }), ("Fiches", Perm { edit: true, ..non }), ("Rien", non)]
            .map(|(n, songs)| RemoteUser { username: n.into(), password: "x".into(), playlists: Perm::default(), songs, ads: non, live: true, ai: true, news: None, only: vec![], reads: Default::default() })
            .into();
        // Joue le fil principal, qui a la vraie base.
        let st = srv.state.clone();
        std::thread::spawn(move || {
            let mut db = db;
            loop {
                std::thread::sleep(Duration::from_millis(5));
                let asks = std::mem::take(&mut st.whole().pending_lib);
                for a in asks {
                    a.taken.store(true, Ordering::Relaxed);
                    let ids = match a.op {
                        LibOp::Look(l) => l,
                        LibOp::Cue(l) => {
                            let run = CueRun { run: 7, busy: true, total: l.len(), ids: l.clone(), ..Default::default() };
                            st.whole().cue = run;
                            l
                        }
                        LibOp::Add { song, replace } => {
                            let id = replace.unwrap_or_else(|| db.new_id());
                            match db.song_mut(id) {
                                Some(s) => *s = crate::dupes::replaced(s, &song),
                                None => db.songs.push(Song { id, ..*song }),
                            }
                            vec![id]
                        }
                        LibOp::Edit { ids, set } => {
                            db.songs.iter_mut().filter(|s| ids.contains(&s.id)).for_each(|s| *s = with_fields(s, &set, 30).unwrap());
                            ids
                        }
                        LibOp::Delete(l) => {
                            db.songs.retain(|s| !l.contains(&s.id));
                            vec![]
                        }
                    };
                    let _ = a.done.send(db.songs.iter().filter(|s| ids.contains(&s.id)).cloned().collect());
                }
            }
        });
        let add = |who: &str, more: &str| {
            let (code, body) = demande(39431, "POST", &format!("/api/library/add?name=Zo%C3%A9%20%26%20Co%20-%20%C3%89t%C3%A9%202024.wav{more}"), who, &sound, false);
            (code, serde_json::from_slice::<serde_json::Value>(&body).unwrap())
        };
        assert_eq!((add("Rien:x", "").0, add("Fiches:x", "").0, add("Ajout:x", "&replace=1").0), (403, 403, 403));
        let (code, v) = add("Ajout:x", "&key=k1");
        assert_eq!((code, v["artist"].as_str(), v["title"].as_str(), v["year"].as_i64(), v["points"].as_str()), (200, Some("Zoé & Co"), Some("Été"), Some(2024), Some("Todo")), "{v}");
        assert!(v["path"].as_str().unwrap().ends_with("Zoé & Co - Été 2024.wav") && v["added"].as_i64().unwrap() > 0);
        let id = v["id"].as_u64().unwrap();
        // Réponse perdue, envoi répété : la même chanson, et aucun fichier de plus.
        assert_eq!((add("Ajout:x", "&key=k1").1["id"].as_u64(), std::fs::read_dir(dir.join("Ajout")).unwrap().count()), (Some(id), 1));
        assert_eq!(demande(39431, "GET", &format!("/api/audio/{id}"), JETON, b"", false).0, 200);
        // Remplacée : la fiche reste, avec le nouveau fichier.
        let (code, v) = add(JETON, &format!("&replace={}", old.id));
        assert_eq!((code, v["id"].as_u64(), v["title"].as_str()), (200, Some(old.id), Some(old.title.as_str())));
        assert!(v["path"].as_str().unwrap().ends_with("Zoé & Co - Été 2024.wav") && v["path"].as_str().unwrap().contains("admin"));
        // Fichier illisible : rien ne reste sur le disque.
        assert_eq!((demande(39431, "POST", "/api/library/add?name=x.mp3", JETON, b"rien", false).0, std::fs::read_dir(dir.join("admin")).unwrap().count()), (400, 1));

        let ask = |who: &str, path: &str, v: serde_json::Value| {
            let (code, body) = demande(39431, "POST", path, who, v.to_string().as_bytes(), false);
            (code, serde_json::from_slice::<serde_json::Value>(&body).unwrap())
        };
        let set = serde_json::json!({ "ids": [id, old.id], "set": { "genre": "Pop", "rating": 9, "hitlist": true, "hit_days": 10 } });
        assert_eq!(ask("Ajout:x", "/api/library/edit", set.clone()).0, 403);
        let (code, v) = ask("Fiches:x", "/api/library/edit", set);
        assert_eq!((code, v.as_array().unwrap().len()), (200, 2));
        assert!(v.as_array().unwrap().iter().all(|s| s["genre"] == "Pop" && s["rating"] == 9 && s["hit_until"].as_str().unwrap().len() == 10));
        for bad in [serde_json::json!({ "path": "C:/x" }), serde_json::json!({ "year": "x" })] {
            assert_eq!(ask("Fiches:x", "/api/library/edit", serde_json::json!({ "ids": [id], "set": bad })).0, 400);
        }
        // CueRT : demande d'abord si des points existent, part une seule fois, et rend les fiches changées.
        let cue = |who: &str, sure: bool| ask(who, "/api/library/cuert", serde_json::json!({ "ids": [id, mixed, 999999], "sure": sure }));
        assert_eq!(cue("Ajout:x", true).0, 403);
        let (code, v) = cue("Fiches:x", false);
        assert_eq!((code, v["existing"].as_u64(), v["run"].as_u64()), (200, Some(1), Some(0)), "{v}");
        let (code, v) = cue("Fiches:x", true);
        assert_eq!((code, v["run"].as_u64(), v["total"].as_u64()), (200, Some(7), Some(2)), "{v}");
        assert_eq!(cue("Fiches:x", true).0, 409);
        let suite = |from: u32| serde_json::from_slice::<serde_json::Value>(&demande(39431, "GET", &format!("/api/library/cuert?from={from}"), "Rien:x", b"", false).1).unwrap();
        assert_eq!((suite(0)["songs"].as_array().unwrap().len(), suite(1)["songs"].as_array().unwrap().len(), suite(2)["next"].as_u64()), (2, 1, Some(2)));
        // Liste CSV : celle de RT One, relisible par lui.
        let (code, body) = demande(39431, "GET", "/api/library/csv", "Rien:x", b"", false);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let back = crate::csv_io::parse_native_csv(v["text"].as_str().unwrap().as_bytes(), 2.0).unwrap();
        assert_eq!((code, v["count"].as_u64(), back.iter().any(|s| s.artist == "Zoé & Co")), (200, Some(back.len() as u64), true));
        assert_eq!(ask("Fiches:x", "/api/library/delete", serde_json::json!({ "ids": [id] })).0, 403);
        assert_eq!(ask(JETON, "/api/library/delete", serde_json::json!({ "ids": [id] })).0, 200);
        assert_eq!(ask("Rien:x", "/api/library/look", serde_json::json!({ "ids": [id, old.id] })).1.as_array().unwrap().len(), 1);
        assert_eq!(demande(39431, "GET", &format!("/api/songs/{id}"), JETON, b"", false).0, 404);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Serveur de démonstration, pour essayer le compagnon à la main :
    /// `cargo test serveur_demo -- --ignored --nocapture` (port 39420, jeton « essai », 10 minutes).
    #[test]
    #[ignore]
    fn serveur_demo() {
        let mut db = base();
        // Des noms sans dossier, comme dans une base importée. RT_SONS : dossier de vrais sons à utiliser.
        let dir = std::env::var_os("RT_SONS").map(std::path::PathBuf::from).unwrap_or_else(|| {
            let d = std::env::temp_dir().join("rtone-demo-sons");
            std::fs::create_dir_all(&d).unwrap();
            for i in 0..12 {
                son(&d.join(format!("demo {i:02}.wav")), 60, 220.0 + 55.0 * i as f32);
            }
            d
        });
        let mut names: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().filter(|e| audio_type(&e.path().to_string_lossy()).is_some()).map(|e| e.path()).collect();
        names.sort();
        crate::audio::set_search_dirs(vec![dir.to_string_lossy().into()]);
        for (s, p) in db.songs.iter_mut().zip(names.iter().cycle()) {
            s.path = p.file_name().unwrap().to_string_lossy().into();
            let end = crate::audio::quick_duration(&p.to_string_lossy()).unwrap_or(60.0);
            s.marks = Marks { start: 0.5, intro: 8.0, refrain_in: 20.0, refrain_out: 32.0, outro: end - 12.0, end: end - 5.0, ..Default::default() };
            s.fade_out = 4.0;
        }
        db.settings.action_sets = vec![ActionSet { id: 5, name: "Début de l'émission".into(), list: vec![] }, ActionSet { id: 6, name: "Lampe ON AIR".into(), list: vec![] }];
        let songs = db.songs.clone();
        db.playlists = [("MATINALE", 6 * 60, "Réveil en musique"), ("MIDI", 12 * 60, ""), ("NUIT", 23 * 60, "")]
            .iter()
            .enumerate()
            .map(|(i, (t, m, c))| SavedPlaylist {
                id: 9000 + i as u64,
                title: t.to_string(),
                comment: c.to_string(),
                start_minute: *m,
                items: songs.iter().skip(i * 12).take(12).enumerate().map(|(k, s)| PlaylistItem::from_song(s, 1 + k as u64)).collect(),
                ..Default::default()
            })
            .collect();
        let slot = PlaylistItem { title: "Chanson aléatoire".into(), marks: Marks { end: 180.0, ..Default::default() }, rule: Some(Default::default()), ..Default::default() };
        let items = (1..=6).map(|uid| PlaylistItem { uid, ..slot.clone() }).collect();
        db.playlists.push(SavedPlaylist { id: 9010, title: "Modèle du soir".into(), kind: PlaylistKind::Template, items, ..Default::default() });
        let hier = (crate::ntp::now().date_naive() - chrono::Duration::days(1)).format("%Y-%m-%d").to_string();
        for (id, title) in [(9020, "Spécial Noël"), (9021, "Matinale du jour")] {
            db.playlists.push(SavedPlaylist { id, title: title.into(), start_minute: 480, start_date: hier.clone(), ..Default::default() });
        }
        crate::bin::sweep(&mut db, crate::ntp::now().date_naive(), |_| false);
        let day = |n: i64| (crate::ntp::now().date_naive() + chrono::Duration::days(n)).format("%Y-%m-%d").to_string();
        for (name, titles) in [("Agenda du week-end", vec!["Marché de Noël", "Concert au centre culturel", "Brocante du dimanche"]), ("Flash info du matin", vec!["Travaux"])] {
            let id = db.add_bulletin(name);
            for (i, t) in titles.into_iter().enumerate() {
                let sid = db.new_id();
                let story = crate::news::Story { id: sid, title: t.into(), path: names[i].to_string_lossy().into(), duration: 60.0, from_date: day(2 * i as i64 - 2), to_date: day(6), ..Default::default() };
                db.bulletins.iter_mut().find(|b| b.id == id).unwrap().stories.push(story);
            }
        }
        db.bulletins[0].stories[0].days = vec![false, false, true, false, false, true, true];
        let srv = serveur(39420, &db);
        suivi(&srv);
        let mut s = srv.state.whole();
        let non = Perm { add: false, edit: false, delete: false };
        s.users = [("Zoé", Perm::default(), non), ("Lecteur", non, non), ("Créateur", Perm { add: true, ..non }, non), ("Fiches", non, Perm::default())]
            .map(|(n, playlists, songs)| RemoteUser { username: n.into(), password: "été".into(), playlists, songs, ads: non, live: false, ai: true, news: None, only: vec![], reads: Default::default() })
            .into();
        s.news = db.bulletins.clone();
        s.status = RemoteStatus {
            station: "Radio Démo".into(),
            mode: "Automatique".into(),
            current_title: PlaylistItem::from_song(&songs[3], 0).title,
            current_pos: 62.0,
            current_len: 214.0,
            queue_len: 14,
            encoders_active: 2,
            encoders_total: 4,
            encoders_bad: false,
            logger_active: true,
            updated_at: "20:30:00".into(),
            notices: vec![crate::command::Notice { id: 1, text: "Reprise de l'antenne dans".into(), left: Some(90) }],
            ..Default::default()
        };
        drop(s);
        db.queue = songs.iter().take(8).enumerate().map(|(i, s)| PlaylistItem::from_song(s, 500 + i as u64)).collect();
        // Comme le fil principal : ce qui est reçu passe dans le catalogue.
        for _ in 0..3000 {
            std::thread::sleep(Duration::from_millis(200));
            let mut s = srv.state.whole();
            for a in std::mem::take(&mut s.pending_rotation) {
                let _ = a.done.send(a.want.report(&db, crate::ntp::now().timestamp()));
            }
            let news = std::mem::take(&mut s.pending_news);
            if !news.is_empty() {
                drop(s);
                db.news_serve(&srv.state, news, 0);
                s = srv.state.whole();
            }
            if !s.pending_playlists.is_empty() || !s.pending_deletes.is_empty() {
                s.pending_playlists.clear();
                s.pending_deletes.clear();
                db.playlists = s.playlists.clone();
                s.catalog = Arc::new(build_catalog(&db));
            }
        }
    }
}
