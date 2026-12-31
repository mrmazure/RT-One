//! Mots de passe chiffrés dans les fichiers de RT One (encodeurs, FTP, comptes et jeton de contrôle à distance, clés d'IA).
//!
//! La clé est rangée dans le coffre du système : Gestionnaire d'identification sous Windows, Trousseau sous macOS,
//! Secret Service (GNOME, KDE) sous Linux. Sans coffre, ou avec un coffre fermé, rien n'est perdu : un mot de passe
//! nouveau reste écrit en clair, comme avant, et un mot de passe illisible garde sa forme chiffrée dans le fichier.

use crate::guard::Whole;
use crate::model::Settings;
use crate::streaming::WebcastCfg;
use crate::{ftp::FtpCfg, model::Database};
use base64::{engine::general_purpose::STANDARD, Engine};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305, NONCE_LEN};
use ring::rand::{SecureRandom, SystemRandom};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// Début de tout mot de passe chiffré.
const MARK: &str = "rtone-chiffre:1:";

type Key = [u8; 32];

/// Textes chiffrés que ce PC n'a pas pu lire, par endroit : remis tels quels dans le fichier tant qu'un nouveau mot
/// de passe n'est pas entré.
static UNREAD: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

fn random<const N: usize>() -> Option<[u8; N]> {
    let mut b = [0; N];
    SystemRandom::new().fill(&mut b).ok()?;
    Some(b)
}

/// La clé de ce PC, créée la première fois.
fn vault(name: &str) -> Result<Key, String> {
    let e = keyring::Entry::new("RT One", name).map_err(|e| e.to_string())?;
    let read = || e.get_password().map(|t| STANDARD.decode(t).ok().and_then(|b| Key::try_from(b).ok()));
    match read() {
        Ok(Some(k)) => return Ok(k),
        Ok(None) => return Err("clé illisible".into()),
        Err(keyring::Error::NoEntry) => {}
        Err(e) => return Err(e.to_string()),
    }
    let k: Key = random().ok_or("aucun nombre au hasard")?;
    e.set_password(&STANDARD.encode(k)).map_err(|e| e.to_string())?;
    // Relue avant de servir : une clé mal rangée rendrait tous les mots de passe illisibles.
    match read() {
        Ok(Some(back)) if back == k => Ok(k),
        _ => Err("la clé n'a pas été gardée".into()),
    }
}

#[cfg(not(test))]
fn from_vault() -> Result<Key, String> {
    vault("cle-des-mots-de-passe")
}

/// Les tests ne touchent pas au vrai coffre.
#[cfg(test)]
fn from_vault() -> Result<Key, String> {
    Ok([7; 32])
}

static KEY: OnceLock<Option<Key>> = OnceLock::new();
/// Le coffre n'a pas répondu à temps, même s'il l'a fait depuis : les mots de passe déjà cherchés restent à remettre (`fill`).
static LATE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn late() -> bool {
    LATE.load(std::sync::atomic::Ordering::Relaxed)
}

fn ask() -> Option<Key> {
    from_vault().inspect_err(|e| crate::logger::log("WARN", &format!("Coffre du système indisponible, mots de passe non chiffrés : {e}"))).ok()
}

#[cfg(any(not(target_os = "macos"), test))]
fn key() -> Option<&'static Key> {
    KEY.get_or_init(ask).as_ref()
}

/// Après une mise à jour, macOS demande s'il faut ouvrir le Trousseau, et ne répond qu'une fois quelqu'un passé devant
/// l'écran : l'antenne ne l'attend pas. Passé ce délai, `waiting` est vrai jusqu'à la réponse.
#[cfg(all(target_os = "macos", not(test)))]
fn key() -> Option<&'static Key> {
    static ASKED: std::sync::Once = std::sync::Once::new();
    ASKED.call_once(|| {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = KEY.set(ask());
            let _ = tx.send(());
        });
        LATE.store(rx.recv_timeout(std::time::Duration::from_secs(2)).is_err(), std::sync::atomic::Ordering::Relaxed);
    });
    KEY.get()?.as_ref()
}

/// Le coffre n'a pas encore répondu. Toujours faux ailleurs que sur Mac.
pub fn waiting() -> bool {
    cfg!(all(target_os = "macos", not(test))) && KEY.get().is_none()
}

/// Le coffre a enfin répondu : remet les mots de passe à leur place, sauf ceux entrés entre-temps.
pub fn fill(db: &mut Database) {
    fill_with(db, key);
}

fn fill_with(db: &mut Database, key: impl Fn() -> Option<&'static Key>) {
    let mut unread = UNREAD.lock().unwrap_or_else(|e| e.into_inner());
    let Some(unread) = unread.as_mut() else { return };
    each(&mut db.settings, &mut db.webcast, &mut db.ftp, |at, s| {
        if s.is_empty() {
            if let Some(t) = unread.get(&at).and_then(|old| open(key()?, old)) {
                *s = t;
                unread.remove(&at);
            }
        } else {
            unread.remove(&at);
        }
    });
}

fn cipher(k: &Key) -> Option<LessSafeKey> {
    Some(LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, k).ok()?))
}

fn seal(k: &Key, text: &str) -> Option<String> {
    let nonce: [u8; NONCE_LEN] = random()?;
    let mut data = text.as_bytes().to_vec();
    cipher(k)?.seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::empty(), &mut data).ok()?;
    Some(format!("{MARK}{}", STANDARD.encode([&nonce[..], &data].concat())))
}

fn open(k: &Key, text: &str) -> Option<String> {
    let mut data = STANDARD.decode(text.strip_prefix(MARK)?).ok()?;
    if data.len() < NONCE_LEN {
        return None;
    }
    let mut body = data.split_off(NONCE_LEN);
    let nonce = Nonce::try_assume_unique_for_key(&data).ok()?;
    let clear = cipher(k)?.open_in_place(nonce, Aad::empty(), &mut body).ok()?;
    String::from_utf8(clear.to_vec()).ok()
}

/// Sépare un nom de son numéro, quand deux mots de passe portent le même.
const TWIN: &str = "|×";

/// Chaque mot de passe, avec un nom qui le désigne.
fn each(st: &mut Settings, web: &mut WebcastCfg, ftp: &mut FtpCfg, mut give: impl FnMut(String, &mut String)) {
    // Deux encodeurs vers le même serveur ont le même nom : le second est numéroté, le premier garde celui de toujours.
    let mut seen: HashMap<String, u32> = HashMap::new();
    let mut f = |at: String, s: &mut String| {
        let n = seen.entry(at.clone()).or_default();
        *n += 1;
        let at = if *n > 1 { format!("{at}{TWIN}{n}") } else { at };
        give(at, s);
    };
    for e in &mut web.encoders {
        let at = format!("{}|{}|{}|{}", e.host, e.port, e.mount, e.stream_id);
        f(format!("source|{at}"), &mut e.password);
        f(format!("admin|{at}"), &mut e.admin_password);
    }
    f(format!("ftp|{}|{}", ftp.host, ftp.user), &mut ftp.password);
    f("jeton".into(), &mut st.remote.token);
    for p in crate::ai::Provider::ALL {
        f(format!("ia|{}", p.label()), &mut st.ai.account_mut(p).key);
    }
    for u in &mut st.remote.users {
        f(format!("compte|{}", u.username), &mut u.password);
    }
}

/// Avant d'écrire : chiffre les mots de passe de cette copie.
pub fn hide(st: &mut Settings, web: &mut WebcastCfg, ftp: &mut FtpCfg) {
    let unread = UNREAD.lock().unwrap_or_else(|e| e.into_inner());
    each(st, web, ftp, |at, s| {
        if s.is_empty() {
            if let Some(old) = unread.as_ref().and_then(|m| m.get(&at)) {
                s.clone_from(old);
            }
        } else if !s.starts_with(MARK) {
            if let Some(t) = key().and_then(|k| seal(k, s)) {
                *s = t;
            }
        }
    });
}

/// Mots de passe d'une base ouverte, prêts à partir vers un autre PC : protégés par `pass` et non par la clé de ce PC.
pub fn pack(db: &Database, pass: &str) -> Option<Vec<u8>> {
    let (mut st, mut web, mut ftp) = (db.settings.clone(), db.webcast.clone(), db.ftp.clone());
    let mut all = HashMap::new();
    each(&mut st, &mut web, &mut ftp, |at, s| {
        if !s.is_empty() && !s.starts_with(MARK) {
            all.insert(at, std::mem::take(s));
        }
    });
    let salt: [u8; 16] = random()?;
    let data = seal(&stretch_key(pass, &salt, ROUNDS)?, &serde_json::to_string(&all).ok()?)?;
    serde_json::to_vec(&Packed { salt: STANDARD.encode(salt), rounds: ROUNDS, data }).ok()
}

/// Ouvre ce que `pack` a fait. `None` : mauvais mot de passe.
pub fn unpack(bytes: &[u8], pass: &str) -> Option<HashMap<String, String>> {
    let p: Packed = serde_json::from_slice(bytes).ok()?;
    let k = stretch_key(pass, &STANDARD.decode(&p.salt).ok()?, p.rounds)?;
    serde_json::from_str(&open(&k, &p.data)?).ok()
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Packed {
    salt: String,
    rounds: u32,
    data: String,
}

const ROUNDS: u32 = 600_000;

/// Clé tirée d'un mot de passe, lente à calculer exprès : essayer des milliers de mots de passe prendrait trop de temps.
fn stretch_key(pass: &str, salt: &[u8], rounds: u32) -> Option<Key> {
    let mut k = [0; 32];
    let n = std::num::NonZeroU32::new(rounds.min(10_000_000))?;
    ring::pbkdf2::derive(ring::pbkdf2::PBKDF2_HMAC_SHA256, n, salt, pass.as_bytes(), &mut k);
    Some(k)
}

/// Remet en clair les mots de passe d'une base importée : ceux de `sent`, sinon avec la clé de ce PC.
/// Rend ceux qui restent illisibles.
pub fn adopt(db: &mut Database, sent: &HashMap<String, String>) -> HashMap<String, String> {
    let mut lost = HashMap::new();
    each(&mut db.settings, &mut db.webcast, &mut db.ftp, |at, s| {
        // Une archive plus ancienne ne numérote pas les encodeurs jumeaux.
        if let Some(t) = sent.get(&at).or_else(|| sent.get(at.rsplit_once(TWIN)?.0)) {
            s.clone_from(t);
        } else if s.starts_with(MARK) {
            match key().and_then(|k| open(k, s)) {
                Some(t) => *s = t,
                None => drop(lost.insert(at, std::mem::take(s))),
            }
        }
    });
    lost
}

/// Après avoir lu : remet les mots de passe en clair, en mémoire seulement.
pub fn show(db: &mut Database) {
    show_with(db, key);
}

fn show_with(db: &mut Database, key: impl Fn() -> Option<&'static Key>) {
    let mut lost = HashMap::new();
    each(&mut db.settings, &mut db.webcast, &mut db.ftp, |at, s| {
        if s.starts_with(MARK) {
            match key().and_then(|k| open(k, s)) {
                Some(t) => *s = t,
                None => drop(lost.insert(at, std::mem::take(s))),
            }
        }
    });
    if !lost.is_empty() && !waiting() {
        crate::logger::log("ERROR", &format!("{} mot(s) de passe illisible(s) : à entrer de nouveau", lost.len()));
    }
    *UNREAD.lock().unwrap_or_else(|e| e.into_inner()) = Some(lost);
}

/// Garde tels quels, dans le fichier, les mots de passe illisibles d'une base importée.
pub fn keep_unread(lost: HashMap<String, String>) {
    *UNREAD.lock().unwrap_or_else(|e| e.into_inner()) = Some(lost);
}

/// Le coffre du système manque : les mots de passe sont écrits en clair.
pub fn in_clear() -> bool {
    key().is_none() && !waiting()
}

/// Nombre de mots de passe que ce PC n'a pas pu lire au démarrage.
pub fn unread() -> usize {
    UNREAD.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map_or(0, HashMap::len)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::RemoteUser;
    use crate::streaming::EncoderCfg;

    /// Le vrai coffre de ce PC, avec une clé d'essai retirée ensuite :
    /// cargo test vrai_coffre -- --ignored
    #[test]
    #[ignore]
    fn vrai_coffre() {
        let name = "essai-des-tests";
        let k = vault(name).unwrap();
        assert_eq!(vault(name), Ok(k), "la même clé est rendue");
        keyring::Entry::new("RT One", name).unwrap().delete_credential().unwrap();
        assert_ne!(vault(name), Ok(k));
        keyring::Entry::new("RT One", name).unwrap().delete_credential().unwrap();
    }

    #[test]
    fn chiffre_puis_relu() {
        let (k, other): (Key, Key) = ([1; 32], [2; 32]);
        for t in ["a", "été:c#d/é %41", MARK, "🎙"] {
            let (a, b) = (seal(&k, t).unwrap(), seal(&k, t).unwrap());
            assert!(a != b && a.starts_with(MARK), "jamais deux fois le même texte chiffré");
            assert_eq!(open(&k, &a).as_deref(), Some(t));
            assert_eq!(open(&other, &a), None);
            assert_eq!(open(&k, &a[..a.len() - 5]), None);
        }
        assert_eq!((open(&k, "en clair"), open(&k, MARK)), (None, None));
    }

    /// Deux encodeurs du même serveur et du même point de montage gardent chacun leur mot de passe.
    #[test]
    fn encodeurs_jumeaux() {
        let enc = |p: &str| EncoderCfg { host: "a.be".into(), password: p.into(), ..Default::default() };
        let mut db = Database::default();
        db.webcast.encoders = vec![enc("un"), enc("deux")];
        let sent = unpack(&pack(&db, "x").unwrap(), "x").unwrap();
        db.webcast.encoders.iter_mut().for_each(|e| e.password.clear());
        adopt(&mut db, &sent);
        assert_eq!(db.webcast.encoders.iter().map(|e| e.password.as_str()).collect::<Vec<_>>(), ["un", "deux"]);
    }

    /// D'un PC à l'autre : la clé n'est pas la même, le mot de passe choisi suffit.
    #[test]
    fn vers_un_autre_pc() {
        let mut db = Database::default();
        db.webcast.encoders = vec![EncoderCfg { host: "a.be".into(), password: "source1".into(), ..Default::default() }];
        (db.ftp.host, db.ftp.password) = ("ftp.be".into(), "ftp1".into());
        let sent = pack(&db, "été 2026").unwrap();
        assert!(!String::from_utf8_lossy(&sent).contains("source1"));
        assert!(unpack(&sent, "ete 2026").is_none() && unpack(b"{}", "x").is_none());
        // Dans l'archive, ils sont chiffrés avec la clé de l'autre PC.
        let far = |t: &str| seal(&[9; 32], t).unwrap();
        (db.webcast.encoders[0].password, db.ftp.password) = (far("source1"), far("ftp1"));
        let mut other = db.clone();
        assert!(adopt(&mut other, &unpack(&sent, "été 2026").unwrap()).is_empty());
        assert_eq!((other.webcast.encoders[0].password.as_str(), other.ftp.password.as_str()), ("source1", "ftp1"));
        assert_eq!(adopt(&mut db, &HashMap::new()).len(), 2, "sans eux : à entrer de nouveau");
        assert!(db.ftp.password.is_empty());
    }

    /// Un seul test : ce qui n'a pas pu être lu est commun à tout le programme.
    #[test]
    fn base_entiere_et_coffre_absent() {
        let mut db = Database::default();
        db.webcast.encoders = vec![EncoderCfg { host: "a.be".into(), password: "source1".into(), admin_password: "admin1".into(), ..Default::default() }];
        (db.ftp.host, db.ftp.password) = ("ftp.be".into(), "ftp1".into());
        db.settings.remote.token = "jeton1".into();
        db.settings.ai.gemini.key = "cle-ia1".into();
        db.settings.remote.users = vec![RemoteUser { username: "Zoé".into(), password: "zoe1".into(), ..Default::default() }];
        let clear = serde_json::to_string(&db).unwrap();
        let hidden = |db: &Database| {
            let mut c = db.clone();
            hide(&mut c.settings, &mut c.webcast, &mut c.ftp);
            c
        };
        let disk = hidden(&db);
        let text = serde_json::to_string(&disk).unwrap();
        for p in ["source1", "admin1", "ftp1", "jeton1", "zoe1", "cle-ia1"] {
            assert!(clear.contains(p) && !text.contains(p), "{p}");
        }
        let mut back = disk.clone();
        show_with(&mut back, key);
        assert_eq!((serde_json::to_string(&back).unwrap(), unread()), (clear, 0));

        // Autre PC ou coffre fermé : rien ne sert de mot de passe, et le fichier garde les textes chiffrés.
        let mut lost = disk.clone();
        show_with(&mut lost, || None);
        assert_eq!(unread(), 6);
        assert!(lost.webcast.encoders[0].password.is_empty() && lost.settings.remote.token.is_empty());
        lost.ftp.password = "nouveau".into();
        let again = hidden(&lost);
        assert_eq!(again.webcast.encoders[0].password, disk.webcast.encoders[0].password);
        assert_ne!(again.ftp.password, disk.ftp.password);

        // Coffre lent à répondre : ses mots de passe reviennent, celui entré entre-temps reste.
        fill_with(&mut lost, || None);
        assert_eq!(unread(), 5, "toujours pas de réponse : rien n'est perdu");
        fill_with(&mut lost, key);
        assert_eq!((lost.webcast.encoders[0].password.as_str(), lost.settings.remote.users[0].password.as_str(), lost.ftp.password.as_str()), ("source1", "zoe1", "nouveau"));
        assert_eq!(unread(), 0);
        *UNREAD.whole() = None;
    }
}
