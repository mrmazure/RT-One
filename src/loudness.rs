//! Normalisation audio LUFS (ITU-R BS.1770-4 / EBU R128), portée de loudness.js (AutoPlay v4.0).
//!
//! Mesure la sonie perçue en LUFS et la crête (peak) sur les fichiers audio à l'aide de `rodio::Decoder`.
//! Un titre faible n'est jamais amplifié au-delà de `BOOST_MAX_DB` (+12 dB) ni au-dessus de
//! `PEAK_MAX_DB` (-1 dBTP) afin d'éviter toute saturation.

use crate::guard::Whole;
use rodio::Source;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

pub const DEFAULT_TARGET_LUFS: f32 = -10.0;
const PEAK_MAX_DB: f32 = -1.0;
const BOOST_MAX_DB: f32 = 12.0;

/// Calcule le gain linéaire à appliquer pour ramener un titre à `target_lufs`.
pub fn compute_gain(target_lufs: f32, lufs: Option<f32>, peak: Option<f32>) -> f32 {
    let Some(measured) = lufs else { return 1.0 };
    if !measured.is_finite() || measured <= -70.0 {
        return 1.0;
    }
    let g = 10.0_f32.powf((target_lufs - measured) / 20.0);
    if g <= 1.0 {
        return g.max(0.05);
    }
    let max_boost = 10.0_f32.powf(BOOST_MAX_DB / 20.0);
    let pk = peak.unwrap_or(0.5).max(1e-5);
    let max_peak_gain = 10.0_f32.powf(PEAK_MAX_DB / 20.0) / pk;
    g.min(max_boost).min(max_peak_gain).max(1.0)
}

#[derive(Clone, Debug)]
pub struct LoudnessResult {
    pub path: String,
    pub lufs: f32,
    pub peak: f32,
    stamp: Stamp,
}

/// Date et taille du fichier : une voix réenregistrée sous le même nom est mesurée à nouveau.
type Stamp = Option<(SystemTime, u64)>;

fn stamp(path: &str) -> Stamp {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

/// Réponse d'un fil : une mesure, ou un fichier introuvable.
enum Told {
    Done(LoudnessResult),
    Absent(String),
    Failed(String),
}

/// Rien ici ne touche au disque depuis le fil de l'antenne : un serveur muet l'arrêterait vingt secondes.
pub struct LoudnessWorker {
    tx: Sender<String>,
    rx: Receiver<Told>,
    /// Demandes sans réponse.
    queued: HashSet<String>,
    /// Mesures vérifiées à l'instant.
    fresh: HashMap<String, (LoudnessResult, Instant)>,
    /// Fichiers introuvables ou illisibles, et jusqu'à quand ne pas les redemander.
    absent: HashMap<String, Instant>,
}

impl LoudnessWorker {
    pub fn new() -> Self {
        let (ask_tx, ask_rx) = mpsc::channel::<String>();
        let (job_tx, job_rx) = mpsc::channel::<(String, Stamp)>();
        let (res_tx, res_rx) = mpsc::channel::<Told>();
        // Mesures de la session. Une voix ou un fichier externe n'a pas de fiche où garder la sienne :
        // sans cela, un modèle chargé une deuxième fois passe sans normalisation.
        let known: Arc<Mutex<HashMap<String, LoudnessResult>>> = Default::default();
        let (seen, tell) = (known.clone(), res_tx.clone());
        // Un fil regarde les fichiers, un autre les mesure : une longue mesure ne retarde pas une réponse déjà connue.
        thread::spawn(move || {
            for path in ask_rx {
                if !crate::files::exists(&path) {
                    let _ = tell.send(Told::Absent(path));
                    continue;
                }
                let stamp = stamp(&path);
                let old = seen.whole().get(&path).filter(|r| r.stamp == stamp).cloned();
                match old {
                    Some(r) => drop(tell.send(Told::Done(r))),
                    None => drop(job_tx.send((path, stamp))),
                }
            }
        });
        thread::spawn(move || {
            crate::priority::low();
            for (path, stamp) in job_rx {
                // Un fichier abîmé ne doit pas arrêter les mesures suivantes.
                if let Ok(Some((lufs, peak))) = std::panic::catch_unwind(|| measure_file(&path)) {
                    let r = LoudnessResult { path, lufs, peak, stamp };
                    known.whole().insert(r.path.clone(), r.clone());
                    let _ = res_tx.send(Told::Done(r));
                } else {
                    crate::logger::log("LUFS", &format!("Mesure impossible : {path}"));
                    let _ = res_tx.send(Told::Failed(path));
                }
            }
        });
        LoudnessWorker { tx: ask_tx, rx: res_rx, queued: HashSet::new(), fresh: HashMap::new(), absent: HashMap::new() }
    }

    /// Rend la mesure si elle vient d'être vérifiée, sinon la demande : `poll` la rendra, aussitôt si elle est déjà faite.
    pub fn request(&mut self, path: &str) -> Option<(f32, f32)> {
        if path.is_empty() {
            return None;
        }
        if let Some((r, _)) = self.fresh.get(path).filter(|f| f.1.elapsed() < Duration::from_secs(2)) {
            return Some((r.lufs, r.peak));
        }
        if self.queued.contains(path) || self.absent.get(path).is_some_and(|t| Instant::now() < *t) {
            return None;
        }
        self.absent.remove(path);
        self.queued.insert(path.to_string());
        let _ = self.tx.send(path.to_string());
        None
    }

    pub fn poll(&mut self) -> Vec<LoudnessResult> {
        let mut out = vec![];
        while let Ok(t) = self.rx.try_recv() {
            match t {
                Told::Done(r) => {
                    self.queued.remove(&r.path);
                    self.fresh.retain(|_, f| f.1.elapsed() < Duration::from_secs(2));
                    self.fresh.insert(r.path.clone(), (r.clone(), Instant::now()));
                    out.push(r);
                }
                // Demandé à chaque image : cherché de nouveau après cinq secondes. Un fichier abîmé, après dix minutes.
                Told::Absent(p) => {
                    self.queued.remove(&p);
                    self.absent.insert(p, Instant::now() + Duration::from_secs(5));
                }
                Told::Failed(p) => {
                    self.queued.remove(&p);
                    self.absent.insert(p, Instant::now() + Duration::from_secs(600));
                }
            }
        }
        out
    }
}

/// Pas de `Measure::level`, en secondes.
pub const STEP: f64 = 0.05;

/// Tout ce qu'un seul décodage dit d'un titre.
pub struct Measure {
    pub lufs: f32,
    /// Crête linéaire (0..1+).
    pub peak: f32,
    pub duration: f64,
    /// Volume perçu (dB LUFS) de chaque tranche de `STEP`.
    pub level: Vec<f32>,
}

/// Mesure la sonie intégrée (LUFS) et la crête linéaire (0..1+) d'un fichier audio.
pub fn measure_file(path: &str) -> Option<(f32, f32)> {
    measure(crate::audio::decoder(path, false)?).map(|m| (m.lufs, m.peak))
}

pub fn measure(dec: crate::audio::Samples) -> Option<Measure> {
    let rate = dec.sample_rate() as f64;
    let n_ch = dec.channels() as usize;
    // Sous cette fréquence, le filtre K n'est plus stable (et ce n'est plus du son pour l'antenne).
    if rate < 4000.0 || n_ch == 0 {
        return None;
    }

    // Coefficients du filtre K (ITU-R BS.1770-4 / libebur128)
    let (mut f0, g, mut q) = (1681.974450955533_f64, 3.999843853973347_f64, 0.7071752369554196_f64);
    let mut k = (std::f64::consts::PI * f0 / rate).tan();
    let vh = 10.0_f64.powf(g / 20.0);
    let vb = vh.powf(0.4996667741545416);
    let mut a0 = 1.0 + k / q + k * k;
    let pb0 = (vh + vb * k / q + k * k) / a0;
    let pb1 = 2.0 * (k * k - vh) / a0;
    let pb2 = (vh - vb * k / q + k * k) / a0;
    let pa1 = 2.0 * (k * k - 1.0) / a0;
    let pa2 = (1.0 - k / q + k * k) / a0;

    f0 = 38.13547087602444;
    q = 0.5003270373238773;
    k = (std::f64::consts::PI * f0 / rate).tan();
    a0 = 1.0 + k / q + k * k;
    let ra1 = 2.0 * (k * k - 1.0) / a0;
    let ra2 = (1.0 - k / q + k * k) / a0;

    let weights: Vec<f64> = (0..n_ch)
        .map(|c| {
            if n_ch == 1 {
                2.0
            } else if n_ch >= 6 {
                if c == 3 { 0.0 } else if c >= 4 { 1.41 } else { 1.0 }
            } else {
                1.0
            }
        })
        .collect();

    #[derive(Clone, Copy, Default)]
    struct Filt {
        x1: f64,
        x2: f64,
        y1: f64,
        y2: f64,
        z1: f64,
        z2: f64,
    }
    let mut filts = vec![Filt::default(); n_ch];

    let seg_frames = ((rate * STEP).round() as usize).max(1);
    let mut seg_e: Vec<f64> = Vec::new();
    let mut cur_e = 0.0_f64;
    let mut cur_frames = 0usize;
    let mut total_frames = 0usize;
    let mut peak = 0.0_f32;

    let mut ch = 0usize;
    for s in dec.convert_samples::<f32>() {
        let a = s.abs();
        if a > peak {
            peak = a;
        }
        let w = weights[ch];
        if w > 0.0 {
            let xi = s as f64;
            let st = &mut filts[ch];
            let y = pb0 * xi + pb1 * st.x1 + pb2 * st.x2 - pa1 * st.y1 - pa2 * st.y2;
            st.x2 = st.x1;
            st.x1 = xi;
            let z = y - 2.0 * st.y1 + st.y2 - ra1 * st.z1 - ra2 * st.z2;
            st.y2 = st.y1;
            st.y1 = y;
            st.z2 = st.z1;
            st.z1 = z;
            cur_e += w * z * z;
        }
        ch += 1;
        if ch >= n_ch {
            ch = 0;
            cur_frames += 1;
            total_frames += 1;
            if cur_frames >= seg_frames {
                seg_e.push(cur_e);
                cur_e = 0.0;
                cur_frames = 0;
            }
        }
    }
    if total_frames == 0 {
        return None;
    }
    let to_lufs = |ms: f64| -0.691 + 10.0 * ms.log10();
    let mut level: Vec<f32> = seg_e.iter().map(|e| to_lufs((e / seg_frames as f64).max(1e-12)) as f32).collect();
    if cur_frames > 0 {
        level.push(to_lufs((cur_e / cur_frames as f64).max(1e-12)) as f32);
        seg_e.push(cur_e);
    }
    let done = |lufs: f32| Some(Measure { lufs, peak, duration: total_frames as f64 / rate, level: level.clone() });

    let n_seg = seg_e.len();
    let mut blocks: Vec<f64> = Vec::new();
    // Blocs de 400 ms, un tous les 100 ms.
    if n_seg < 8 {
        let sum: f64 = seg_e.iter().sum();
        blocks.push(sum / total_frames as f64);
    } else {
        for j in (0..=(n_seg - 8)).step_by(2) {
            let sum: f64 = seg_e[j..j + 8].iter().sum();
            let len = (8 * seg_frames).min(total_frames - j * seg_frames).max(1) as f64;
            blocks.push(sum / len);
        }
    }

    let abs: Vec<f64> = blocks
        .into_iter()
        .filter(|&ms| ms > 0.0 && to_lufs(ms) > -70.0)
        .collect();
    if abs.is_empty() {
        return done(-70.0);
    }
    let abs_mean = abs.iter().sum::<f64>() / abs.len() as f64;
    let rel_thr = to_lufs(abs_mean) - 10.0;
    let rel: Vec<f64> = abs
        .iter()
        .copied()
        .filter(|&ms| to_lufs(ms) > rel_thr)
        .collect();
    let chosen = if rel.is_empty() { &abs } else { &rel };
    let final_mean = chosen.iter().sum::<f64>() / chosen.len() as f64;
    done(to_lufs(final_mean) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(path: &str, amp: f32) {
        let spec = hound::WavSpec { channels: 1, sample_rate: 48000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(path, spec).unwrap();
        for i in 0..48000 + (amp * 1000.0) as usize {
            w.write_sample(((i as f32 * 0.13).sin() * amp * 32767.0) as i16).unwrap();
        }
        w.finalize().unwrap();
    }

    fn wait(w: &mut LoudnessWorker) -> LoudnessResult {
        for _ in 0..500 {
            if let Some(r) = w.poll().pop() {
                return r;
            }
            thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("aucune mesure");
    }

    #[test]
    fn une_mesure_sert_a_chaque_chargement() {
        let file = std::env::temp_dir().join(format!("rtone_lufs_{}.wav", std::process::id()));
        let path = file.to_str().unwrap();
        tone(path, 0.05);
        let mut w = LoudnessWorker::new();
        assert!(w.request(path).is_none());
        let r = wait(&mut w);
        assert!(r.lufs < -20.0 && compute_gain(-10.0, Some(r.lufs), Some(r.peak)) > 2.0);
        // Le modèle est chargé une deuxième fois : la mesure est là tout de suite, puis revient sans être refaite.
        assert_eq!(w.request(path), Some((r.lufs, r.peak)));
        w.fresh.clear();
        assert!(w.request(path).is_none());
        assert_eq!(wait(&mut w).lufs, r.lufs);
        // La voix est réenregistrée sous le même nom.
        tone(path, 0.5);
        w.fresh.clear();
        assert!(w.request(path).is_none());
        assert!(wait(&mut w).lufs > r.lufs + 10.0);
        let _ = std::fs::remove_file(&file);
    }

    /// Un serveur qui ne répond pas n'arrête pas l'antenne.
    #[test]
    fn serveur_muet_sans_attente() {
        let mut w = LoudnessWorker::new();
        let t = Instant::now();
        for _ in 0..200 {
            assert!(w.request(r"\\192.0.2.1\son\a.wav").is_none() && w.poll().is_empty());
        }
        assert!(t.elapsed() < Duration::from_millis(200), "{:?}", t.elapsed());
    }
}
