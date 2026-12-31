//! Calcul du tempo (BPM) d'une chanson d'après son son, sans bibliothèque ni Internet.
//!
//! 1. `onsets` : une courbe des attaques (batterie, basse, notes), 172 valeurs par seconde ;
//! 2. `guess` : l'écart entre attaques qui se répète le mieux sur 8 temps de suite donne le tempo.

use crate::guard::Whole;
use crate::app::App;
use crate::model::Song;
use crate::theme::*;
use egui::Ui;
use rodio::Source;
use std::collections::{HashMap, HashSet, VecDeque};
use std::f32::consts::PI;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Début du passage écouté et sa durée, en secondes : l'intro n'a souvent pas de rythme.
const SKIP: f64 = 20.0;
const LISTEN: f64 = 100.0;
/// Fenêtre d'analyse et pas, en échantillons à environ 11 kHz.
const WIN: usize = 512;
const HOP: usize = 64;
const SLOWEST: f64 = 50.0;
const FASTEST: f64 = 220.0;

/// Transformée de Fourier sur place ; la longueur est une puissance de deux.
fn fft(re: &mut [f32], im: &mut [f32], turn: &[(f32, f32)]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let step = n / len;
        for start in (0..n).step_by(len) {
            for k in 0..len / 2 {
                let (c, s) = turn[k * step];
                let (a, b) = (start + k, start + k + len / 2);
                let (x, y) = (re[b] * c - im[b] * s, re[b] * s + im[b] * c);
                (re[b], im[b]) = (re[a] - x, im[a] - y);
                (re[a], im[a]) = (re[a] + x, im[a] + y);
            }
        }
        len *= 2;
    }
}

/// Courbe des attaques et nombre de valeurs par seconde.
fn onsets(dec: crate::audio::Samples, skip: f64) -> Option<(Vec<f32>, f64)> {
    let (rate, ch) = (dec.sample_rate() as f64, dec.channels() as usize);
    if rate <= 0.0 || ch == 0 {
        return None;
    }
    let every = (rate / 11025.0).round().max(1.0) as usize;
    let per = (every * ch) as f32 * 32768.0;
    let mut low = Vec::with_capacity((LISTEN * 11100.0) as usize);
    let (mut sum, mut n) = (0.0f32, 0);
    let from = (skip * rate) as usize * ch;
    for s in dec.skip(from).take((LISTEN * rate) as usize * ch) {
        sum += s as f32;
        n += 1;
        if n == every * ch {
            low.push(sum / per);
            (sum, n) = (0.0, 0);
        }
    }
    let turn: Vec<(f32, f32)> = (0..WIN / 2).map(|k| (-2.0 * PI * k as f32 / WIN as f32).sin_cos()).map(|(s, c)| (c, s)).collect();
    let hann: Vec<f32> = (0..WIN).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / WIN as f32).cos()).collect();
    let mut before = vec![0.0f32; WIN / 2];
    let mut out = Vec::with_capacity(low.len() / HOP + 1);
    let (mut re, mut im) = (vec![0.0; WIN], vec![0.0; WIN]);
    for at in (0..low.len().saturating_sub(WIN)).step_by(HOP) {
        for i in 0..WIN {
            re[i] = low[at + i] * hann[i];
        }
        im.fill(0.0);
        fft(&mut re, &mut im, &turn);
        let mut rise = 0.0;
        for k in 1..WIN / 2 {
            let v = (1.0 + 20.0 * re[k].hypot(im[k])).ln();
            rise += (v - before[k]).max(0.0);
            before[k] = v;
        }
        out.push(rise);
    }
    (!out.is_empty()).then_some((out, rate / every as f64 / HOP as f64))
}

/// Tempo le plus vraisemblable d'une courbe d'attaques. `None` : rien ne se répète assez.
fn guess(rise: &[f32], fps: f64) -> Option<f32> {
    // Écart au niveau des alentours (une demi-seconde de chaque côté) : un passage calme compte autant qu'un fort.
    let half = (fps * 0.5) as usize;
    let around = |v: &[f32]| -> Vec<f32> {
        let mut sums = Vec::with_capacity(v.len() + 1);
        sums.push(0.0f64);
        v.iter().for_each(|x| sums.push(sums[sums.len() - 1] + *x as f64));
        (0..v.len()).map(|i| ((sums[(i + half + 1).min(v.len())] - sums[i.saturating_sub(half)]) / (2 * half + 1) as f64) as f32).collect()
    };
    let mean = |v: &[f32]| v.iter().sum::<f32>() / v.len().max(1) as f32;
    let mut x: Vec<f32> = rise.iter().zip(around(rise)).map(|(v, m)| (v - m).max(0.0)).collect();
    let floor = mean(&x) * 0.5;
    // Aucune chanson réelle ne descend sous 1 : ici, une note tenue ou du silence.
    if floor < 0.1 {
        return None;
    }
    let level = around(&x);
    x.iter_mut().zip(level).for_each(|(v, m)| *v /= m + floor);
    let m = mean(&x);
    x.iter_mut().for_each(|v| *v -= m);

    // Ressemblance de la courbe avec elle-même, décalée.
    let lags = (8.0 * 60.0 / SLOWEST * fps) as usize + 2;
    if x.len() < lags * 2 {
        return None;
    }
    let like: Vec<f64> = (0..lags).map(|l| x[l..].iter().zip(&x).map(|(a, b)| a * b).sum::<f32>() as f64 / (x.len() - l) as f64).collect();
    // Courbe plate : aucune ressemblance à mesurer.
    if like[0].is_nan() || like[0] <= 0.0 {
        return None;
    }
    let at = |lag: f64| {
        let (i, f) = (lag as usize, lag.fract());
        like[i] * (1.0 - f) + like[(i + 1).min(lags - 1)] * f
    };
    let score = |bpm: f64| (1..=8).map(|k| at(k as f64 * 60.0 * fps / bpm)).sum::<f64>() / 8.0 / like[0];
    // Le même morceau se compte à 64 ou à 128 : le tempo le plus courant départage.
    let usual = |bpm: f64| (-0.5 * ((bpm / 125.0).log2() / 0.7).powi(2)).exp();
    let steps = ((FASTEST - SLOWEST) * 10.0) as usize;
    let best = (0..=steps).map(|i| SLOWEST + i as f64 / 10.0).map(|b| (score(b) * usual(b), b)).max_by(|a, b| a.0.total_cmp(&b.0))?.1;
    if score(best).is_nan() || score(best) < 0.03 {
        return None;
    }
    // La plupart des chansons ont un tempo entier.
    let round = best.round();
    Some(if (best - round).abs() < 0.16 { round } else { best } as f32)
}

/// Tempo d'un fichier. `None` : introuvable, illisible ou sans rythme net.
fn of_file(path: &str) -> Option<f32> {
    let moved;
    let path = if std::path::Path::new(path).is_file() {
        path
    } else {
        moved = crate::audio::find_moved(path)?;
        &moved
    };
    let (mut curve, mut fps) = onsets(crate::audio::decoder(path, false)?, SKIP)?;
    if (curve.len() as f64) < 30.0 * fps {
        // Fichier court : depuis le début.
        (curve, fps) = onsets(crate::audio::decoder(path, false)?, 0.0)?;
    }
    guess(&curve, fps)
}

struct Job {
    id: u64,
    path: String,
    /// Demandé dans la fiche : le résultat y va, la base attend « Sauver ».
    sheet: bool,
}

struct Found {
    id: u64,
    sheet: bool,
    bpm: Option<f32>,
}

/// Calculs demandés, faits un par un en arrière-plan pour ne pas gêner l'antenne.
pub struct Tempo {
    jobs: Arc<(Mutex<VecDeque<Job>>, Condvar)>,
    rx: Receiver<Found>,
    /// Chansons en attente, avec leur BPM au moment de la demande : changé depuis à la main, il reste.
    asked: HashMap<u64, f32>,
    done: usize,
    missed: usize,
    saved: Instant,
    pub sheet_busy: bool,
}

impl Tempo {
    pub fn new() -> Self {
        let jobs: Arc<(Mutex<VecDeque<Job>>, Condvar)> = Default::default();
        let (tx, rx) = channel();
        let queue = jobs.clone();
        std::thread::spawn(move || loop {
            let job = {
                let mut q = queue.0.whole();
                loop {
                    match q.pop_front() {
                        Some(j) => break j,
                        None => q = queue.1.wait(q).unwrap(),
                    }
                }
            };
            // Un fichier abîmé ne doit pas arrêter les calculs suivants.
            let bpm = std::panic::catch_unwind(|| of_file(&job.path)).ok().flatten();
            if tx.send(Found { id: job.id, sheet: job.sheet, bpm }).is_err() {
                return;
            }
        });
        Tempo { jobs, rx, asked: HashMap::new(), done: 0, missed: 0, saved: Instant::now(), sheet_busy: false }
    }

    pub fn left(&self) -> usize {
        self.asked.len()
    }

    pub fn ask<'a>(&mut self, songs: impl Iterator<Item = &'a Song>) {
        let mut q = self.jobs.0.whole();
        for s in songs {
            if self.asked.insert(s.id, s.bpm).is_none() {
                q.push_back(Job { id: s.id, path: s.path.clone(), sheet: false });
            }
        }
        self.jobs.1.notify_one();
    }

    /// Calcul demandé depuis les Propriétés : il passe devant.
    pub fn ask_sheet(&mut self, s: &Song) {
        self.sheet_busy = true;
        self.jobs.0.whole().push_front(Job { id: s.id, path: s.path.clone(), sheet: true });
        self.jobs.1.notify_one();
    }

    /// Abandonne ce qui attend ; le calcul en cours va au bout.
    fn stop(&mut self) {
        let mut q = self.jobs.0.whole();
        q.retain(|j| {
            if !j.sheet {
                self.asked.remove(&j.id);
            }
            j.sheet
        });
    }
}

impl App {
    /// Menu « Calculer le BPM » de la base.
    pub fn tempo_menu(&mut self, ui: &mut Ui) {
        let all_can = self.can(|l| l.songs).edit;
        let sel_can = self.can_on_all(self.w.lib.selected.iter().copied(), |l| l.songs).edit;
        ui.menu_button(t!("Calculer le BPM"), |ui| {
            let sel = &self.w.lib.selected;
            let count = |f: &dyn Fn(&Song) -> bool| self.db.songs.iter().filter(|s| f(s)).count();
            let (all, some, every) = (count(&|s| s.bpm <= 0.0), count(&|s| s.bpm <= 0.0 && sel.contains(&s.id)), count(&|s| sel.contains(&s.id)));
            let mut which = None;
            for (k, text, n) in [
                (0, tf!("Toutes les chansons sans BPM ({all})"), all),
                (1, tf!("Sélection : seulement celles sans BPM ({some})"), some),
                (2, tf!("Sélection : remplacer aussi les BPM déjà notés ({every})"), every),
            ] {
                if crate::lock::item(ui, if k == 0 { all_can } else { sel_can }.when(n > 0), &text) {
                    which = Some(k);
                    ui.close_menu();
                }
            }
            if let Some(k) = which {
                let sel: HashSet<u64> = sel.iter().copied().collect();
                self.tempo.ask(self.db.songs.iter().filter(|s| (k == 0 || sel.contains(&s.id)) && (k == 2 || s.bpm <= 0.0)));
            }
            let left = self.tempo.left();
            if left > 0 {
                ui.separator();
                if ui.button(tf!("Arrêter le calcul (encore {left})")).clicked() {
                    self.tempo.stop();
                    ui.close_menu();
                }
            }
        });
    }

    /// Bouton de la fiche, à côté du BPM.
    pub fn tempo_button(ui: &mut Ui, busy: bool, ready: impl Into<crate::lock::Gate>) -> bool {
        let ready = ready.into();
        let label = if busy { "..." } else { G_WAND };
        btn(ui, Look::Neutral, label, egui::vec2(30.0, 28.0), crate::lock::Gate { ready: ready.ready && !busy, ..ready }).on_hover_text(t!("Calculer le BPM d'après le son du fichier")).clicked()
    }

    pub fn poll_tempo(&mut self) {
        while let Ok(f) = self.tempo.rx.try_recv() {
            if f.sheet {
                self.tempo.sheet_busy = false;
                self.status = match (f.bpm, self.w.props.as_mut().filter(|p| !p.is_jingle && p.song.id == f.id)) {
                    (Some(b), Some(ps)) => {
                        ps.song.bpm = b;
                        tf!("BPM calculé : {}", crate::model::fmt_dec1(b as f64))
                    }
                    (None, _) => t!("BPM : fichier illisible ou sans rythme net").into(),
                    _ => continue,
                };
                continue;
            }
            let Some(old) = self.tempo.asked.remove(&f.id) else { continue };
            match f.bpm {
                None => self.tempo.missed += 1,
                Some(b) => {
                    self.tempo.done += 1;
                    if let Some(s) = self.db.song_mut(f.id).filter(|s| s.bpm == old) {
                        s.bpm = b;
                    }
                    // Fiche ouverte pendant le calcul : « Sauver » ne doit pas remettre l'ancien BPM.
                    if let Some(ps) = self.w.props.as_mut().filter(|p| !p.is_jingle && p.song.id == f.id && p.song.bpm == old) {
                        ps.song.bpm = b;
                    }
                }
            }
            let (left, done, missed) = (self.tempo.left(), self.tempo.done, self.tempo.missed);
            // La base entière est réécrite à chaque sauvegarde : pas à chaque chanson.
            if left == 0 || self.tempo.saved.elapsed() > Duration::from_secs(60) {
                self.save();
                self.tempo.saved = Instant::now();
            }
            self.status = if left > 0 {
                tf!("Calcul des BPM : encore {left} chanson(s)")
            } else {
                (self.tempo.done, self.tempo.missed) = (0, 0);
                if missed > 0 {
                    tf!("BPM calculés : {done} chanson(s), {missed} sans résultat (fichier illisible ou sans rythme net)")
                } else {
                    tf!("BPM calculés : {done} chanson(s)")
                }
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Batterie simple : grosse caisse sur chaque temps, charleston entre deux.
    fn drums(path: &str, bpm: f64, secs: f64) {
        let spec = hound::WavSpec { channels: 2, sample_rate: 44100, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(path, spec).unwrap();
        let mut seed = 1u32;
        for i in 0..(secs * 44100.0) as usize {
            let t = i as f64 / 44100.0;
            let beat = t * bpm / 60.0;
            let (kick, hat) = (beat.fract() * 60.0 / bpm, (beat + 0.5).fract() * 60.0 / bpm);
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let noise = seed as f64 / u32::MAX as f64 - 0.5;
            let v = (kick * 60.0 * std::f64::consts::TAU).sin() * (-kick * 25.0).exp() * 0.7 + noise * (-hat * 80.0).exp() * 0.3;
            for _ in 0..2 {
                w.write_sample((v * 30000.0) as i16).unwrap();
            }
        }
        w.finalize().unwrap();
    }

    #[test]
    fn tempo_d_une_batterie() {
        let file = std::env::temp_dir().join(format!("rtone_tempo_{}.wav", std::process::id()));
        let path = file.to_str().unwrap();
        // La deuxième est trop courte pour sauter le début.
        for (bpm, secs) in [(92.0, 90.0), (128.0, 32.0), (150.0, 90.0)] {
            drums(path, bpm, secs);
            assert_eq!(of_file(path), Some(bpm as f32));
        }
        // Une note tenue, un silence : pas de tempo inventé.
        for amp in [0.3f32, 0.0] {
            let spec = hound::WavSpec { channels: 1, sample_rate: 44100, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
            let mut w = hound::WavWriter::create(path, spec).unwrap();
            (0..44100 * 40).for_each(|i| w.write_sample(((i as f32 * 0.05).sin() * amp * 30000.0) as i16).unwrap());
            w.finalize().unwrap();
            assert_eq!(of_file(path), None);
        }
        let _ = std::fs::remove_file(&file);
        assert_eq!(of_file("Z:/absent.mp3"), None);
    }

    /// Mesure de fichiers réels : `TEMPO_LIST` (un chemin par ligne) donne `TEMPO_OUT` (un BPM par ligne).
    #[test]
    #[ignore]
    fn vrais_fichiers() {
        let list: Vec<String> = std::fs::read_to_string(std::env::var("TEMPO_LIST").unwrap()).unwrap().lines().map(String::from).collect();
        let (next, out) = (std::sync::atomic::AtomicUsize::new(0), Mutex::new(vec![0.0f32; list.len()]));
        std::thread::scope(|s| {
            for _ in 0..6 {
                s.spawn(|| loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(p) = list.get(i) else { return };
                    let b = of_file(p).unwrap_or(0.0);
                    out.whole()[i] = b;
                });
            }
        });
        let text: Vec<String> = out.whole().iter().map(|b| b.to_string()).collect();
        std::fs::write(std::env::var("TEMPO_OUT").unwrap(), text.join("\n")).unwrap();
    }
}
