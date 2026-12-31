//! Bus webcast : le son de la carte d'acquisition webcast (ou le son interne du logiciel) passe
//! une seule fois dans le VST actif, puis chaque sortie (encodeurs, pige, pré-écoute) reçoit au
//! choix la version traitée ou la version d'origine.

use crate::guard::Whole;
use crate::audio::Audio;
use crate::dsp::{DspCfg, VstChain, VstSlot};
use crate::live_mic::LiveMic;
use rodio::source::{Source, UniformSourceIterator};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

/// Antenne et cartoucheur pris dans le logiciel, sans passer par une carte son.
pub const INTERNAL: &str = "Son interne du logiciel (boucle)";

/// Nom d'une carte son pour l'écran. Les réglages gardent le nom d'origine, qui sert à la retrouver.
pub fn device_label(name: &str) -> String {
    let plain = |n: &str| match n {
        "Sortie par défaut" => t!("Sortie par défaut").to_string(),
        "Entrée par défaut" => t!("Entrée par défaut").to_string(),
        crate::audio::INTERNAL_OUT => t!("Interne").to_string(),
        crate::audio::NONE_DEVICE => t!("Aucune").to_string(),
        INTERNAL => t!("Son interne du logiciel (boucle)").to_string(),
        _ => n.to_string(),
    };
    if let Some(n) = name.strip_prefix("Boucle : ") {
        let name = plain(n);
        tf!("Boucle : {name}")
    } else if let Some(n) = name.strip_prefix("Entrée : ") {
        let name = plain(n);
        tf!("Entrée : {name}")
    } else {
        plain(name)
    }
}

/// Le cartoucheur passe-t-il dans le « son interne » ? Oui sur la sortie de l'antenne ou en « Interne ». Sur une
/// autre carte, il ne s'entend que là : un son vérifié au casque ne doit pas partir au webcast.
pub fn carts_inside(st: &crate::model::Settings) -> bool {
    st.cart_device == st.output_device || st.cart_device == crate::audio::INTERNAL_OUT
}

/// Paquets qu'une sortie peut avoir en retard (une trentaine de secondes de son). Au-delà, ils sont perdus pour elle :
/// un serveur qui ne répond plus ou un disque bloqué ne remplit pas la mémoire.
const LATE: usize = 3000;

/// Silence ajouté d'un coup au plus, en secondes.
const SILENCE_MAX: usize = 60;

struct Sub {
    tx: SyncSender<Vec<i16>>,
    /// En retard au point de perdre du son : signalé une fois par épisode.
    lost: AtomicBool,
    wet: Weak<AtomicBool>,
    mix_minus: bool,
}

impl Sub {
    fn give(&self, v: Vec<i16>) {
        match self.tx.try_send(v) {
            Ok(()) => self.lost.store(false, Ordering::Relaxed),
            Err(TrySendError::Full(_)) if !self.lost.swap(true, Ordering::Relaxed) => {
                crate::logger::log("ERROR", "Une sortie (encodeur, pige ou enregistrement) est bloquée depuis longtemps : une partie de son audio est perdue");
            }
            Err(_) => {}
        }
    }
}

/// Abonnement d'une sortie : le garder la maintient branchée.
#[derive(Default)]
pub struct SubHandle {
    wet: Arc<AtomicBool>,
}

impl SubHandle {
    /// Version traitée ou d'origine ; modifiable en pleine diffusion.
    pub fn set_wet(&self, on: bool) {
        self.wet.store(on, Ordering::Relaxed);
    }
}

pub struct Feed {
    pub rx: Receiver<Vec<i16>>,
    pub rate: u32,
    pub ch: u16,
    pub handle: SubHandle,
}

/// Retour casque rempli à la main, pour les essais.
#[cfg(test)]
pub fn test_feed() -> (Feed, Sender<Vec<i16>>) {
    let (tx, rx) = std::sync::mpsc::channel();
    (Feed { rx, rate: 48_000, ch: 2, handle: SubHandle { wet: Default::default() } }, tx)
}

type Subs = Arc<Mutex<Vec<Sub>>>;

/// Retire les sorties arrêtées ; rend vrai si une sortie veut le son traité.
fn prune(subs: &Subs) -> bool {
    let mut wet = false;
    subs.whole().retain(|s| match s.wet.upgrade() {
        Some(w) => {
            wet |= w.load(Ordering::Relaxed);
            true
        }
        None => false,
    });
    wet
}

#[derive(Default)]
pub struct Bus {
    subs: Subs,
    pub vst: Arc<VstSlot>,
    /// Voix de RT Link en direct. La sortie antenne la joue ; elle manque au retour mix-minus (N-1).
    pub live_mic: Arc<LiveMic>,
    /// Capture par carte son. Pour le son interne, l'antenne envoie elle-même ses échantillons.
    stream: Option<crate::audio::Capture>,
    running: bool,
    key: Option<(String, u64, u64, bool)>,
    format: (u32, u16),
    pub error: String,
    level: Arc<AtomicU32>,
    /// Le retour de RT Link a son propre mélange (webcast pris sur une carte).
    aside: bool,
    aside_rate: u32,
    aside_subs: Subs,
    /// Millisecondes depuis `born` au dernier paquet reçu de la carte.
    beat: Arc<AtomicU64>,
    born: Option<Instant>,
}

impl Bus {
    /// Suit les réglages. `carts_in` : le cartoucheur fait partie du son interne (`carts_inside`). Rend vrai si le format du son a changé : les sorties sont à relancer.
    pub fn sync(&mut self, capture: &str, air: &Audio, carts: &Audio, carts_in: bool, dsp: &DspCfg) -> bool {
        self.vst.set(dsp.active_plugin());
        prune(&self.subs);
        let internal = capture == INTERNAL;
        let key = (capture.to_string(), air.id, carts.id, carts_in);
        if self.key.as_ref() == Some(&key) {
            return false;
        }
        self.key = Some(key);
        self.stream = None;
        self.running = false;
        self.error.clear();
        air.set_mic(self.live_mic.clone());
        air.set_tap(None);
        carts.set_tap(None);
        // Le retour de RT Link se rebranche sur la bonne source (`remote.rs` le redemande).
        self.subs.whole().retain(|s| !s.mix_minus);
        self.aside_subs.whole().clear();
        let changed = self.open(capture, air, carts, carts_in);
        // Une carte d'acquisition entend la sortie antenne, voix comprise : le retour de RT Link vient
        // alors du son interne, sinon l'animateur s'entendrait en retard.
        self.aside = !internal && air.available();
        if self.aside {
            let (rx, extra) = inside(air, carts, carts_in);
            let (subs, vst) = (self.aside_subs.clone(), Arc::<VstSlot>::default());
            let chain = VstChain::new(vst, air.rate);
            self.aside_rate = air.rate;
            std::thread::spawn(move || run(rx, extra, 2, chain, subs, Default::default()));
        }
        changed
    }

    fn open(&mut self, capture: &str, air: &Audio, carts: &Audio, carts_in: bool) -> bool {
        let internal = capture == INTERNAL;
        if capture == crate::audio::NONE_DEVICE {
            self.error.clear();
            self.running = false;
            return false;
        }
        let (format, rx, extra) = if internal {
            if !air.available() {
                self.error = t!("Son interne indisponible : la carte de diffusion antenne n'est pas ouverte").into();
                return false;
            }
            let (rx, extra) = inside(air, carts, carts_in);
            ((air.rate, 2), rx, extra)
        } else {
            let (tx, rx) = channel();
            match crate::streaming::open_capture(capture, tx) {
                Ok((s, rate, ch)) => {
                    self.stream = Some(s);
                    // Déjà dans le son capté : pas de voix à ajouter.
                    let (vtx, vrx) = channel();
                    let (beat, born) = (Arc::new(AtomicU64::new(0)), Instant::now());
                    (self.beat, self.born) = (beat.clone(), Some(born));
                    let looped = !capture.starts_with("Entrée : ");
                    std::thread::spawn(move || relay(rx, &vtx, looped.then_some((rate, ch)), &|| beat.store(born.elapsed().as_millis() as u64, Ordering::Relaxed)));
                    ((rate, ch), vrx, None)
                }
                Err(e) => {
                    crate::logger::log("ERROR", &format!("Carte webcast : {e}"));
                    self.error = e;
                    return false;
                }
            }
        };
        self.running = true;
        crate::logger::log("INFO", &format!("Carte webcast : {capture} ({} Hz, {} ch)", format.0, format.1));
        let changed = self.format != (0, 0) && self.format != format;
        if changed {
            self.subs.whole().clear();
        }
        self.format = format;
        let chain = VstChain::new(self.vst.clone(), format.0);
        let (subs, level) = (self.subs.clone(), self.level.clone());
        std::thread::spawn(move || run(rx, extra, format.1, chain, subs, level));
        changed
    }

    /// La carte captée vient-elle de disparaître ? Rend pourquoi, une fois. Une entrée envoie du son sans arrêt ; une
    /// boucle se tait quand rien ne joue, seule une erreur la trahit.
    pub fn watch(&mut self) -> Option<String> {
        let s = self.stream.as_ref()?;
        let (name, ..) = self.key.as_ref()?;
        let quiet = self.born.map_or(0, |b| b.elapsed().as_millis() as u64).saturating_sub(self.beat.load(Ordering::Relaxed));
        let dead = quiet > 3000 && (name.starts_with("Entrée : ") || s.lost());
        if !dead {
            return None;
        }
        self.error = tf!("{} ne répond plus", device_label(name));
        crate::logger::log("ERROR", &format!("Carte webcast perdue : {name}"));
        self.stream = None;
        self.running = false;
        Some(self.error.clone())
    }

    /// Une carte est choisie, mais n'est pas ouverte.
    pub fn waiting(&self) -> bool {
        !self.running && self.key.as_ref().is_some_and(|k| k.0 != INTERNAL && k.0 != crate::audio::NONE_DEVICE)
    }

    /// Réessaie d'ouvrir une carte absente (rebranchée depuis).
    pub fn retry(&mut self) {
        if !self.running {
            self.key = None;
        }
    }

    pub fn subscribe(&self, wet: bool) -> Result<Feed, String> {
        self.subscribe_inner(wet, false)
    }

    /// Abonnement **mix-minus (N-1)** : reçoit le son antenne AVANT l'ajout du micro live (sans écho).
    pub fn subscribe_mix_minus(&self) -> Result<Feed, String> {
        if self.aside {
            let (tx, rx) = sync_channel(LATE);
            let wet = Arc::new(AtomicBool::new(false));
            self.aside_subs.whole().push(Sub { tx, lost: Default::default(), wet: Arc::downgrade(&wet), mix_minus: true });
            return Ok(Feed { rx, rate: self.aside_rate, ch: 2, handle: SubHandle { wet } });
        }
        self.subscribe_inner(false, true)
    }

    fn subscribe_inner(&self, wet: bool, mix_minus: bool) -> Result<Feed, String> {
        if !self.running {
            return Err(if self.error.is_empty() { t!("Carte d'acquisition webcast non ouverte").into() } else { self.error.clone() });
        }
        let (tx, rx) = sync_channel(LATE);
        let wet = Arc::new(AtomicBool::new(wet));
        self.subs.whole().push(Sub { tx, lost: Default::default(), wet: Arc::downgrade(&wet), mix_minus });
        Ok(Feed { rx, rate: self.format.0, ch: self.format.1, handle: SubHandle { wet } })
    }

    /// Niveau crête du son capturé, avant traitement.
    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }
}

/// Passe les paquets de la carte au bus. Une boucle de carte son n'envoie rien quand rien ne joue : le silence est alors
/// ajouté ici, pour qu'une heure de pige dure une heure. `beat` est appelé à chaque vrai paquet.
fn relay(rx: Receiver<Vec<i16>>, tx: &Sender<Packet>, looped: Option<(u32, u16)>, beat: &dyn Fn()) {
    crate::priority::realtime();
    let mut last = Instant::now();
    // Échantillons de silence déjà ajoutés depuis le dernier paquet.
    let mut filled = 0usize;
    loop {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(v) => {
                beat();
                (last, filled) = (Instant::now(), 0);
                if tx.send((v, vec![])).is_err() {
                    return;
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                let Some((rate, ch)) = looped else { continue };
                let gap = last.elapsed().as_secs_f64();
                if gap < 0.2 {
                    continue;
                }
                // Un peu en retard sur l'heure : le premier paquet du retour ne doit pas arriver en trop.
                let due = ((gap - 0.05) * rate as f64) as usize * ch as usize;
                // Par secondes entières au plus : un long arrêt de l'ordinateur ne demande pas des gigaoctets de silence.
                let sec = rate as usize * ch.max(1) as usize;
                filled = filled.max(due.saturating_sub(SILENCE_MAX * sec));
                while due > filled {
                    let n = (due - filled).min(sec);
                    if tx.send((vec![0; n], vec![])).is_err() {
                        return;
                    }
                    filled += n;
                }
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Un paquet de son, et la voix du direct à y ajouter (mono, vide si personne ne parle).
type Packet = (Vec<i16>, Vec<i16>);

/// Son interne : l'antenne, et le cartoucheur s'il en fait partie.
fn inside(air: &Audio, carts: &Audio, carts_in: bool) -> (Receiver<Packet>, Option<UniformSourceIterator<LiveSource, i16>>) {
    let extra = (carts_in && carts.available()).then(|| {
        let (ctx, live) = live_pair(carts.rate, 2);
        carts.set_tap(Some(Box::new(move |v, _| {
            ctx.send(v);
        })));
        UniformSourceIterator::new(live, 2, air.rate)
    });
    let (tx, rx) = channel();
    air.set_tap(Some(Box::new(move |v, voice| {
        let _ = tx.send((v, voice));
    })));
    (rx, extra)
}

fn run(
    rx: Receiver<Packet>,
    mut extra: Option<UniformSourceIterator<LiveSource, i16>>,
    ch: u16,
    mut chain: VstChain,
    subs: Subs,
    level: Arc<AtomicU32>,
) {
    crate::priority::realtime();
    let mut held = 0f32;
    loop {
        let (mut v, voice) = match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(v) => v,
            // Une boucle de carte son se tait quand rien ne joue.
            Err(RecvTimeoutError::Timeout) => {
                held = 0.0;
                level.store(0, Ordering::Relaxed);
                prune(&subs);
                chain.follow();
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        };
        if let Some(x) = &mut extra {
            for s in v.iter_mut() {
                *s = s.saturating_add(x.next().unwrap_or(0));
            }
        }
        let wanted = prune(&subs);
        // Envoi du retour mix-minus (N-1) AVANT d'additionner le micro live.
        let has_mm = subs.whole().iter().any(|s| s.mix_minus);
        let mm = if has_mm { Some(v.clone()) } else { None };
        let nch = ch.max(1) as usize;
        if nch == 2 {
            for (s, m) in v.iter_mut().zip(&voice) {
                *s = s.saturating_add(*m);
            }
        } else {
            for (frame, lr) in v.chunks_exact_mut(nch).zip(voice.chunks_exact(2)) {
                let m = ((lr[0] as i32 + lr[1] as i32) / 2) as i16;
                frame.iter_mut().for_each(|s| *s = s.saturating_add(m));
            }
        }
        let peak = v.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0) as f32 / 32768.0;
        held = peak.max(held * 0.93);
        level.store(held.to_bits(), Ordering::Relaxed);

        chain.follow();
        let wet = chain.process(&v, ch, wanted);
        for s in subs.whole().iter() {
            if s.mix_minus {
                if let Some(m) = &mm {
                    s.give(m.clone());
                }
            } else {
                let on = s.wet.upgrade().is_some_and(|w| w.load(Ordering::Relaxed));
                s.give(match &wet {
                    Some(w) if on => w.clone(),
                    _ => v.clone(),
                });
            }
        }
    }
    level.store(0, Ordering::Relaxed);
}

// ---------------------------------------------------------------- Son en direct entre deux horloges

pub struct LiveTx {
    tx: Sender<Vec<i16>>,
    queued: Arc<AtomicUsize>,
    max: usize,
}

impl LiveTx {
    /// Rend faux quand plus personne n'écoute.
    pub fn send(&self, v: Vec<i16>) -> bool {
        // Retard limité à un quart de seconde, même si les deux cartes dérivent.
        if self.queued.load(Ordering::Relaxed) >= self.max {
            return true;
        }
        self.queued.fetch_add(v.len(), Ordering::Relaxed);
        self.tx.send(v).is_ok()
    }
}

/// Son en direct, jamais terminé : du silence tant qu'une petite réserve n'est pas constituée.
pub struct LiveSource {
    rx: Receiver<Vec<i16>>,
    cur: std::vec::IntoIter<i16>,
    /// Échantillons en attente de lecture.
    queued: Arc<AtomicUsize>,
    reserve: usize,
    filling: bool,
    /// Zéros restants pour finir une trame : les canaux ne doivent pas se décaler.
    pad: u16,
    rate: u32,
    ch: u16,
}

pub fn live_pair(rate: u32, ch: u16) -> (LiveTx, LiveSource) {
    let (tx, rx) = channel();
    let queued = Arc::new(AtomicUsize::new(0));
    let second = rate as usize * ch as usize;
    (
        LiveTx { tx, queued: queued.clone(), max: second / 4 },
        LiveSource { rx, cur: vec![].into_iter(), queued, reserve: second * 6 / 100, filling: true, pad: 0, rate, ch },
    )
}

impl Iterator for LiveSource {
    type Item = i16;
    fn next(&mut self) -> Option<i16> {
        if self.pad > 0 {
            self.pad -= 1;
            return Some(0);
        }
        if let Some(s) = self.cur.next() {
            return Some(s);
        }
        if self.filling && self.queued.load(Ordering::Relaxed) >= self.reserve {
            self.filling = false;
        }
        if !self.filling {
            while let Ok(v) = self.rx.try_recv() {
                self.queued.fetch_sub(v.len(), Ordering::Relaxed);
                self.cur = v.into_iter();
                if let Some(s) = self.cur.next() {
                    return Some(s);
                }
            }
            self.filling = true;
        }
        self.pad = self.ch.max(1) - 1;
        Some(0)
    }
}

impl Source for LiveSource {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> u16 {
        self.ch
    }
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Une sortie bloquée ne garde qu'une minute de son environ, au lieu de remplir la mémoire.
    #[test]
    fn sortie_bloquee_ne_remplit_pas_la_memoire() {
        let (tx, rx) = sync_channel(LATE);
        let s = Sub { tx, lost: Default::default(), wet: Weak::new(), mix_minus: false };
        let t = std::time::Instant::now();
        (0..LATE + 5000).for_each(|_| s.give(vec![0; 960]));
        assert!(t.elapsed() < std::time::Duration::from_secs(3), "n'attend jamais");
        assert_eq!(rx.try_iter().count(), LATE);
    }

    #[test]
    fn son_en_direct_avec_reserve() {
        let (tx, mut s) = live_pair(100, 2); // réserve : 12 échantillons
        tx.send(vec![1, 2, 3, 4, 5, 6]);
        assert_eq!(s.by_ref().take(4).collect::<Vec<_>>(), [0; 4]);
        tx.send(vec![7, 8, 9, 10, 11, 12]);
        assert_eq!(s.by_ref().take(12).collect::<Vec<_>>(), (1..=12).collect::<Vec<i16>>());
        // À sec : du silence par trames entières, puis la réserve se refait.
        assert_eq!(s.by_ref().take(2).collect::<Vec<_>>(), [0; 2]);
        tx.send(vec![1, 2]);
        assert_eq!(s.by_ref().take(2).collect::<Vec<_>>(), [0; 2]);
    }

    /// Lancé par une action : le fichier va dans son dossier, dans sa qualité et pas celle de la pige.
    #[test]
    fn enregistreur_d_une_action_a_ses_reglages() {
        use crate::{model::*, streaming::*};
        let d = std::env::temp_dir().join(format!("rtone_rec_action_{}", std::process::id()));
        let bus = Bus { running: true, format: (48_000, 2), ..Default::default() };
        let (tx, rx) = channel();
        let (subs, level) = (bus.subs.clone(), bus.level.clone());
        let t = std::thread::spawn(move || run(rx, None, 2, VstChain::fake(|v| v.to_vec()), subs, level));
        let pige = LoggerCfg { codec: Codec::Flac, folder: d.join("pige").to_string_lossy().into(), ..Default::default() };
        let rec = ScheduledRecording { name: "Matinale".into(), folder: d.join("choisi").to_string_lossy().into(), format: Some(RecQuality { codec: Codec::Wav, bitrate: 0, mono: true }), ..Default::default() };
        let r = start_scheduled_rec(&rec, &pige, "", &bus, &crate::ftp::Ftp::new(&Default::default(), false)).unwrap();
        tx.send((vec![1000; 960], vec![])).unwrap();
        let file = std::path::PathBuf::from(r.current_file.whole().clone());
        std::thread::sleep(Duration::from_millis(300));
        drop((r, tx, bus));
        t.join().unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!((file.parent(), file.extension()), (Some(d.join("choisi").as_path()), Some("wav".as_ref())));
        let w = hound::WavReader::open(&file).unwrap();
        assert_eq!((w.spec().channels, w.len()), (1, 480));
        assert!(!d.join("pige").exists());
        let _ = std::fs::remove_dir_all(d);
    }

    /// Chaque sortie choisit sa version, et peut en changer en marche.
    #[test]
    fn chaque_sortie_choisit_traite_ou_non() {
        let bus = Bus { running: true, format: (48_000, 2), ..Default::default() };
        let (a, b) = (bus.subscribe(true).unwrap(), bus.subscribe(false).unwrap());
        let (tx, rx) = channel();
        let chain = VstChain::fake(|v| v.iter().map(|s| s / 2).collect());
        let (subs, level) = (bus.subs.clone(), bus.level.clone());
        let t = std::thread::spawn(move || run(rx, None, 2, chain, subs, level));
        let get = |f: &Feed| f.rx.recv_timeout(Duration::from_secs(1)).unwrap();
        tx.send((vec![100, 200], vec![])).unwrap();
        assert_eq!((get(&a), get(&b)), (vec![50, 100], vec![100, 200]));
        a.handle.set_wet(false);
        b.handle.set_wet(true);
        tx.send((vec![100, 200], vec![])).unwrap();
        assert_eq!((get(&a), get(&b)), (vec![100, 200], vec![50, 100]));
        // Une sortie arrêtée est débranchée sans gêner l'autre.
        let Feed { rx: gone, handle, .. } = a;
        drop(handle);
        tx.send((vec![2, 2], vec![])).unwrap();
        assert_eq!(get(&b), vec![1, 1]);
        assert!(gone.recv_timeout(Duration::from_secs(1)).is_err());
        drop(tx);
        t.join().unwrap();
    }

    /// Une boucle de carte son muette deux dixièmes de seconde puis plus : la durée est gardée.
    #[test]
    fn silence_d_une_boucle_garde_sa_duree() {
        let (tx, rx) = channel();
        let (out, got) = channel();
        let t = std::thread::spawn(move || relay(rx, &out, Some((48_000, 2)), &|| ()));
        let t0 = Instant::now();
        tx.send(vec![1; 960]).unwrap();
        std::thread::sleep(Duration::from_millis(900));
        tx.send(vec![1; 960]).unwrap();
        let real = t0.elapsed().as_secs_f64();
        drop(tx);
        t.join().unwrap();
        let n: usize = got.iter().map(|p: Packet| p.0.len()).sum();
        let secs = n as f64 / 96_000.0;
        assert!((secs - real).abs() < 0.15, "{secs} pour {real}");
    }

    /// La voix de RT Link va à l'antenne et au webcast, mais pas dans son retour casque.
    #[test]
    fn voix_du_direct_partout_sauf_dans_son_retour() {
        let (air, carts) = (Audio::new(false, crate::audio::INTERNAL_OUT), Audio::new(true, ""));
        for capture in [INTERNAL, crate::audio::NONE_DEVICE] {
            let mut bus = Bus::default();
            bus.sync(capture, &air, &carts, true, &DspCfg::default());
            let (web, back) = (bus.subscribe(false).ok(), bus.subscribe_mix_minus().unwrap());
            assert_eq!(web.is_some(), capture == INTERNAL);
            for _ in 0..12 {
                bus.live_mic.push_24k(&[6000; 240]);
            }
            let peak = |f: &Feed| (0..20).map(|_| f.rx.recv_timeout(Duration::from_secs(1)).unwrap().into_iter().max().unwrap()).max().unwrap();
            assert_eq!(peak(&back), 0, "{capture}");
            if let Some(w) = web {
                assert!(peak(&w) > 5900);
            }
        }
    }

    /// Le cartoucheur sur une autre carte que l'antenne ne part pas au webcast.
    #[test]
    fn cartoucheur_a_part_hors_du_webcast() {
        let internal = crate::audio::INTERNAL_OUT;
        for (air, cart, on) in [(internal, "Sortie par défaut", false), ("Carte A", "Carte B", false), (internal, internal, true), ("Carte A", internal, true), ("Sortie par défaut", "Sortie par défaut", true)] {
            let st = crate::model::Settings { output_device: air.into(), cart_device: cart.into(), ..Default::default() };
            assert_eq!(carts_inside(&st), on, "{air} / {cart}");
        }
        let (air, carts) = (Audio::new(false, internal), Audio::new(false, internal));
        let mut bus = Bus::default();
        bus.sync(INTERNAL, &air, &carts, true, &DspCfg::default());
        let web = bus.subscribe(false).unwrap();
        let tone = rodio::buffer::SamplesBuffer::new(2, 48_000, vec![9000i16; 48_000 * 2 * 20]);
        let _cart = carts.play_live(tone).map(|s| {
            s.set_volume(1.0);
            s
        });
        let peak = || (0..60).map(|_| web.rx.recv_timeout(Duration::from_secs(1)).unwrap().into_iter().max().unwrap()).max().unwrap();
        assert!(peak() > 8000);
        // Le réglage change en pleine diffusion : le webcast continue, sans le cartoucheur, puis avec.
        bus.sync(INTERNAL, &air, &carts, false, &DspCfg::default());
        peak();
        assert_eq!(peak(), 0);
        bus.sync(INTERNAL, &air, &carts, true, &DspCfg::default());
        peak();
        assert!(peak() > 8000);
    }

    /// Chaîne complète sur le vrai matériel, sans son audible (l'antenne ne joue rien) :
    /// `RTONE_VST=plugin RTONE_DIR=dossier cargo test chaine_reelle -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn chaine_reelle() {
        use crate::streaming::*;
        let dir = std::env::var("RTONE_DIR").unwrap();
        let mut dsp = DspCfg { active: crate::dsp::DspSlot::MasterMix, ..Default::default() };
        dsp.master_mix.path = std::env::var("RTONE_VST").unwrap();
        let (air, carts) = (Audio::new(false, "Sortie par défaut"), Audio::carts(false, "Sortie par défaut"));
        for (k, source) in [INTERNAL, "Boucle : Sortie par défaut"].into_iter().enumerate() {
            let mut bus = Bus::default();
            bus.sync(source, &air, &carts, true, &dsp);
            assert_eq!(bus.error, "", "{source}");
            let folder = format!("{dir}/pige{k}");
            let log = LoggerCfg { codec: Codec::Wav, folder: folder.clone(), apply_dsp: true, ..Default::default() };
            let pige = start_logger(&log, "", &bus, &crate::ftp::Ftp::new(&Default::default(), false)).unwrap();
            let wc = WebcastCfg::default();
            let enc = EncoderCfg { kind: ServerKind::Internal, port: 18_099, ..Default::default() };
            let enc = start_encoder(&enc, &wc, 0, &bus);
            std::thread::sleep(Duration::from_secs(4));
            println!("{source} : {:?}, VST « {} »", bus.format, bus.vst.status());
            println!("  pige : {}", pige.status.whole());
            match &enc {
                Ok(e) => println!("  encodeur : {} ({} octets)", e.link.text.whole(), e.bytes.load(Ordering::Relaxed)),
                Err(e) => println!("  encodeur : {e}"),
            }
            // Un auditeur reçoit bien du son, et la porte est rendue à l'arrêt (second tour).
            use std::io::{Read, Write};
            let mut c = std::net::TcpStream::connect("127.0.0.1:18099").unwrap();
            c.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            c.write_all(b"GET / HTTP/1.0\r\n\r\n").unwrap();
            let mut b = vec![0; 6000];
            c.read_exact(&mut b).unwrap();
            assert!(b.starts_with(b"HTTP/1.0 200"));
            assert_eq!(enc.as_ref().unwrap().link.state(), crate::source::State::Connected);
            drop((pige, enc));
            std::thread::sleep(Duration::from_millis(500));
            for f in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
                let d = hound::WavReader::open(f.path()).map(|r| r.duration() as f32 / r.spec().sample_rate as f32);
                println!("  fichier : {:?} {d:?} s", f.file_name());
            }
        }
    }
}
