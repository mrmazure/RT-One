//! Sortie audio (rodio), enregistreur (micro -> WAV) et analyse des formes d'onde.

use crate::guard::Whole;
use crate::streaming::Codec;
use rodio::cpal;
use rodio::cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rodio::dynamic_mixer::{mixer, DynamicMixer, DynamicMixerController};
use rodio::{Decoder, OutputStream, Sink, Source};
use std::collections::HashMap;
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

pub struct Audio {
    _stream: Option<OutputStream>,
    /// Mélange de tout ce que joue cette sortie.
    mix: Option<Arc<DynamicMixerController<f32>>>,
    tap: TapOut,
    /// Fréquence du mélange.
    pub rate: u32,
    /// Change à chaque ouverture d'une carte.
    pub id: u64,
    pub error: Option<String>,
    /// La carte demandée est absente : c'est la sortie par défaut qui joue.
    pub fallback: bool,
    /// Sortie sans carte : arrête son fil quand elle est refermée.
    _silent: Option<Silent>,
    /// Mélange rendu par la carte quand elle est refermée.
    back: Back,
}

/// Mélange d'une carte refermée, et l'instant où elle l'a lu pour la dernière fois.
type Back = Arc<Mutex<Option<(DynamicMixer<f32>, Instant)>>>;

/// Numéro de sortie, jamais donné deux fois, avec ou sans carte : le webcast suit ainsi chaque changement.
fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

struct Silent(Arc<AtomicBool>);

impl Drop for Silent {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

/// Reçoit ce que joue la sortie (stéréo), sans la voix du direct, et cette voix à part (stéréo entrelacé, vide si personne ne parle).
type TapFn = Box<dyn FnMut(Vec<i16>, Vec<i16>) + Send>;
type TapOut = Arc<Mutex<TapTo>>;

#[derive(Default)]
struct TapTo {
    f: Option<TapFn>,
    /// Voix de RT Link, ajoutée à ce que joue cette sortie.
    mic: Option<Arc<crate::live_mic::LiveMic>>,
    /// Crêtes gauche et droite depuis la dernière lecture.
    peak: [f32; 2],
    /// Dernière lecture par la carte.
    beat: Option<Instant>,
}

/// Échantillons par paquet, soit 480 trames stéréo.
const BLOCK: usize = 960;

/// Verrou pris par le fil audio : une panique ailleurs ne doit pas couper l'antenne.
fn whole<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Mélange envoyé à la carte son, copié au passage pour le bus webcast.
struct Tap {
    mix: DynamicMixer<f32>,
    buf: Vec<i16>,
    /// Voix du direct pour le paquet en cours.
    voice: Vec<i16>,
    /// Voix du direct à lire, relevée une fois par paquet.
    mic: Option<Arc<crate::live_mic::LiveMic>>,
    /// Crêtes du paquet en cours, gauche et droite.
    peak: [f32; 2],
    out: TapOut,
    /// Dernière lecture par la carte, et où rendre le mélange quand elle se ferme.
    last: Instant,
    back: Back,
}

impl Tap {
    fn new(mix: DynamicMixer<f32>, out: TapOut, back: Back) -> Self {
        Tap { mix, buf: Vec::with_capacity(BLOCK), voice: Vec::with_capacity(BLOCK), mic: None, peak: [0.0; 2], out, last: Instant::now(), back }
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        let mut mix = std::mem::replace(&mut self.mix, mixer(2, 48_000).1);
        // Arrêt au milieu d'une trame : sans cela, la gauche et la droite seraient échangées.
        if self.buf.len() % 2 == 1 {
            mix.next();
        }
        *whole(&self.back) = Some((mix, self.last));
    }
}

impl Iterator for Tap {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        // Jamais terminé : sans rien à jouer, du silence.
        if self.buf.is_empty() {
            match &self.mic {
                Some(m) => m.read(BLOCK / 2, self.mix.sample_rate(), &mut self.voice),
                None => self.voice.clear(),
            }
        }
        let s = self.mix.next().filter(|s| s.is_finite()).unwrap_or(0.0);
        let voice = self.voice.get(self.buf.len()).map(|v| *v as f32 / 32768.0);
        let sound = voice.map_or(s, |v| (s + v).clamp(-1.0, 1.0));
        let side = &mut self.peak[self.buf.len() % 2];
        *side = side.max(sound.abs());
        self.buf.push((s.clamp(-1.0, 1.0) * 32767.0) as i16);
        if self.buf.len() >= BLOCK {
            crate::priority::card();
            self.last = Instant::now();
            // Un seul verrou par paquet, tenu le temps de quelques copies.
            let mut out = whole(&self.out);
            out.beat = Some(self.last);
            for (o, p) in out.peak.iter_mut().zip(std::mem::take(&mut self.peak)) {
                *o = o.max(p);
            }
            // Personne n'écoute : la même mémoire resert, sans rien demander au système dans le fil audio.
            match out.f.as_mut() {
                Some(f) => f(std::mem::replace(&mut self.buf, Vec::with_capacity(BLOCK)), self.voice.clone()),
                None => self.buf.clear(),
            }
            match (&out.mic, &self.mic) {
                (Some(a), Some(b)) if Arc::ptr_eq(a, b) => {}
                (a, _) => self.mic = a.clone(),
            }
        }
        Some(sound)
    }
}

impl Source for Tap {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> u16 {
        2
    }
    fn sample_rate(&self) -> u32 {
        self.mix.sample_rate()
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

use std::sync::OnceLock;

static SEARCH_DIRS: OnceLock<Mutex<Vec<String>>> = OnceLock::new();

pub fn set_search_dirs(dirs: Vec<String>) {
    crate::files::set_roots(&dirs);
    let lock = SEARCH_DIRS.get_or_init(|| Mutex::new(Vec::new()));
    if let Ok(mut g) = lock.lock() {
        *g = dirs;
    }
}

pub(crate) fn find_moved(path: &str) -> Option<String> {
    if crate::files::name(path).is_empty() {
        return None;
    }
    if let crate::files::Lookup::Found(f) = crate::files::lookup(path) {
        if Path::new(&f).is_file() {
            return Some(f);
        }
    }
    let dirs = SEARCH_DIRS.get()?.lock().ok()?.clone();
    for d in dirs {
        if let Some(found) = crate::model::find_file_recursive(Path::new(&d), path, 6) {
            return Some(found.to_string_lossy().to_string());
        }
    }
    None
}

impl Audio {
    fn closed(error: Option<String>) -> Self {
        Audio { _stream: None, mix: None, tap: TapOut::default(), rate: 0, id: 0, error, fallback: false, _silent: None, back: Back::default() }
    }

    /// Sortie sans carte son, dont le test lit lui-même le mélange.
    #[cfg(test)]
    pub fn offline(rate: u32) -> (Self, DynamicMixer<f32>) {
        let (mix, out) = mixer(2, rate);
        (Audio { mix: Some(mix), rate, ..Audio::closed(None) }, out)
    }

    /// Copie de tout ce que joue cette sortie, en stéréo à `rate`.
    pub fn set_tap(&self, f: Option<TapFn>) {
        self.tap.whole().f = f;
    }

    /// Crêtes gauche et droite de ce qui est vraiment sorti depuis le dernier appel.
    pub fn peaks(&self) -> [f32; 2] {
        std::mem::take(&mut whole(&self.tap).peak)
    }

    /// La carte ne lit-elle plus rien depuis ce temps ? Elle est débranchée, ou son pilote est arrêté.
    pub fn stuck(&self, limit: Duration) -> bool {
        self._stream.is_some() && whole(&self.tap).beat.is_some_and(|t| t.elapsed() > limit)
    }

    /// Voix du direct, à ajouter à cette sortie.
    pub fn set_mic(&self, mic: Arc<crate::live_mic::LiveMic>) {
        self.tap.whole().mic = Some(mic);
    }

    /// Sortie interne silencieuse : aucun périphérique matériel ouvert, mais le mix et le tap
    /// continuent de tourner en temps réel pour alimenter le bus webcast (encodeurs, pige, etc.).
    fn internal_silent(rate: u32) -> Self {
        let (mix, output) = mixer(2, rate);
        let tap = TapOut::default();
        let back = Back::default();
        let mut source = Tap::new(output, tap.clone(), back.clone());
        let alive = Arc::new(AtomicBool::new(true));
        let alive_flag = alive.clone();
        std::thread::spawn(move || {
            crate::priority::realtime();
            let samples = (rate as f64 * TICK.as_secs_f64()) as usize * 2;
            beat(&alive_flag, || source.by_ref().take(samples).for_each(drop));
        });
        Audio { _stream: None, mix: Some(mix), tap, rate, id: next_id(), error: None, fallback: false, _silent: Some(Silent(alive)), back }
    }

    pub fn new(muted: bool, device: &str) -> Self {
        if muted {
            return Audio::closed(None);
        }
        if device == INTERNAL_OUT || device == NONE_DEVICE {
            crate::logger::log("INFO", "Sortie audio interne (sans carte son)");
            return Audio::internal_silent(48_000);
        }
        let host = cpal::default_host();
        let mut chosen = None;
        if device != "Sortie par défaut" {
            if let Ok(devs) = host.output_devices() {
                let want = device.trim().to_lowercase();
                for d in devs {
                    if let Ok(n) = d.name() {
                        if n == device || n.trim().to_lowercase() == want {
                            chosen = Some(d);
                            break;
                        }
                    }
                }
            }
        }
        let fallback = device != "Sortie par défaut" && chosen.is_none();
        let rate = chosen
            .as_ref()
            .map_or_else(|| host.default_output_device().and_then(|d| d.default_output_config().ok()), |d| d.default_output_config().ok())
            .map_or(48_000, |c| c.sample_rate().0);
        let (mix, output) = mixer(2, rate);
        let tap = TapOut::default();
        let back = Back::default();
        let source = Tap::new(output, tap.clone(), back.clone());
        let res = match chosen {
            Some(d) => OutputStream::try_from_device(&d),
            None => OutputStream::try_default(),
        }
        .map_err(|e| e.to_string())
        .and_then(|(s, h)| h.play_raw(source).map(|_| s).map_err(|e| e.to_string()));
        match res {
            Ok(s) => {
                crate::logger::log("INFO", &format!("Sortie audio ouverte : {device}{}", if fallback { " absente, sortie par défaut à la place" } else { "" }));
                whole(&tap).beat = Some(Instant::now());
                Audio { _stream: Some(s), mix: Some(mix), tap, rate, id: next_id(), error: None, fallback, _silent: None, back }
            }
            Err(e) => {
                crate::logger::log("ERROR", &format!("Sortie audio « {device} » : {e}"));
                Audio::closed(Some(tf!("Carte son : {}", e)))
            }
        }
    }

    /// Sortie antenne. Si la carte ne s'ouvre pas, la diffusion continue sans elle : le webcast garde le son, et
    /// ce qui passe s'entendra dès qu'une carte sera choisie.
    pub fn air(muted: bool, device: &str) -> Self {
        let a = Audio::new(muted, device);
        if muted || a.available() {
            return a;
        }
        Audio { error: a.error, ..Audio::internal_silent(48_000) }
    }

    /// Change la carte de l'antenne sans couper ce qui passe : tout continue au même endroit sur la nouvelle.
    pub fn change(&mut self, muted: bool, device: &str) {
        let mut new = Audio::air(muted, device);
        let old = std::mem::replace(self, Audio::closed(None));
        let (back, had) = (old.back.clone(), old.available());
        drop(old);
        if new.error.is_some() {
            // L'ancienne carte occupait peut-être la nouvelle (Linux) : elle est maintenant libre.
            new = Audio::air(muted, device);
        }
        // Le fil d'une sortie sans carte met un instant à s'arrêter.
        let limit = Instant::now() + Duration::from_millis(500);
        let kept = loop {
            let k = whole(&back).take();
            if k.is_some() || !had || Instant::now() > limit {
                break k;
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        if let (Some(mix), Some((src, last))) = (new.mix.clone(), kept) {
            std::thread::spawn(move || rejoin(src, last, &mix));
        }
        *self = new;
    }

    /// Sortie de pré-écoute.
    pub fn monitor(muted: bool, device: &str) -> Self {
        Audio::strict(t!("Pré-écoute"), muted, device)
    }

    /// Sortie du cartoucheur.
    pub fn carts(muted: bool, device: &str) -> Self {
        Audio::strict(t!("Cartoucheur"), muted, device)
    }

    /// Si la carte choisie est absente, rien n'est joué : se rabattre sur la sortie par défaut
    /// pourrait envoyer le son à l'antenne.
    fn strict(name: &str, muted: bool, device: &str) -> Self {
        if device == INTERNAL_OUT || device == NONE_DEVICE {
            return Audio::internal_silent(48_000);
        }
        if !muted && device != "Sortie par défaut" && !output_devices().iter().any(|n| n == device) {
            return Audio::closed(Some(tf!("{name} : carte son « {device} » introuvable")));
        }
        let mut a = Audio::new(muted, device);
        a.error = a.error.map(|e| format!("{name} : {e}"));
        a
    }

    pub fn available(&self) -> bool {
        self.mix.is_some()
    }

    /// Joue une source continue (signal final en direct), volume à zéro avant ajout au mix.
    pub fn play_live<S>(&self, src: S) -> Option<Sink>
    where
        S: Source<Item = i16> + Send + 'static,
    {
        let mix = self.mix.as_ref()?;
        let (sink, queue) = Sink::new_idle();
        sink.set_volume(0.0);
        sink.append(src);
        mix.add(queue);
        Some(sink)
    }

    /// Prépare un fichier en arrière-plan, volume à zéro, pour ne jamais figer la fenêtre. Sans `since`, il attend en pause à la
    /// position `at`. Avec, il démarre là où il en serait s'il jouait depuis cet instant. `ram` est
    /// le même fichier, s'il a été ouvert d'avance. `back` : en boucle, reprise à cette position une fois au bout.
    /// `at` et l'attente se comptent en secondes d'écoute, à la vitesse `speed`.
    pub fn load(&self, path: &str, at: f64, speed: f64, back: Option<f64>, since: Option<Instant>, ram: Option<Arc<Ram>>) -> Loading {
        let (tx, rx) = channel();
        if let Some(mix) = self.mix.clone().filter(|_| !path.is_empty()) {
            let path = path.to_string();
            std::thread::spawn(move || {
                let sink = ram.and_then(|r| r.open_at(back, at * speed)).or_else(|| open_at(&path, back, at * speed)).map(|mut src| {
                    if speed != 1.0 {
                        src = Box::new(crate::stretch::Stretched::new(src, speed));
                    }
                    match since {
                        None => true,
                        // Le temps passé à décoder est rattrapé à son tour, jusqu'à être à l'heure.
                        Some(t) => {
                            let (mut done, mut last, mut tries) = (at, f64::MAX, 0);
                            loop {
                                let left = at + t.elapsed().as_secs_f64() - done;
                                // Un PC trop chargé prend du retard en le rattrapant : mieux vaut partir en retard que de
                                // passer tout le titre.
                                if tries > 3 && left >= last {
                                    break;
                                }
                                (last, tries) = (left, tries + 1);
                                if left < 0.002 || !skip(&mut src, left) {
                                    break;
                                }
                                done += left;
                            }
                            true
                        }
                    };
                    let (sink, queue) = Sink::new_idle();
                    sink.set_volume(0.0);
                    if since.is_none() {
                        sink.pause();
                    }
                    sink.append(src);
                    mix.add(queue);
                    sink
                });
                let _ = tx.send(sink);
            });
        }
        Loading(rx)
    }

    /// Démarre aussitôt un son déjà préparé, volume à zéro.
    pub fn start(&self, src: Samples) -> Option<Sink> {
        let mix = self.mix.as_ref()?;
        let (sink, queue) = Sink::new_idle();
        sink.set_volume(0.0);
        sink.append(src);
        mix.add(queue);
        Some(sink)
    }

    /// Joue une cartouche de `from` à `to`, avec `to` infini pour aller au bout du fichier. En boucle,
    /// le passage recommence sans blanc.
    pub fn play_cart(&self, path: &str, from: f64, to: f64, looped: bool, ram: Option<Arc<Ram>>, quiet: &Quiet) -> Option<Sink> {
        if self.mix.is_none() || path.is_empty() {
            return None;
        }
        let src = ram.and_then(|r| r.open_within(None, from, CART_WAIT)).or_else(|| open_at(path, None, from))?;
        if looped {
            self.start(Box::new(quiet.watch(Lap::new(src, to - from))))
        } else {
            self.start(Box::new(quiet.watch(src)))
        }
    }

    /// Démarre la lecture d'un fichier à partir de `start` secondes. None si fichier absent.
    /// `back` : en boucle, reprise à cette position une fois au bout. `quiet` en mesure les silences.
    pub fn play(&self, path: &str, start: f64, back: Option<f64>, quiet: &Quiet) -> Option<Sink> {
        if self.mix.is_none() || path.is_empty() {
            return None;
        }
        let resolved: String;
        let actual_path = if crate::files::exists(path) {
            path
        } else if let Some(found) = find_moved(path) {
            resolved = found;
            &resolved
        } else {
            return None;
        };
        let mix = self.mix.as_ref()?;
        let (sink, queue) = Sink::new_idle();
        sink.set_volume(0.0);
        if let Some(back) = back {
            let path = actual_path.to_string();
            let src = rounds(back, start, move || decoder(&path, false))?;
            sink.append(quiet.watch(src));
        } else {
            let dec = decoder(actual_path, false)?;
            sink.append(quiet.watch(dec.skip_duration(Duration::from_secs_f64(start.max(0.0)))));
        }
        mix.add(queue);
        Some(sink)
    }
}

/// Un paquet de la sortie sans carte.
const TICK: Duration = Duration::from_millis(20);
/// Au-delà (ordinateur mis en veille), le temps perdu n'est plus rattrapé.
const CATCH_UP: Duration = Duration::from_secs(10);

/// Horloge de la sortie sans carte : `tick` toutes les 20 ms. Un réveil tardif est rattrapé aussitôt : une heure de
/// webcast contient toujours une heure de son, sinon la réserve des auditeurs se vide et le flux coupe.
fn beat(alive: &AtomicBool, mut tick: impl FnMut()) {
    let mut next = Instant::now() + TICK;
    // Plus grand retard de l'épisode en cours.
    let mut worst = Duration::ZERO;
    while alive.load(Ordering::Relaxed) {
        tick();
        let now = Instant::now();
        let behind = now.saturating_duration_since(next);
        worst = worst.max(behind);
        if behind > CATCH_UP {
            next = now;
        }
        if behind.is_zero() {
            if worst > Duration::from_millis(300) {
                crate::priority::late("Ordinateur trop chargé : son produit en retard, puis rattrapé", worst);
            }
            worst = Duration::ZERO;
            std::thread::sleep(next - now);
        }
        next += TICK;
    }
}

/// Remet à l'heure le mélange d'une carte refermée, puis le joue dans celui de la nouvelle. Il disparaît de
/// lui-même quand tout ce qu'il contient est fini.
fn rejoin(mut src: DynamicMixer<f32>, last: Instant, to: &DynamicMixerController<f32>) {
    let rate = src.sample_rate() as f64;
    let mut done = 0;
    loop {
        let due = (last.elapsed().as_secs_f64() * rate) as usize * 2;
        if due < done + (rate * 0.004) as usize {
            break;
        }
        for _ in done..due {
            if src.next().is_none() {
                return;
            }
        }
        done = due;
    }
    to.add(src);
}

/// Sous ce niveau (-50 dB environ), un son compte comme du silence.
const QUIET: u16 = 104;

/// Depuis combien de temps un son est-il silencieux ? Mesuré sur le son joué lui-même, avant tout
/// réglage de volume. Si la carte ne lit plus rien (pause), le compte s'arrête.
#[derive(Clone, Default)]
pub struct Quiet(Arc<AtomicU32>);

impl Quiet {
    /// Durée du silence en cours (s).
    pub fn secs(&self) -> f64 {
        self.0.load(Ordering::Relaxed) as f64 / 1000.0
    }
    /// Mesure ce son pendant qu'il est joué.
    pub fn watch<S: Source<Item = i16>>(&self, src: S) -> Watched<S> {
        self.0.store(0, Ordering::Relaxed);
        Watched { src, run: 0, out: self.clone() }
    }
}

pub struct Watched<S> {
    src: S,
    /// Échantillons silencieux de suite.
    run: u64,
    out: Quiet,
}

impl<S: Source<Item = i16>> Iterator for Watched<S> {
    type Item = i16;
    fn next(&mut self) -> Option<i16> {
        let s = self.src.next()?;
        if s.unsigned_abs() > QUIET {
            if self.run > 0 {
                self.run = 0;
                self.out.0.store(0, Ordering::Relaxed);
            }
        } else {
            self.run += 1;
            if self.run % 1024 == 0 {
                let per_sec = self.src.sample_rate().max(1) as u64 * self.src.channels().max(1) as u64;
                self.out.0.store((self.run * 1000 / per_sec) as u32, Ordering::Relaxed);
            }
        }
        Some(s)
    }
}

impl<S: Source<Item = i16>> Source for Watched<S> {
    fn current_frame_len(&self) -> Option<usize> {
        self.src.current_frame_len()
    }
    fn channels(&self) -> u16 {
        self.src.channels()
    }
    fn sample_rate(&self) -> u32 {
        self.src.sample_rate()
    }
    fn total_duration(&self) -> Option<Duration> {
        self.src.total_duration()
    }
    fn try_seek(&mut self, pos: Duration) -> Result<(), rodio::source::SeekError> {
        self.src.try_seek(pos)?;
        self.run = 0;
        self.out.0.store(0, Ordering::Relaxed);
        Ok(())
    }
}

/// Fichier en cours de préparation.
pub struct Loading(Receiver<Option<Sink>>);

impl Loading {
    /// `None` : pas encore prêt. `Some(None)` : illisible, absent, ou pas de carte son.
    pub fn poll(&self) -> Option<Option<Sink>> {
        match self.0.try_recv() {
            Ok(s) => Some(s),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(None),
        }
    }
}

pub type Samples = Box<dyn Source<Item = i16> + Send>;

/// Ouvre un fichier audio, quel que soit son format. Un fichier qui fait échouer le décodeur est
/// illisible, sans plus : il ne doit pas arrêter le programme.
pub fn decoder(path: &str, looped: bool) -> Option<Samples> {
    std::panic::catch_unwind(|| -> Option<Samples> {
        if crate::mp4::is_mp4(Path::new(path)) {
            return Some(Box::new(crate::mp4::Mp4::open(Path::new(path), looped)?));
        }
        let f = BufReader::new(File::open(path).ok()?);
        Some(if looped { Box::new(Decoder::new_looped(f).ok()?) } else { Box::new(Decoder::new(f).ok()?) })
    })
    .ok()
    .flatten()
}

/// Même chose pour un fichier déjà lu en mémoire.
pub fn decoder_in_memory(bytes: Arc<[u8]>, looped: bool) -> Option<Samples> {
    std::panic::catch_unwind(|| -> Option<Samples> {
        let f = std::io::Cursor::new(bytes);
        Some(if looped { Box::new(Decoder::new_looped(f).ok()?) } else { Box::new(Decoder::new(f).ok()?) })
    })
    .ok()
    .flatten()
}

/// Même chose, en cherchant le fichier s'il a été déplacé.
fn open(path: &str, looped: bool) -> Option<Samples> {
    if crate::files::exists(path) {
        decoder(path, looped)
    } else {
        decoder(&find_moved(path)?, looped)
    }
}

/// Le saut dans ce format tombe-t-il à l'échantillon près ?
fn direct(path: &str) -> bool {
    Path::new(path).extension().is_some_and(|e| e.eq_ignore_ascii_case("mp3") || e.eq_ignore_ascii_case("wav"))
}

/// Au-delà, un fichier n'est pas gardé en mémoire : une heure en stéréo prend déjà 650 Mo.
const RAM_MAX: f64 = 3600.0;
/// Attente au plus du décodage d'une cartouche à l'appui : ensuite, elle est lue sur le disque.
const CART_WAIT: Duration = Duration::from_millis(40);
/// Échantillons par morceau : un nombre entier de trames jusqu'à 8 canaux.
const PART: usize = 1 << 18;

/// Fichier ouvert d'avance pour être joué de n'importe où sans attendre. Un format qui ne permet
/// pas d'aller droit à un instant (FLAC, OGG, M4A…) est décodé en mémoire, qu'il rend quand plus
/// personne ne s'en sert.
#[derive(Default)]
pub struct Ram(Mutex<RamState>);

#[derive(Default)]
struct RamState {
    /// Canaux et fréquence, dès que le fichier est ouvert.
    format: Option<(u16, u32)>,
    parts: Vec<Arc<[i16]>>,
    /// Plus rien à attendre : fichier entier en mémoire, ou à lire sur le disque.
    done: bool,
    /// À lire sur le disque : saut direct, fichier illisible ou trop long.
    disk: bool,
}

impl Ram {
    pub fn prepare(path: &str) -> Arc<Ram> {
        let ram = Arc::new(Ram::default());
        let (weak, path) = (Arc::downgrade(&ram), path.to_string());
        std::thread::spawn(move || {
            let full = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| fill(&weak, &path)));
            if full.ok().flatten().is_none() {
                if let Some(r) = weak.upgrade() {
                    let mut s = r.0.whole();
                    (s.disk, s.done) = (true, true);
                    s.parts = vec![];
                }
            }
        });
        ram
    }

    /// Plus rien à attendre.
    pub fn settled(&self) -> bool {
        self.0.whole().done
    }

    /// Attend au plus que cet instant soit décodé. `None` : à lire sur le disque.
    fn open_at(self: Arc<Self>, back: Option<f64>, at: f64) -> Option<Samples> {
        self.open_within(back, at, Duration::MAX)
    }

    /// Même chose, sans attendre plus longtemps que `wait` : le fil de l'antenne ne peut pas s'arrêter là.
    fn open_within(self: Arc<Self>, back: Option<f64>, at: f64, wait: Duration) -> Option<Samples> {
        let t0 = Instant::now();
        loop {
            {
                let s = self.0.whole();
                if s.disk {
                    return None;
                }
                if let Some((channels, rate)) = s.format {
                    let sample = |t: f64| (t.max(0.0) * rate as f64).round() as usize * channels as usize;
                    let mut i = sample(at);
                    let back = back.map(sample);
                    let len: usize = s.parts.iter().map(|p| p.len()).sum();
                    if i < len || s.done {
                        if let Some(b) = back.filter(|_| i >= len && len > 0) {
                            let b = if b < len { b } else { 0 };
                            i = b + (i - len) % (len - b);
                        }
                        let (part, k) = (s.parts.get(i / PART).cloned().unwrap_or_else(|| Arc::from([])), i / PART);
                        drop(s);
                        return Some(Box::new(RamSource { ram: self, part, k, i: i % PART, back, channels, rate }));
                    }
                }
            }
            if t0.elapsed() >= wait {
                return None;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// Décode le fichier entier par morceaux, qu'on peut jouer à mesure. `None` : à lire sur le disque.
fn fill(ram: &Weak<Ram>, path: &str) -> Option<()> {
    let mut src = open(path, false)?;
    if direct(path) && src.try_seek(Duration::from_millis(50)).is_ok() {
        return None;
    }
    if direct(path) {
        src = open(path, false)?;
    }
    let (channels, rate) = (src.channels(), src.sample_rate());
    let max = (RAM_MAX * rate as f64) as usize * channels as usize;
    ram.upgrade()?.0.whole().format = Some((channels, rate));
    let mut len = 0;
    loop {
        let part: Vec<i16> = src.by_ref().take(PART).collect();
        let last = part.len() < PART;
        len += part.len();
        if len > max {
            return None;
        }
        // Le mix a été fermé : inutile de continuer.
        let ram = ram.upgrade()?;
        let mut s = ram.0.whole();
        if !part.is_empty() {
            s.parts.push(part.into());
        }
        if last {
            s.done = true;
            return Some(());
        }
    }
}

struct RamSource {
    ram: Arc<Ram>,
    part: Arc<[i16]>,
    /// Rang du morceau en cours, et de l'échantillon dedans.
    k: usize,
    i: usize,
    /// En boucle : échantillon où il reprend.
    back: Option<usize>,
    channels: u16,
    rate: u32,
}

impl Iterator for RamSource {
    type Item = i16;
    fn next(&mut self) -> Option<i16> {
        if self.i >= self.part.len() {
            let s = whole(&self.ram.0);
            let k = if self.part.is_empty() { self.k } else { self.k + 1 };
            let next = match s.parts.get(k) {
                Some(p) => Some((k, p.clone(), 0)),
                None if self.back.is_some() && s.done && !s.disk => {
                    let len: usize = s.parts.iter().map(|p| p.len()).sum();
                    let b = self.back.filter(|b| *b < len).unwrap_or(0);
                    s.parts.get(b / PART).map(|p| (b / PART, p.clone(), b % PART))
                }
                // Le décodage va bien plus vite que la lecture ; au pire, un silence.
                None if !s.done => return Some(0),
                None => None,
            };
            let (k, part, i) = next?;
            (self.k, self.part, self.i) = (k, part, i);
        }
        self.i += 1;
        self.part.get(self.i - 1).copied()
    }
}

impl Source for RamSource {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> u16 {
        self.channels
    }
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

/// Passage joué en boucle : gardé en mémoire au premier tour, puis repris à l'échantillon près.
struct Lap {
    src: Samples,
    /// Passage gardé, par morceaux : l'allonger ne recopie jamais ce qui précède.
    kept: Vec<Vec<i16>>,
    /// Échantillons gardés.
    got: usize,
    /// Échantillons du passage ; revu à la baisse si le fichier est plus court.
    len: usize,
    i: usize,
    channels: u16,
    rate: u32,
}

/// Échantillons par morceau gardé : environ un tiers de seconde.
const LAP_PART: usize = 1 << 15;

impl Lap {
    fn new(src: Samples, secs: f64) -> Lap {
        let (channels, rate) = (src.channels(), src.sample_rate());
        let len = if secs.is_finite() { (secs.max(0.05) * rate as f64).round() as usize * channels as usize } else { usize::MAX };
        // De quoi noter une heure de morceaux sans agrandir la liste ; leur mémoire n'est prise qu'à mesure.
        let room = len.min(3600 * rate as usize * channels as usize) / LAP_PART + 1;
        Lap { src, kept: Vec::with_capacity(room), got: 0, len, i: 0, channels, rate }
    }
}

impl Iterator for Lap {
    type Item = i16;
    fn next(&mut self) -> Option<i16> {
        if self.i >= self.len {
            self.i = 0;
        }
        if self.i == self.got {
            match self.src.next() {
                Some(s) => {
                    if self.got % LAP_PART == 0 {
                        self.kept.push(Vec::with_capacity(LAP_PART.min(self.len - self.got)));
                    }
                    self.kept.last_mut()?.push(s);
                    self.got += 1;
                }
                None if self.got == 0 => return None,
                None => (self.len, self.i) = (self.got, 0),
            }
        }
        self.i += 1;
        Some(self.kept[(self.i - 1) / LAP_PART][(self.i - 1) % LAP_PART])
    }
}

impl Source for Lap {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> u16 {
        self.channels
    }
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

/// Fichier joué en boucle : au bout, il reprend à un point donné. Le tour suivant est ouvert d'avance, hors du fil
/// audio, pour enchaîner sans blanc.
struct Rounds {
    src: Samples,
    again: Arc<dyn Fn() -> Option<Samples> + Send + Sync>,
    /// Vide tant que le tour suivant s'ouvre ; `Some(None)` s'il n'a pas pu l'être.
    ready: Arc<Mutex<Option<Option<Samples>>>>,
    /// Fil qui ouvre le tour suivant. Il reçoit le tour fini, pour fermer son fichier hors du fil audio.
    next: std::sync::mpsc::SyncSender<Samples>,
    /// À l'antenne : un tour pas encore prêt donne du silence, sans jamais ouvrir de fichier dans le fil audio.
    live: Arc<AtomicBool>,
    /// Échantillons de silence donnés en attendant.
    gap: usize,
    channels: u16,
    rate: u32,
}

/// `open` rend le fichier depuis son début ; la lecture part de `at`, trouvé avant de passer à l'antenne.
pub fn rounds(back: f64, at: f64, open: impl Fn() -> Option<Samples> + Send + Sync + 'static) -> Option<Samples> {
    let src = open()?;
    let (channels, rate) = (src.channels(), src.sample_rate());
    let again = Arc::new(move || {
        let mut s = open()?;
        // Point de reprise au-delà du fichier : depuis le début.
        if skip(&mut s, back) { Some(s) } else { open() }
    });
    let live = Arc::new(AtomicBool::new(false));
    let ready: Arc<Mutex<Option<Option<Samples>>>> = Default::default();
    let (next, asks) = std::sync::mpsc::sync_channel::<Samples>(4);
    let (reopen, out) = (again.clone(), Arc::downgrade(&ready));
    std::thread::spawn(move || {
        for old in asks {
            drop(old);
            let s = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| reopen())).ok().flatten();
            let Some(r) = out.upgrade() else { return };
            *whole(&r) = Some(s);
        }
    });
    let _ = next.try_send(Box::new(rodio::source::Empty::new()));
    let r = Rounds { src, again, ready, next, live: live.clone(), gap: 0, channels, rate };
    let mut r: Samples = Box::new(r);
    skip(&mut r, at);
    live.store(true, Ordering::Relaxed);
    Some(r)
}

impl Iterator for Rounds {
    type Item = i16;
    fn next(&mut self) -> Option<i16> {
        // Le silence s'arrête à la fin d'une trame : sinon la gauche et la droite seraient échangées.
        let whole_frame = self.gap % self.channels.max(1) as usize == 0;
        if self.gap == 0 {
            if let Some(s) = self.src.next() {
                return Some(s);
            }
        }
        let ready = if whole_frame { whole(&self.ready).take() } else { None };
        let new = match ready {
            Some(s) => s?,
            None if self.live.load(Ordering::Relaxed) => {
                self.gap += 1;
                return Some(0);
            }
            None => (self.again)()?,
        };
        self.gap = 0;
        let _ = self.next.try_send(std::mem::replace(&mut self.src, new));
        self.src.next()
    }
}

impl Source for Rounds {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> u16 {
        self.channels
    }
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

/// Ouvre un fichier à la position `at`. Sans saut exact, il est décodé depuis son début.
pub fn open_at(path: &str, back: Option<f64>, at: f64) -> Option<Samples> {
    if let Some(back) = back {
        let p = path.to_string();
        return rounds(back, at, move || open(&p, false));
    }
    // Le décodeur a besoin de quelques trames pour se remettre en route.
    const RUN_UP: f64 = 0.3;
    let mut src = open(path, false)?;
    if direct(path) && at > 2.0 * RUN_UP {
        let from = ((at - RUN_UP) * 1000.0).floor() / 1000.0;
        if src.try_seek(Duration::from_secs_f64(from)).is_ok() {
            skip(&mut src, at - from);
            return Some(src);
        }
        src = open(path, false)?;
    }
    skip(&mut src, at);
    Some(src)
}

/// Avance de `secs` secondes. Faux si le fichier est fini.
pub fn skip(src: &mut Samples, secs: f64) -> bool {
    let frames = (secs.max(0.0) * src.sample_rate() as f64).round() as usize;
    match frames * src.channels() as usize {
        0 => true,
        n => src.nth(n - 1).is_some(),
    }
}

/// Valeur spéciale pour les sorties audio : fonctionne en interne sans carte son (alimente toujours le bus webcast).
pub const INTERNAL_OUT: &str = "Interne";
/// Valeur spéciale pour les cartes d'acquisition / entrées : aucune carte sélectionnée.
pub const NONE_DEVICE: &str = "Aucune";

pub fn output_devices() -> Vec<String> {
    let mut v = vec!["Sortie par défaut".to_string(), INTERNAL_OUT.to_string()];
    if let Ok(devs) = cpal::default_host().output_devices() {
        for d in devs {
            if let Ok(n) = d.name() {
                v.push(n);
            }
        }
    }
    v
}

pub fn input_devices() -> Vec<String> {
    let mut v = vec!["Entrée par défaut".to_string(), NONE_DEVICE.to_string()];
    if let Ok(devs) = cpal::default_host().input_devices() {
        for d in devs {
            if let Ok(n) = d.name() {
                v.push(n);
            }
        }
    }
    v
}

// ---------------------------------------------------------------- Enregistreur

type Writing = std::thread::JoinHandle<Result<(), String>>;

/// Écrit un WAV dans sa propre tâche : un disque lent (antivirus, NAS) ne retarde jamais la carte son.
fn wav_writer(path: &Path, spec: hound::WavSpec) -> Result<(std::sync::mpsc::SyncSender<Vec<i16>>, Writing), String> {
    let mut w = hound::WavWriter::create(path, spec).map_err(|e| e.to_string())?;
    let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<i16>>(REC_LATE);
    let task = std::thread::spawn(move || {
        // À la première erreur, la tâche se termine : l'enregistreur le voit et prévient aussitôt.
        let res = rx.into_iter().try_for_each(|v| v.iter().try_for_each(|s| w.write_sample(*s)));
        // Même après une erreur : ce qui est déjà écrit reste lisible.
        let end = w.finalize();
        res.and(end).map_err(|e| tf!("Impossible d'écrire le fichier : {}", e))
    });
    Ok((tx, task))
}

/// Paquets de la carte en attente d'écriture (une à trois minutes de son). Au-delà, ils sont perdus : un disque bloqué
/// ne remplit pas la mémoire.
pub const REC_LATE: usize = 20_000;

/// Attente au plus de la fin d'écriture d'une prise : au-delà, l'interface et l'antenne ne restent pas figées.
const WRITE_WAIT: Duration = Duration::from_millis(1500);

pub struct RecFormat {
    pub codec: Codec,
    pub bitrate: u32,
    pub ffmpeg: String,
    pub mono: bool,
}

/// Entrée son ouverte. Sur Mac, `cpal` laisse tourner une carte (autre que celle par défaut) après sa
/// fermeture : elle est arrêtée d'abord, sinon chaque réouverture ajoute une copie du son.
pub struct Capture(cpal::Stream, Arc<AtomicBool>);

impl Capture {
    pub fn new(s: cpal::Stream) -> Self {
        Capture(s, Default::default())
    }

    /// `lost` devient vrai quand la carte signale une erreur.
    pub fn watched(s: cpal::Stream, lost: Arc<AtomicBool>) -> Self {
        Capture(s, lost)
    }

    pub fn lost(&self) -> bool {
        self.1.load(Ordering::Relaxed)
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.0.pause();
    }
}

pub struct Recorder {
    stream: Option<Capture>,
    /// Destination des échantillons du micro : une tâche les encode ou les écrit.
    writer: Arc<Mutex<Option<std::sync::mpsc::SyncSender<Vec<i16>>>>>,
    encoder: Option<Writing>,
    /// Prises arrêtées dont le fichier se termine encore.
    closing: Vec<Writing>,
    level: Arc<AtomicU32>,
    level_l: Arc<AtomicU32>,
    level_r: Arc<AtomicU32>,
    pub paused: Arc<AtomicBool>,
    downmix_mono: Arc<AtomicBool>,
    pub started: Option<Instant>,
    pub accumulated: f64,
    pub pause_started: Option<Instant>,
    pub path: Option<PathBuf>,
    pub error: Option<String>,
    spec: Option<hound::WavSpec>,
    pub armed_device: String,
    /// Dernière ouverture essayée.
    tried: Option<Instant>,
    /// C'est la carte qui manque : elle sera réessayée. Les autres erreurs restent affichées.
    absent: bool,
    /// Dernier son reçu de la carte, en millisecondes depuis `clock`, et erreur qu'elle a signalée.
    heard: Arc<AtomicU64>,
    lost: Arc<Mutex<Option<String>>>,
    /// Du son a été perdu parce que le disque ne suit pas.
    late: Arc<AtomicBool>,
    clock: Instant,
    /// Crêtes de l'enregistrement en cours, au pas de `PEAKS_PER_SEC`.
    pub peaks: Vec<f32>,
    /// Lancé par un événement programmé : lui seul est arrêté par un événement.
    pub by_event: bool,
}

impl Default for Recorder {
    fn default() -> Self {
        Recorder {
            stream: None,
            writer: Arc::new(Mutex::new(None)),
            encoder: None,
            closing: vec![],
            level: Arc::new(AtomicU32::new(0)),
            level_l: Arc::new(AtomicU32::new(0)),
            level_r: Arc::new(AtomicU32::new(0)),
            paused: Arc::new(AtomicBool::new(false)),
            downmix_mono: Arc::new(AtomicBool::new(false)),
            started: None,
            accumulated: 0.0,
            pause_started: None,
            path: None,
            error: None,
            spec: None,
            armed_device: String::new(),
            tried: None,
            absent: false,
            heard: Arc::new(AtomicU64::new(0)),
            lost: Arc::new(Mutex::new(None)),
            late: Default::default(),
            clock: Instant::now(),
            peaks: vec![],
            by_event: false,
        }
    }
}

impl Recorder {
    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }
    pub fn levels_lr(&self) -> [f32; 2] {
        [
            f32::from_bits(self.level_l.load(Ordering::Relaxed)),
            f32::from_bits(self.level_r.load(Ordering::Relaxed)),
        ]
    }
    pub fn is_armed(&self) -> bool {
        self.stream.is_some()
    }
    pub fn is_recording(&self) -> bool {
        self.started.is_some()
    }
    pub fn elapsed(&self) -> f64 {
        match (self.started, self.pause_started) {
            (Some(_), Some(_)) => self.accumulated,
            (Some(s), None) => self.accumulated + s.elapsed().as_secs_f64(),
            _ => self.accumulated,
        }
    }

    /// Faut-il ouvrir la carte ? Une carte en erreur est réessayée toutes les cinq secondes : elle peut être rebranchée.
    pub fn due(&self) -> bool {
        !self.is_armed() && (self.error.is_none() || (self.absent && self.tried.is_none_or(|t| t.elapsed() > Duration::from_secs(5))))
    }

    /// Une même erreur n'est notée au journal qu'une fois.
    fn fail(&mut self, level: &str, msg: String) {
        if self.error.as_ref() != Some(&msg) {
            crate::logger::log(level, &msg);
        }
        self.error = Some(msg);
        self.absent = true;
    }

    /// Ouvre la carte d'acquisition (vumètre actif) sans enregistrer.
    pub fn arm(&mut self, device: &str) {
        if self.stream.is_some() && self.armed_device == device {
            return;
        }
        self.stream = None;
        // Retenue même si l'ouverture échoue : sinon elle serait réessayée à chaque image.
        (self.armed_device, self.tried, self.absent) = (device.to_string(), Some(Instant::now()), false);
        // Neufs à chaque ouverture : l'ancienne carte peut encore se plaindre.
        self.heard = Arc::new(AtomicU64::new(self.clock.elapsed().as_millis() as u64));
        self.lost = Arc::new(Mutex::new(None));
        if device == NONE_DEVICE {
            return;
        }
        if let Some(e) = crate::mic_right::refused() {
            self.fail("ERROR", e.into());
            return;
        }
        let host = cpal::default_host();
        let mut dev = None;
        if device != "Entrée par défaut" && !device.trim().is_empty() {
            if let Ok(devs) = host.input_devices() {
                let want = device.trim().to_lowercase();
                let mut fallback_sub = None;
                for d in devs {
                    if let Ok(n) = d.name() {
                        if n == device || n.trim().to_lowercase() == want {
                            dev = Some(d);
                            break;
                        }
                        if fallback_sub.is_none() && (n.to_lowercase().contains(&want) || want.contains(&n.to_lowercase())) {
                            fallback_sub = Some(d);
                        }
                    }
                }
                if dev.is_none() {
                    dev = fallback_sub;
                }
            }
            if dev.is_none() {
                let msg = tf!("Carte d'acquisition « {device} » introuvable");
                self.fail("WARN", msg);
                return;
            }
        }
        let dev = match dev.or_else(|| host.default_input_device()) {
            Some(d) => d,
            None => {
                let msg = t!("Aucune carte d'acquisition (micro) trouvée").to_string();
                self.fail("ERROR", msg);
                return;
            }
        };
        let actual_name = dev.name().unwrap_or_else(|_| device.to_string());
        let supported_ok = |f: cpal::SampleFormat| {
            matches!(
                f,
                cpal::SampleFormat::F32
                    | cpal::SampleFormat::I16
                    | cpal::SampleFormat::U16
                    | cpal::SampleFormat::I32
                    | cpal::SampleFormat::F64
            )
        };
        let cfg = match dev.default_input_config().ok().filter(|c| supported_ok(c.sample_format())) {
            Some(c) => c,
            None => {
                let alt = dev.supported_input_configs().ok().and_then(|mut it| {
                    it.find(|r| supported_ok(r.sample_format())).map(|r| r.with_max_sample_rate())
                });
                match alt {
                    Some(c) => c,
                    None => {
                        let msg = tf!("Carte acquisition « {actual_name} » : aucune configuration audio compatible");
                        self.fail("ERROR", msg);
                        return;
                    }
                }
            }
        };
        let channels = cfg.channels();
        self.spec = Some(hound::WavSpec {
            channels,
            sample_rate: cfg.sample_rate().0,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        });
        let writer = self.writer.clone();
        let level = self.level.clone();
        let level_l = self.level_l.clone();
        let level_r = self.level_r.clone();
        let paused = self.paused.clone();
        let downmix_mono = self.downmix_mono.clone();
        let ch_count = channels.max(1) as usize;
        let sr = cfg.sample_rate().0.max(1) as f32;
        let err_name = actual_name.clone();
        let (lost, heard, clock, late) = (self.lost.clone(), self.heard.clone(), self.clock, self.late.clone());
        let err_fn = move |e| {
            crate::logger::log("ERROR", &format!("Flux acquisition « {err_name} » : {e}"));
            *whole(&lost) = Some(tf!("Carte acquisition « {err_name} » : {e}"));
        };
        let sc: cpal::StreamConfig = cfg.clone().into();
        let handle = move |data: &[f32]| {
            heard.store(clock.elapsed().as_millis() as u64, Ordering::Relaxed);
            let mut pl = 0f32;
            let mut pr = 0f32;
            let frames = data.len() / ch_count;
            if ch_count >= 2 {
                for frame in data.chunks_exact(ch_count) {
                    pl = pl.max(frame[0].abs());
                    pr = pr.max(frame[1].abs());
                }
            } else {
                for &s in data {
                    let a = s.abs();
                    pl = pl.max(a);
                    pr = pl;
                }
            }
            let peak = pl.max(pr);
            // Décroissance indépendante de la taille du buffer (constante de temps ~180 ms).
            let dt = (frames.max(1) as f32) / sr;
            let decay = (-dt / 0.18).exp();
            let smooth = |atom: &AtomicU32, p: f32| {
                let old = f32::from_bits(atom.load(Ordering::Relaxed));
                let v = if p >= old { p } else { (old * decay).max(p) };
                atom.store(v.to_bits(), Ordering::Relaxed);
            };
            smooth(&level_l, pl);
            smooth(&level_r, pr);
            smooth(&level, peak);
            if paused.load(Ordering::Relaxed) {
                return;
            }
            let mono = downmix_mono.load(Ordering::Relaxed) && ch_count >= 2;
            if let Some(tx) = whole(&writer).as_ref() {
                let sample = |s: f32| (s.clamp(-1.0, 1.0) * 32767.0) as i16;
                let buf: Vec<i16> = if mono {
                    data.chunks_exact(ch_count).map(|frame| sample(frame.iter().sum::<f32>() / ch_count as f32)).collect()
                } else {
                    data[..frames * ch_count].iter().map(|&s| sample(s)).collect()
                };
                if let Err(std::sync::mpsc::TrySendError::Full(_)) = tx.try_send(buf) {
                    late.store(true, Ordering::Relaxed);
                }
            }
        };
        let stream = match cfg.sample_format() {
            cpal::SampleFormat::F32 => {
                let h = handle;
                dev.build_input_stream(&sc, move |d: &[f32], _| h(d), err_fn, None)
            }
            cpal::SampleFormat::I16 => {
                let (h, mut v) = (handle, Vec::<f32>::new());
                dev.build_input_stream(
                    &sc,
                    move |d: &[i16], _| {
                        v.clear();
                        v.extend(d.iter().map(|s| *s as f32 / 32768.0));
                        h(&v)
                    },
                    err_fn,
                    None,
                )
            }
            cpal::SampleFormat::U16 => {
                let (h, mut v) = (handle, Vec::<f32>::new());
                dev.build_input_stream(
                    &sc,
                    move |d: &[u16], _| {
                        v.clear();
                        v.extend(d.iter().map(|s| (*s as f32 - 32768.0) / 32768.0));
                        h(&v)
                    },
                    err_fn,
                    None,
                )
            }
            cpal::SampleFormat::I32 => {
                let (h, mut v) = (handle, Vec::<f32>::new());
                dev.build_input_stream(
                    &sc,
                    move |d: &[i32], _| {
                        v.clear();
                        v.extend(d.iter().map(|s| *s as f32 / 2_147_483_648.0));
                        h(&v)
                    },
                    err_fn,
                    None,
                )
            }
            cpal::SampleFormat::F64 => {
                let (h, mut v) = (handle, Vec::<f32>::new());
                dev.build_input_stream(
                    &sc,
                    move |d: &[f64], _| {
                        v.clear();
                        v.extend(d.iter().map(|s| *s as f32));
                        h(&v)
                    },
                    err_fn,
                    None,
                )
            }
            f => {
                let msg = tf!("Format non pris en charge : {:?}", f);
                self.fail("ERROR", msg);
                return;
            }
        };
        match stream {
            Ok(s) => {
                if let Err(e) = s.play() {
                    let msg = tf!("Impossible de démarrer la carte « {actual_name} » : {e}");
                    self.fail("ERROR", msg);
                    return;
                }
                crate::logger::log(
                    "INFO",
                    &format!(
                        "Carte acquisition démarrée : {actual_name} ({} Hz, {} ch, {:?})",
                        cfg.sample_rate().0,
                        channels,
                        cfg.sample_format()
                    ),
                );
                self.stream = Some(Capture::new(s));
                self.error = None;
            }
            Err(e) => {
                let msg = tf!("Carte acquisition « {actual_name} » : {e}");
                self.fail("ERROR", msg);
            }
        }
    }

    pub fn disarm(&mut self) {
        if !self.is_recording() {
            self.stream = None;
            self.level.store(0f32.to_bits(), Ordering::Relaxed);
            self.level_l.store(0f32.to_bits(), Ordering::Relaxed);
            self.level_r.store(0f32.to_bits(), Ordering::Relaxed);
        }
    }

    /// Le fichier de la dernière prise n'est pas encore entièrement écrit.
    pub fn writing(&self) -> bool {
        !self.closing.is_empty()
    }

    /// À appeler à chaque image : retient le niveau pour dessiner l'enregistrement en cours. Rend la raison si
    /// la prise vient de s'interrompre toute seule.
    pub fn poll(&mut self) -> Option<String> {
        let before = self.is_recording().then(|| self.path.clone()).flatten();
        let mut cut = None;
        // Plus rien ne s'écrit : disque plein, dossier réseau perdu, ffmpeg arrêté.
        if self.is_recording() && self.encoder.as_ref().is_some_and(|t| t.is_finished()) {
            let e = self.encoder.take().and_then(|t| t.join().ok()).and_then(Result::err);
            cut = Some(e.unwrap_or_else(|| t!("Le fichier ne s'écrit plus").into()));
        }
        // La carte a signalé une erreur et n'envoie plus rien : débranchée. Un simple accroc, lui, continue.
        let silent = (self.clock.elapsed().as_millis() as u64).saturating_sub(self.heard.load(Ordering::Relaxed));
        if self.late.swap(false, Ordering::Relaxed) && self.is_recording() && self.error.is_none() {
            let e = t!("Le disque ne suit pas : une partie de l'enregistrement est perdue");
            crate::logger::log("ERROR", e);
            self.error = Some(e.into());
        }
        if self.stream.is_some() && silent > 1000 {
            if let Some(e) = whole(&self.lost).take() {
                self.stream = None;
                for l in [&self.level, &self.level_l, &self.level_r] {
                    l.store(0f32.to_bits(), Ordering::Relaxed);
                }
                self.error = Some(e.clone());
                // Une prise coupée laisse son message : il dit où est ce qui a pu être écrit.
                (self.absent, self.tried) = (!self.is_recording(), Some(Instant::now()));
                cut = cut.or(Some(e));
            }
        }
        if let Some(e) = cut.take().filter(|_| self.is_recording()) {
            self.stop_now();
            let msg = match before {
                Some(p) => tf!("Enregistrement interrompu : {e}. Ce qui a pu être écrit : {}", p.display()),
                None => tf!("Enregistrement interrompu : {e}."),
            };
            crate::logger::log("ERROR", &msg);
            self.error = Some(msg.clone());
            cut = Some(msg);
        }
        let mut i = 0;
        while i < self.closing.len() {
            if self.closing[i].is_finished() {
                if let Ok(Err(e)) = self.closing.remove(i).join() {
                    crate::logger::log("ERROR", &format!("Enregistrement : {e}"));
                    self.error = Some(e);
                }
            } else {
                i += 1;
            }
        }
        if self.is_recording() {
            let n = (self.elapsed() * PEAKS_PER_SEC) as usize;
            if n > self.peaks.len() {
                let l = self.level().min(1.0);
                self.peaks.resize(n, l);
            }
        }
        cut
    }

    /// Lance l'enregistrement. Si l'encodage est impossible, le fichier est écrit en WAV.
    pub fn start(&mut self, path: PathBuf, device: &str, fmt: &RecFormat) {
        if self.is_recording() {
            return;
        }
        self.error = None;
        self.arm(device);
        if !self.is_armed() && self.error.is_none() {
            self.error = Some(t!("Aucune carte d'acquisition n'est choisie : l'enregistrement ne peut pas partir").into());
        }
        let mut spec = match self.spec {
            Some(s) if self.is_armed() => s,
            _ => return,
        };
        self.downmix_mono.store(fmt.mono, Ordering::Relaxed);
        if fmt.mono {
            spec.channels = 1;
        }
        if let Some(parent) = path.parent() {
            if let Err(e) = crate::files::make_dir(&parent.to_string_lossy()) {
                self.error = Some(tf!("Dossier des enregistrements inaccessible ({}) : {e}", parent.display()));
                return;
            }
        }
        let mut path = path;
        let mut out = None;
        if fmt.codec != Codec::Wav {
            match crate::streaming::file_encoder(&fmt.ffmpeg, fmt.codec, fmt.bitrate, spec.sample_rate, spec.channels, &path) {
                Ok((tx, task)) => {
                    self.encoder = Some(task);
                    out = Some(tx);
                }
                Err(e) => {
                    self.error = Some(tf!("{e} : enregistrement en WAV"));
                    path.set_extension("wav");
                }
            }
        }
        if out.is_none() {
            match wav_writer(&path, spec) {
                Ok((tx, task)) => {
                    self.encoder = Some(task);
                    out = Some(tx);
                }
                Err(e) => {
                    self.error = Some(tf!("Impossible d'écrire le fichier : {}", e));
                    return;
                }
            }
        }
        self.peaks.clear();
        self.paused.store(false, Ordering::Relaxed);
        self.accumulated = 0.0;
        self.pause_started = None;
        self.path = Some(path);
        self.by_event = false;
        self.started = Some(Instant::now());
        *whole(&self.writer) = out;
    }

    pub fn toggle_pause(&mut self) {
        if !self.is_recording() {
            return;
        }
        if let Some(_p) = self.pause_started.take() {
            self.started = Some(Instant::now());
            self.paused.store(false, Ordering::Relaxed);
        } else {
            if let Some(s) = self.started {
                self.accumulated += s.elapsed().as_secs_f64();
            }
            self.pause_started = Some(Instant::now());
            self.paused.store(true, Ordering::Relaxed);
        }
    }

    /// Termine l'enregistrement ; renvoie le fichier, prêt à être lu, et sa durée.
    pub fn stop(&mut self) -> Option<(PathBuf, f64)> {
        self.stop_within(WRITE_WAIT)
    }

    /// Termine l'enregistrement sans attendre : le fichier se finit en arrière-plan.
    pub fn stop_now(&mut self) -> Option<(PathBuf, f64)> {
        self.stop_within(Duration::ZERO)
    }

    /// Avant de quitter : laisse le temps aux fichiers en cours de se terminer.
    pub fn finish(&mut self) {
        self.stop_now();
        let t = Instant::now();
        while self.closing.iter().any(|c| !c.is_finished()) && t.elapsed() < Duration::from_secs(15) {
            std::thread::sleep(Duration::from_millis(5));
        }
        self.poll();
    }

    fn stop_within(&mut self, wait: Duration) -> Option<(PathBuf, f64)> {
        if !self.is_recording() {
            return None;
        }
        let dur = self.elapsed();
        self.started = None;
        self.pause_started = None;
        self.accumulated = dur;
        // Fermer le canal : la tâche d'écriture termine le fichier.
        drop(whole(&self.writer).take());
        if let Some(task) = self.encoder.take() {
            let t = Instant::now();
            while !task.is_finished() && t.elapsed() < wait {
                std::thread::sleep(Duration::from_millis(2));
            }
            if !task.is_finished() && !wait.is_zero() {
                self.error = Some(t!("Le fichier enregistré n'est pas encore terminé : le disque est très lent").into());
            }
            self.closing.push(task);
            self.poll();
        }
        self.path.clone().map(|p| (p, dur))
    }
}

// ---------------------------------------------------------------- Analyse

#[derive(Clone)]
pub struct Analysis {
    pub duration: f64,
    /// crêtes 0..1, 20 valeurs par seconde
    pub peaks: Vec<f32>,
    pub real: bool,
}

pub const PEAKS_PER_SEC: f64 = 20.0;

pub struct Analyzer {
    tx: Sender<(String, f64)>,
    pub results: Arc<Mutex<HashMap<String, Analysis>>>,
    missing: Arc<Mutex<std::collections::HashSet<String>>>,
    pending: std::collections::HashSet<String>,
    /// Dernière demande de chaque fichier, pour oublier les plus anciennes.
    asked: HashMap<String, u64>,
    clock: u64,
}

/// Formes d'onde gardées en mémoire (environ 19 Ko pour 4 minutes).
const KEPT_WAVES: usize = 400;

impl Analyzer {
    pub fn new() -> Self {
        let (tx, rx) = channel::<(String, f64)>();
        let results: Arc<Mutex<HashMap<String, Analysis>>> = Arc::new(Mutex::new(HashMap::new()));
        let missing: Arc<Mutex<std::collections::HashSet<String>>> = Arc::new(Mutex::new(std::collections::HashSet::new()));
        let r2 = results.clone();
        let m2 = missing.clone();
        // Deux à la fois : une émission de trois heures ne fait pas attendre les titres courts.
        let rx = Arc::new(Mutex::new(rx));
        for _ in 0..2 {
            let (rx, r2, m2) = (rx.clone(), r2.clone(), m2.clone());
            std::thread::spawn(move || loop {
                crate::priority::low();
                let Ok((path, _fallback)) = rx.whole().recv() else { return };
                // Un fichier qui fait échouer son décodeur est illisible, lui seul.
                let found = std::panic::catch_unwind(|| analyze_file(&path)).ok().flatten();
                if let Some(a) = found {
                    r2.whole().insert(path, a);
                } else {
                    m2.whole().insert(path);
                }
            });
        }
        Analyzer { tx, results, missing, pending: Default::default(), asked: Default::default(), clock: 0 }
    }

    /// Au-delà de `KEPT_WAVES`, oublie les moins demandées. Un quart d'un coup, pour ne pas trier à chaque fois.
    fn forget_old(&mut self) {
        let mut done = self.results.whole();
        if done.len() <= KEPT_WAVES {
            return;
        }
        let mut ages: Vec<(u64, String)> = done.keys().map(|p| (self.asked.get(p).copied().unwrap_or(0), p.clone())).collect();
        ages.sort_unstable();
        for (_, p) in ages.into_iter().take(done.len() - KEPT_WAVES * 3 / 4) {
            done.remove(&p);
            self.pending.remove(&p);
            self.asked.remove(&p);
        }
    }

    pub fn get(&mut self, path: &str, fallback_duration: f64) -> Option<Analysis> {
        self.clock += 1;
        match self.asked.get_mut(path) {
            Some(t) => *t = self.clock,
            None => {
                self.asked.insert(path.into(), self.clock);
                self.forget_old();
            }
        }
        if let Some(a) = self.results.whole().get(path) {
            return Some(a.clone());
        }
        if self.missing.whole().contains(path) {
            return None;
        }
        if !self.pending.contains(path) {
            self.pending.insert(path.to_string());
            let _ = self.tx.send((path.to_string(), fallback_duration));
        }
        None
    }

    /// L'analyse a échoué : fichier absent ou illisible.
    pub fn unreadable(&self, path: &str) -> bool {
        self.missing.whole().contains(path)
    }

    /// Analyse ces fichiers d'avance, un à la fois pour laisser passer les autres demandes.
    pub fn ahead<'a>(&mut self, paths: impl Iterator<Item = &'a str>) {
        let next = {
            let (done, missing) = (self.results.whole(), self.missing.whole());
            paths.into_iter().find(|p| !done.contains_key(*p) && !missing.contains(*p))
        };
        if let Some(p) = next {
            let _ = self.get(p, 1.0);
        }
    }

    /// Oublie les fichiers précédemment introuvables (ex. après ajout d'un dossier musical).
    pub fn clear_missing(&mut self) {
        let mut m = self.missing.whole();
        for p in m.drain() {
            self.pending.remove(&p);
        }
    }
}

pub fn analyze_file(path: &str) -> Option<Analysis> {
    if path.is_empty() {
        return None;
    }
    let resolved;
    let actual_path = if crate::files::exists(path) {
        path
    } else if let Some(found) = find_moved(path) {
        resolved = found;
        &resolved
    } else {
        return None;
    };
    Some(analyze(decoder(actual_path, false)?))
}

/// Décode un son en entier pour en relever la durée et les crêtes.
pub fn analyze(dec: Samples) -> Analysis {
    let sr = dec.sample_rate() as f64;
    let ch = dec.channels() as f64;
    let per_bin = ((sr * ch) / PEAKS_PER_SEC).max(1.0) as usize;
    let mut peaks = Vec::new();
    let mut cur = 0i32;
    let mut n = 0usize;
    let mut total: u64 = 0;
    for s in dec {
        let v = (s as i32).abs();
        if v > cur {
            cur = v;
        }
        n += 1;
        total += 1;
        if n >= per_bin {
            peaks.push(cur as f32 / 32768.0);
            cur = 0;
            n = 0;
        }
    }
    if n > 0 {
        peaks.push(cur as f32 / 32768.0);
    }
    let duration = total as f64 / (sr * ch).max(1.0);
    Analysis { duration, peaks, real: true }
}

/// Détecte automatiquement le début et la fin (Next) utiles d'un fichier audio
/// à partir de son enveloppe de crêtes (20 valeurs/s), avec un seuil adaptatif
/// basé sur le niveau global (90e percentile des zones actives).
/// Laisse une marge avant l'attaque (100 ms) et une marge généreuse en fin (350 ms)
/// pour ne jamais couper la parole ou une fin de son trop tôt.
pub fn detect_trim(peaks: &[f32], duration: f64) -> (f64, f64) {
    if peaks.is_empty() || duration <= 0.2 {
        return (0.0, duration.max(0.0));
    }
    let mut active: Vec<f32> = peaks.iter().copied().filter(|&v| v > 0.002).collect();
    if active.is_empty() {
        return (0.0, duration);
    }
    active.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let max_p = *active.last().unwrap_or(&0.0);
    if max_p < 0.005 {
        return (0.0, duration);
    }
    let p90 = active[(active.len() * 90 / 100).min(active.len() - 1)];
    // Seuil adaptatif relatif au niveau global (protégé par un plancher anti-souffle).
    let start_thr = (p90 * 0.10).clamp(0.006, 0.10);
    let end_thr = (p90 * 0.07).clamp(0.005, 0.08);
    let strong_thr = p90 * 0.25;

    let mut start_bin = 0usize;
    let mut found_start = false;
    for i in 0..peaks.len() {
        let ok = peaks[i] >= strong_thr
            || (peaks[i] >= start_thr && peaks.get(i + 1).is_some_and(|&n| n >= start_thr));
        if ok {
            start_bin = i;
            found_start = true;
            break;
        }
    }
    if !found_start {
        return (0.0, duration);
    }

    let mut end_bin = peaks.len().saturating_sub(1);
    for i in (start_bin..peaks.len()).rev() {
        if peaks[i] >= end_thr {
            end_bin = i;
            break;
        }
    }

    // Marges de sécurité : 100 ms avant le début, 350 ms après la fin détectée.
    let start = ((start_bin as f64 / PEAKS_PER_SEC) - 0.10).max(0.0);
    let end = (((end_bin + 1) as f64 / PEAKS_PER_SEC) + 0.35).min(duration);
    if end <= start + 0.15 {
        return (0.0, duration);
    }
    (start, end)
}

/// Fin de la parole dans une voix : dernier passage au niveau de la voix, prolongé tant que le son ne
/// retombe pas. Une respiration, un clic de souris ou un bruit isolé ensuite ne comptent pas.
pub fn speech_end(peaks: &[f32], duration: f64) -> f64 {
    let mut lv: Vec<f32> = peaks.iter().copied().filter(|v| *v > 0.002).collect();
    lv.sort_by(f32::total_cmp);
    let Some(&loud) = lv.get(lv.len() * 9 / 10) else { return duration };
    // Le bruit de fond de la pièce ne doit pas passer pour de la voix.
    let noise = lv[lv.len() / 20];
    let voice = loud * 0.25;
    let quiet = (loud * 0.08).max(noise * 2.0).clamp(0.004, voice.max(0.004));
    let mut end: Option<usize> = None;
    let mut i = 0;
    while i < peaks.len() {
        if peaks[i] < quiet {
            i += 1;
            continue;
        }
        let from = i;
        while i < peaks.len() && peaks[i] >= quiet {
            i += 1;
        }
        // Une syllabe dure au moins 0,15 s ; la dernière, plus faible, suit la voix de près.
        let run = &peaks[from..i];
        let spoken = run.len() >= 3 && run.iter().filter(|v| **v >= voice).count() >= 2;
        let last = end.is_some_and(|e| from - e <= 2) && run.iter().any(|v| *v >= loud * 0.15);
        if spoken || last {
            end = Some(i);
        }
    }
    end.map_or(duration, |e| (e as f64 / PEAKS_PER_SEC).min(duration))
}

/// Durée rapide (sans tout décoder si possible).
pub fn quick_duration(path: &str) -> Option<f64> {
    if !crate::files::exists(path) {
        return None;
    }
    if let Some(d) = crate::length::of_file(path) {
        return Some(d);
    }
    let dec = decoder(path, false)?;
    if let Some(d) = dec.total_duration() {
        return Some(d.as_secs_f64());
    }
    analyze_file(path).map(|a| a.duration)
}

pub fn fake_analysis(path: &str, duration: f64) -> Analysis {
    let mut rng = crate::model::Rng(crate::model::hash_str(path) | 1);
    let n = (duration.max(1.0) * PEAKS_PER_SEC) as usize;
    let mut peaks = Vec::with_capacity(n);
    let mut env = 0.6f32;
    for i in 0..n {
        let t = i as f64 / PEAKS_PER_SEC;
        if i % 40 == 0 {
            env = 0.55 + (rng.f64() as f32) * 0.35;
        }
        let fade_in = (t / 3.0).min(1.0) as f32;
        let fade_out = ((duration - t) / 4.0).clamp(0.0, 1.0) as f32;
        let v = env * (0.45 + 0.55 * rng.f64() as f32) * fade_in.max(0.25) * fade_out;
        peaks.push(v);
    }
    Analysis { duration, peaks, real: false }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Une carte absente est réessayée toutes les cinq secondes ; le message d'une prise coupée, lui, reste affiché.
    #[test]
    fn carte_absente_reessayee_sans_effacer_les_autres_erreurs() {
        let long_ago = Instant::now().checked_sub(Duration::from_secs(6));
        let mut r = Recorder::default();
        assert!(r.due());
        r.arm("carte qui n'existe pas");
        assert!(r.error.is_some() && !r.is_armed() && !r.due(), "pas à chaque image");
        r.tried = long_ago;
        assert!(r.due());
        r.absent = false;
        r.error = Some("Enregistrement interrompu".into());
        assert!(!r.due());
    }

    /// Un fil retardé ne perd pas de son : tout est rattrapé, puis la cadence reste juste.
    #[test]
    fn horloge_sans_carte_rattrape_ses_retards() {
        let alive = Arc::new(AtomicBool::new(true));
        let n = Arc::new(AtomicU64::new(0));
        let (a, k, t0) = (alive.clone(), n.clone(), Instant::now());
        let t = std::thread::spawn(move || {
            beat(&a, || {
                if [10, 30].contains(&k.fetch_add(1, Ordering::Relaxed)) {
                    std::thread::sleep(Duration::from_millis(350));
                }
            })
        });
        std::thread::sleep(Duration::from_millis(1600));
        let (got, due) = (n.load(Ordering::Relaxed) as f64, t0.elapsed().as_secs_f64() / TICK.as_secs_f64());
        alive.store(false, Ordering::Relaxed);
        t.join().unwrap();
        assert!((got - due).abs() < 6.0, "{got} paquets pour {due}");
    }

    /// Son dont chaque échantillon dit sa position (en ms) à gauche, et rien à droite.
    fn ruler() -> rodio::buffer::SamplesBuffer<i16> {
        let v: Vec<i16> = (0..48_000 * 20).flat_map(|i| [(i / 48) as i16, 0]).collect();
        rodio::buffer::SamplesBuffer::new(2, 48_000, v)
    }

    /// Relève la dernière position entendue à gauche, et le plus fort à droite.
    fn listen(a: &Audio) -> Arc<Mutex<(i16, i16)>> {
        let heard = Arc::new(Mutex::new((0, 0)));
        let h = heard.clone();
        a.set_tap(Some(Box::new(move |v, _| {
            let mut h = h.whole();
            h.0 = v[v.len() - 2];
            h.1 = v.iter().skip(1).step_by(2).fold(h.1, |m, s| m.max(s.abs()));
        })));
        heard
    }

    /// `from` vers `to` pendant qu'un son passe : il continue au même endroit, et obéit toujours à ses commandes.
    fn change_while_playing(from: &str, to: &str, vol: f32) {
        let mut a = Audio::air(false, from);
        let sink = a.start(Box::new(ruler())).unwrap();
        sink.set_volume(vol);
        let t = Instant::now();
        std::thread::sleep(Duration::from_millis(700));
        let id = a.id;
        a.change(false, to);
        assert!(a.id != id && a.error.is_none(), "{:?}", a.error);
        let heard = listen(&a);
        std::thread::sleep(Duration::from_millis(800));
        let ((l, r), real) = (*heard.whole(), t.elapsed().as_millis() as f32);
        let l = l as f32 / vol;
        println!("{from} -> {to} : {l} ms entendus pour {real} ms");
        assert!((l - real).abs() < 250.0, "{l} ms entendus pour {real} ms");
        assert_eq!(r, 0, "gauche et droite échangées");
        sink.pause();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(heard.whole().0, 0, "la pause doit encore agir");
        sink.play();
        std::thread::sleep(Duration::from_millis(200));
        assert!(heard.whole().0 > 0, "la reprise aussi");
        sink.stop();
    }

    /// Changer la carte de l'antenne ne coupe pas le titre en cours.
    #[test]
    fn changement_de_carte_sans_coupure() {
        change_while_playing(INTERNAL_OUT, INTERNAL_OUT, 1.0);
    }

    /// Carte débranchée depuis un moment : le titre reprend à l'heure, pas là où il s'était arrêté.
    #[test]
    fn carte_perdue_puis_changee() {
        let (mut a, out) = Audio::offline(44_100);
        let sink = a.start(Box::new(ruler())).unwrap();
        sink.set_volume(1.0);
        *a.back.whole() = Some((out, Instant::now() - Duration::from_secs(5)));
        a.change(false, INTERNAL_OUT);
        let heard = listen(&a);
        std::thread::sleep(Duration::from_millis(1000));
        let l = heard.whole().0;
        assert!((5500..6400).contains(&l), "{l} ms");
    }

    /// Vraies cartes du PC, à un niveau inaudible : à lancer à la main.
    #[test]
    #[ignore]
    fn changement_de_vraie_carte() {
        let mut names = output_devices();
        names.push("Sortie par défaut".into());
        let mut from = INTERNAL_OUT.to_string();
        for to in names {
            let a = Audio::new(false, &to);
            if !a.available() {
                println!("{to} : ne s'ouvre pas ({:?})", a.error);
                continue;
            }
            println!("{to} : {} Hz", a.rate);
            drop(a);
            change_while_playing(&from, &to, 0.02);
            from = to;
        }
    }

    /// Une voie coupée se voit : chaque côté du vumètre suit le sien.
    #[test]
    fn crete_de_chaque_voie() {
        let (mix, output) = mixer(2, 48_000);
        let a = Audio { mix: Some(mix.clone()), ..Audio::closed(None) };
        mix.add(rodio::buffer::SamplesBuffer::new(2, 48_000, [0.5f32, 0.0].repeat(4800)));
        let mut tap = Tap::new(output, a.tap.clone(), Back::default());
        tap.by_ref().take(BLOCK * 3).for_each(drop);
        let [l, r] = a.peaks();
        assert!((l - 0.5).abs() < 1e-3 && r == 0.0, "{l} {r}");
        assert_eq!(a.peaks(), [0.0; 2], "relevé une seule fois");
    }

    /// Le fil audio n'ouvre jamais le tour suivant : il donne du silence, puis reprend sans échanger les voies.
    #[test]
    fn boucle_sans_attente() {
        let n = Arc::new(AtomicU32::new(0));
        let n2 = n.clone();
        let open = move || {
            if n2.fetch_add(1, Ordering::Relaxed) > 0 {
                std::thread::sleep(Duration::from_millis(150));
            }
            Some(Box::new(rodio::buffer::SamplesBuffer::new(2, 48_000, [100i16, 200].repeat(50))) as Samples)
        };
        let mut s = rounds(0.0, 0.0, open).unwrap();
        assert!(s.by_ref().take(100).all(|v| v != 0));
        let t = Instant::now();
        assert!(s.by_ref().take(9).all(|v| v == 0) && t.elapsed() < Duration::from_millis(100));
        std::thread::sleep(Duration::from_millis(400));
        let rest: Vec<i16> = s.by_ref().take(5).collect();
        assert_eq!(rest, [0, 100, 200, 100, 200]);
    }

    /// Le WAV est écrit par sa propre tâche, entier même si on n'attend pas sa fin.
    #[test]
    fn prise_ecrite_a_part() {
        let p = std::env::temp_dir().join(format!("rtone_prise_{}.wav", std::process::id()));
        let spec = hound::WavSpec { channels: 2, sample_rate: 48_000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let (tx, task) = wav_writer(&p, spec).unwrap();
        let mut r = Recorder { encoder: Some(task), started: Some(Instant::now()), path: Some(p.clone()), ..Default::default() };
        *r.writer.whole() = Some(tx.clone());
        for _ in 0..200 {
            tx.send(vec![7; 960]).unwrap();
        }
        drop(tx);
        assert!(r.stop_now().is_some());
        r.finish();
        assert!(r.closing.is_empty() && r.error.is_none());
        let back: Vec<i16> = hound::WavReader::open(&p).unwrap().into_samples().map(Result::unwrap).collect();
        assert!(back.len() == 200 * 960 && back.iter().all(|s| *s == 7));
        std::fs::remove_file(p).unwrap();
    }

    /// Le son interne est la copie exacte du mélange, silence compris.
    #[test]
    fn derivation_du_son_interne() {
        let (mix, output) = mixer(2, 48_000);
        let out = TapOut::default();
        let (tx, rx) = channel();
        let mic = Arc::new(crate::live_mic::LiveMic::default());
        *out.whole() = TapTo {
            f: Some(Box::new(move |v, voice| {
                let _ = tx.send((v, voice));
            })),
            mic: Some(mic.clone()),
            ..Default::default()
        };
        let mut tap = Tap::new(output, out, Back::default());
        assert!(tap.by_ref().take(960).all(|s| s == 0.0));
        assert_eq!(rx.try_recv().unwrap(), (vec![0; 960], vec![]));
        for _ in 0..2 {
            mix.add(rodio::buffer::SamplesBuffer::new(2, 48_000, vec![0.25f32; 9600]));
        }
        assert!(tap.by_ref().take(960).all(|s| (s - 0.5).abs() < 1e-6));
        assert!(rx.try_recv().unwrap().0.iter().all(|s| (*s - 16383).abs() <= 1));
        // La voix de RT Link sort par la carte son avec la musique ; la copie la garde à part.
        mic.push_24k(&[8192; 2400]);
        let played: Vec<f32> = tap.by_ref().take(960).collect();
        let (music, voice) = rx.try_recv().unwrap();
        assert!((played[900] - 0.75).abs() < 1e-3 && (played[901] - 0.75).abs() < 1e-3);
        assert!(music.iter().all(|s| (*s - 16383).abs() <= 1) && voice.len() == 960 && voice[900] == 8192 && voice[901] == 8192);
    }
}

#[cfg(test)]
mod load_tests {
    use super::*;

    #[test]
    fn fin_de_parole() {
        // Une seconde de souffle, deux de voix, puis respiration et clic de souris.
        let mut p = vec![0.004f32; 20];
        p.extend([0.5, 0.3, 0.6, 0.45].repeat(10));
        p.extend([0.2, 0.08]);
        p.extend([0.004; 10]);
        p.extend([0.05; 8]);
        p.extend([0.004; 10]);
        p.push(0.7);
        p.push(0.004);
        assert!((speech_end(&p, p.len() as f64 / PEAKS_PER_SEC) - 3.1).abs() < 0.001);
        assert_eq!(speech_end(&[0.0; 40], 2.0), 2.0);
        assert_eq!(speech_end(&[], 2.0), 2.0);
    }

    /// Sur de vraies voix : VOICE_DIR=dossier cargo test fin_des_vraies -- --ignored --nocapture
    #[test]
    #[ignore]
    fn fin_des_vraies_voix() {
        for f in std::fs::read_dir(std::env::var("VOICE_DIR").unwrap()).unwrap().flatten() {
            let Some(a) = analyze_file(&f.path().to_string_lossy()) else { continue };
            let e = speech_end(&a.peaks, a.duration);
            let i = (e * PEAKS_PER_SEC) as usize;
            let db = |r: &[f32]| r.iter().map(|v| format!("{:.0}", 20.0 * v.max(1e-5).log10())).collect::<Vec<_>>().join(" ");
            println!("{} durée {:.2} avant {:.2} parole {e:.2}\n   {} | {}", f.file_name().to_string_lossy(), a.duration, detect_trim(&a.peaks, a.duration).1, db(&a.peaks[i.saturating_sub(16)..i.min(a.peaks.len())]), db(&a.peaks[i.min(a.peaks.len())..]));
        }
    }

    /// Sur un vrai fichier : MIX_FILE=chemin cargo test saut_direct -- --ignored --nocapture
    #[test]
    #[ignore]
    fn saut_direct_exact() {
        let path = std::env::var("MIX_FILE").unwrap();
        let all: Vec<i16> = open(&path, false).unwrap().collect();
        for at in [0.4, 10.0, 61.237, 150.5] {
            let t = Instant::now();
            let src = open_at(&path, None, at).unwrap();
            let (el, i) = (t.elapsed(), (at * src.sample_rate() as f64).round() as usize * src.channels() as usize);
            let got: Vec<i16> = src.take(4000).collect();
            // Décalage, en échantillons, qui superpose le mieux les deux lectures.
            let best = (-600i64..600).min_by_key(|d| got.iter().zip(&all[(i as i64 + d) as usize..]).map(|(a, b)| (*a as i64 - *b as i64).abs()).sum::<i64>());
            println!("{at} s : {el:?}, décalage {best:?}");
            assert!(best.unwrap().abs() <= 4);
        }
    }

    /// Lecture depuis la mémoire, comparée au décodage normal du même fichier :
    /// MIX_FILE=chemin cargo test en_memoire -- --ignored --nocapture
    #[test]
    #[ignore]
    fn lecture_en_memoire_exacte() {
        let path = std::env::var("MIX_FILE").unwrap();
        let all: Vec<i16> = open(&path, false).unwrap().collect();
        let t = Instant::now();
        let ram = Ram::prepare(&path);
        let first = ram.clone().open_at(None, 200.0).expect("lu sur le disque");
        println!("200 s disponible {:?} après l'ouverture", t.elapsed());
        let (rate, ch) = (first.sample_rate() as f64, first.channels() as usize);
        while !ram.0.whole().done {
            std::thread::sleep(Duration::from_millis(1));
        }
        println!("tout en mémoire après {:?}", t.elapsed());
        for at in [0.0, 5.943, 61.237, 200.0] {
            let i = (at * rate).round() as usize * ch;
            let t = Instant::now();
            let src = ram.clone().open_at(None, at).unwrap();
            println!("{at} s : {:?}", t.elapsed());
            // Assez long pour passer d'un morceau à l'autre.
            assert!(src.take(3 * PART).eq(all[i..].iter().copied().take(3 * PART)));
        }
        // Jusqu'au bout, puis en boucle depuis le point de reprise.
        assert_eq!(ram.clone().open_at(None, 1.0).unwrap().count(), all.len() - rate as usize * ch);
        let end = all.len() / ch - 100;
        let from = (40.0 * rate) as usize * ch;
        for (back, i) in [(0.0, 0), (40.0, from)] {
            let src = ram.clone().open_at(Some(back), end as f64 / rate).unwrap();
            assert!(src.take(1000 * ch).eq(all[end * ch..].iter().chain(&all[i..]).copied().take(1000 * ch)));
        }
        // Même enchaînement pour un fichier lu sans mémoire, tour après tour.
        let (n, short) = (10_000 * ch, Arc::new(all[..10_000 * ch].to_vec()));
        let (sr, s2) = (rate as u32, short.clone());
        let src = rounds(5_000.0 / rate, 0.0, move || Some(Box::new(rodio::buffer::SamplesBuffer::new(ch as u16, sr, s2.to_vec())) as Samples)).unwrap();
        assert!(src.take(3 * n).eq(short.iter().chain(short[n / 2..].iter().cycle()).copied().take(3 * n)));
        // Fermer le mix rend la mémoire.
        let weak = Arc::downgrade(&ram);
        drop((first, ram));
        assert!(weak.upgrade().is_none());
    }
}

#[cfg(test)]
mod silent_tests {
    use super::*;

    /// La sortie sans carte s'arrête avec son objet : son fil ne tourne plus.
    #[test]
    fn sortie_interne_refermee() {
        let a = Audio::new(false, INTERNAL_OUT);
        let n = Arc::new(AtomicU64::new(0));
        let n2 = n.clone();
        a.tap.whole().f = Some(Box::new(move |_, _| {
            n2.fetch_add(1, Ordering::Relaxed);
        }));
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(n.load(Ordering::Relaxed) > 0);
        drop(a);
        std::thread::sleep(std::time::Duration::from_millis(100));
        let was = n.load(Ordering::Relaxed);
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert_eq!(n.load(Ordering::Relaxed), was);
    }
}
