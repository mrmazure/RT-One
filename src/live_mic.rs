//! Voix de RT Link en direct : reçue par le réseau, jouée par la sortie antenne (`audio.rs`).
//!
//! Les paquets n'arrivent pas à intervalles réguliers et l'horloge du micro n'est pas celle de la carte :
//! une petite réserve est gardée, la lecture accélère ou ralentit d'un rien pour la tenir, et la réserve
//! grandit quand la liaison a des trous.

use std::collections::VecDeque;
use crate::guard::Whole;
use std::sync::Mutex;

/// Fréquence de la voix gardée ici.
const RATE: usize = 48_000;
const MS: usize = RATE / 1000;
/// Réserve de départ, et la plus grande.
const RESERVE: usize = 60 * MS;
const RESERVE_MAX: usize = 200 * MS;
/// Avance tolérée au-dessus de la réserve ; au-delà, le retard est rattrapé d'un coup.
const SLACK: usize = 120 * MS;

struct Buf {
    q: VecDeque<[i16; 2]>,
    /// Dernier échantillon reçu, pour relier deux paquets.
    prev: i16,
    reserve: usize,
    filling: bool,
    /// Micro refermé : ce qui attend est joué jusqu'au bout, sans réserve.
    last: bool,
    /// Échantillons lus de part et d'autre (stéréo), et position entre les deux.
    a: [f32; 2],
    b: [f32; 2],
    at: f64,
    /// Volume de reprise après un silence : pas de claquement.
    rise: f32,
    received: usize,
    holes: u32,
}

impl Default for Buf {
    fn default() -> Self {
        Buf { q: VecDeque::new(), prev: 0, reserve: RESERVE, filling: true, last: false, a: [0.0; 2], b: [0.0; 2], at: 0.0, rise: 0.0, received: 0, holes: 0 }
    }
}

#[derive(Default)]
pub struct LiveMic(Mutex<Buf>);

impl LiveMic {
    pub fn push_24k(&self, pcm: &[i16]) {
        let mut m = self.0.whole();
        for &s in pcm {
            let mid = ((m.prev as i32 + s as i32) / 2) as i16;
            m.q.extend([[mid, mid], [s, s]]);
            m.prev = s;
        }
        m.received += pcm.len() * 2;
        m.trim();
    }

    pub fn push_48k(&self, pcm: impl Iterator<Item = i16>) {
        let mut m = self.0.whole();
        let before = m.q.len();
        m.q.extend(pcm.map(|s| [s, s]));
        m.received += m.q.len() - before;
        m.trim();
    }

    pub fn push_48k_stereo(&self, pcm: impl Iterator<Item = [i16; 2]>) {
        let mut m = self.0.whole();
        let before = m.q.len();
        m.q.extend(pcm);
        m.received += m.q.len() - before;
        m.trim();
    }

    /// Le micro se ferme (`true`) : la fin de la voix est jouée. `false` : la parole reprend.
    pub fn finish(&self, last: bool) {
        let mut m = self.0.whole();
        m.last = last;
    }

    /// Tout ce qui est arrivé a été joué.
    pub fn ended(&self) -> bool {
        self.0.whole().q.is_empty()
    }

    /// Nouvelle liaison : la réserve repart de la plus petite.
    pub fn forget(&self) {
        let mut m = self.0.whole();
        *m = Buf { a: m.a, b: m.b, ..Default::default() };
    }

    /// Micro fermé : ce qui attend n'est pas joué. La réserve apprise sur cette liaison est gardée. Rend la durée de voix reçue (s) et le nombre de trous.
    pub fn clear(&self) -> (f64, u32) {
        let mut m = self.0.whole();
        let was = (m.received as f64 / RATE as f64, m.holes);
        *m = Buf { a: m.a, b: m.b, reserve: m.reserve, ..Default::default() };
        was
    }

    /// Voix en attente (ms).
    pub fn waiting_ms(&self) -> u32 {
        (self.0.whole().q.len() / MS) as u32
    }

    /// `n` trames stéréo entrelacées (`2 * n` échantillons `i16`) à `rate`. Vide si personne ne parle.
    pub fn read(&self, n: usize, rate: u32, out: &mut Vec<i16>) {
        out.clear();
        let mut m = self.0.whole();
        if m.q.is_empty() && m.a[0].abs() < 1.0 && m.a[1].abs() < 1.0 && m.b[0].abs() < 1.0 && m.b[1].abs() < 1.0 {
            return;
        }
        if m.filling && (m.q.len() >= m.reserve || m.last && !m.q.is_empty()) {
            (m.filling, m.rise) = (false, 0.0);
        }
        let drift = (m.q.len() as f64 / m.reserve as f64 - 1.0).clamp(-1.0, 1.0) * 0.005;
        let step = RATE as f64 / rate.max(1) as f64 * (1.0 + drift);
        out.reserve(n * 2);
        for _ in 0..n {
            m.at += step;
            while m.at >= 1.0 {
                m.at -= 1.0;
                m.a = m.b;
                m.b = match if m.filling { None } else { m.q.pop_front() } {
                    Some([l, r]) => {
                        m.rise = (m.rise + 1.0 / 96.0).min(1.0);
                        [l as f32 * m.rise, r as f32 * m.rise]
                    }
                    None => {
                        if !m.filling && !m.last {
                            m.filling = true;
                            m.holes += 1;
                            m.reserve = (m.reserve + 20 * MS).min(RESERVE_MAX);
                        }
                        // Éteint en quelques millisecondes : pas de claquement.
                        [m.b[0] * 0.98, m.b[1] * 0.98]
                    }
                };
            }
            let t = m.at as f32;
            out.push((m.a[0] + (m.b[0] - m.a[0]) * t) as i16);
            out.push((m.a[1] + (m.b[1] - m.a[1]) * t) as i16);
        }
    }
}

impl Buf {
    fn trim(&mut self) {
        if self.q.len() > self.reserve + SLACK {
            let extra = self.q.len() - self.reserve;
            self.q.drain(..extra);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Une voix de 10 s par paquets de 10 ms, lue par une carte à `rate` un peu trop lente ou rapide.
    #[test]
    fn voix_reguliere_a_toute_frequence() {
        for (rate, skew) in [(48_000u32, 1.0f64), (44_100, 1.0), (48_000, 1.002), (48_000, 0.998), (96_000, 1.0)] {
            let (m, mut out, mut all) = (LiveMic::default(), vec![], vec![]);
            let (mut sent, mut need) = (0usize, 0.0);
            for _ in 0..1000 {
                let p: Vec<i16> = (sent..sent + 240).map(|i| ((i as f64 * 440.0 * std::f64::consts::TAU / 24_000.0).sin() * 10_000.0) as i16).collect();
                sent += 240;
                m.push_24k(&p);
                need += rate as f64 * 0.01 * skew;
                let n = need as usize;
                need -= n as f64;
                m.read(n, rate, &mut out);
                all.extend(out.iter().step_by(2).copied());
            }
            let tail = &all[rate as usize..];
            let secs = tail.len() as f64 / rate as f64;
            let hz = tail.windows(2).filter(|w| w[0] < 0 && w[1] >= 0).count() as f64 / secs;
            let jump = tail.windows(2).map(|w| (w[1] as i32 - w[0] as i32).abs()).max().unwrap();
            assert!((hz - 440.0).abs() < 4.0, "{rate} {skew} : {hz} Hz");
            assert!(jump < 900 && m.clear().1 == 0, "{rate} {skew} : saut {jump}");
        }
    }

    #[test]
    fn stereo_sans_diaphonie() {
        let (m, mut out) = (LiveMic::default(), vec![]);
        let frames: Vec<[i16; 2]> = (0..4800)
            .map(|i| {
                let t = i as f64 / 48_000.0;
                [(t * 440.0 * std::f64::consts::TAU).sin() * 12_000.0, (t * 880.0 * std::f64::consts::TAU).sin() * 12_000.0]
            })
            .map(|[l, r]| [l as i16, r as i16])
            .collect();
        m.push_48k_stereo(frames.into_iter());
        m.read(4000, 48_000, &mut out);
        let left: Vec<i16> = out.iter().step_by(2).copied().collect();
        let right: Vec<i16> = out.iter().skip(1).step_by(2).copied().collect();
        let hz = |s: &[i16]| s.windows(2).filter(|w| w[0] < 0 && w[1] >= 0).count() as f64 / (s.len() as f64 / 48_000.0);
        assert!((hz(&left) - 440.0).abs() < 10.0, "G : {}", hz(&left));
        assert!((hz(&right) - 880.0).abs() < 10.0, "D : {}", hz(&right));
    }

    /// Micro refermé : la voix en attente est jouée en entier, sans compter de trou.
    #[test]
    fn fin_de_voix_entiere() {
        // 30 ms : moins que la réserve, la lecture n'a même pas commencé.
        for ms in [30usize, 150] {
            let (m, mut out) = (LiveMic::default(), vec![]);
            m.push_48k((0..ms * MS).map(|_| 5000));
            m.finish(true);
            let mut heard = 0;
            while !m.ended() {
                m.read(480, 48_000, &mut out);
                heard += out.iter().step_by(2).filter(|s| **s > 4900).count();
            }
            assert!(heard >= (ms - 3) * MS, "{ms} ms : {heard}");
            m.read(4800, 48_000, &mut out);
            assert!(out.is_empty() || out[4799 * 2] == 0);
            assert_eq!(m.clear().1, 0);
        }
    }

    /// Wi-Fi irrégulier (paquets retenus jusqu'à 110 ms) : la réserve s'adapte à la première prise de parole,
    /// les suivantes n'ont plus de trou, et aucune ne prend de retard.
    #[test]
    fn wifi_irregulier_puis_autres_prises() {
        let (m, mut out) = (LiveMic::default(), vec![]);
        for take in 0..4 {
            let mut held = 0usize;
            for t in 0..1500usize {
                held += 480;
                // Tous les 700 ms, plus rien n'arrive pendant 110 ms, puis tout d'un coup.
                if t % 70 >= 11 {
                    m.push_48k_stereo((0..held).map(|_| [5000i16, 5000]));
                    held = 0;
                }
                m.read(480, 48_000, &mut out);
                assert!(m.waiting_ms() <= 330, "retard {}", m.waiting_ms());
            }
            let (secs, holes) = m.clear();
            assert!((secs - 15.0).abs() < 0.2 && if take == 0 { holes <= 7 } else { holes == 0 }, "prise {take} : {secs} s, {holes} trous");
        }
        m.forget();
        assert_eq!(m.0.whole().reserve, RESERVE);
    }

    #[test]
    fn trous_retard_et_fermeture() {
        let (m, mut out) = (LiveMic::default(), vec![]);
        m.read(480, 48_000, &mut out);
        assert!(out.is_empty(), "personne ne parle");
        m.push_24k(&[5000; 24_000]);
        assert!(m.waiting_ms() <= 180, "le retard est rattrapé");
        m.read(9600, 48_000, &mut out);
        assert!(out.iter().step_by(2).take(200).any(|s| *s > 4900) && out[9599 * 2] == 0);
        assert!(m.0.whole().reserve == 80 * MS, "un trou agrandit la réserve");
        m.push_24k(&[5000; 2400]);
        m.read(480, 48_000, &mut out);
        assert_eq!(m.clear().1, 1);
        m.read(4800, 48_000, &mut out);
        assert!(out[0] > 4000 && out[4799 * 2] == 0, "fermé : la voix s'éteint sans claquer");
    }
}
