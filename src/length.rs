//! Durée d'un fichier audio sans le décoder.
//!
//! Le décodeur ne connaît pas la durée d'un OGG, ni celle d'un MP3 sans en-tête Xing : il fallait décoder tout
//! le fichier (jusqu'à 2 s), et l'interface attendait à chaque ajout.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

/// `None` : autre format, ou fichier que le décodeur doit lire lui-même.
pub fn of_file(path: &str) -> Option<f64> {
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let head = part(&mut f, 0, 4096)?;
    if head.starts_with(b"OggS") {
        return ogg(&mut f, len, &head);
    }
    if head.starts_with(b"RIFF") {
        return wav(&mut f, len);
    }
    if head.starts_with(b"fLaC") {
        return flac(&head);
    }
    if head.get(4..8) == Some(b"ftyp") {
        return mp4(&mut f, len);
    }
    mp3(&mut f, len)
}

/// Taille du son divisée par le débit. Un fichier coupé net (panne de courant) annonce une taille nulle ou trop
/// grande : seul compte ce qui est vraiment là.
fn wav(f: &mut File, len: u64) -> Option<f64> {
    let (mut at, mut bytes_per_sec) = (12u64, 0.0);
    while at + 8 <= len {
        let h = part(f, at, 40)?;
        let size = u32le(&h, 4)? as u64;
        match h.get(..4)? {
            b"fmt " => {
                let tag = u16::from_le_bytes(h.get(8..10)?.try_into().ok()?);
                let (rate, block) = (u32le(&h, 12)?, u16::from_le_bytes(h.get(20..22)?.try_into().ok()?));
                // Entiers, flottants, ou l'un des deux annoncé autrement ; un son compressé va au décodeur.
                if !matches!(tag, 1 | 3 | 0xfffe) {
                    return None;
                }
                bytes_per_sec = rate as f64 * block as f64;
            }
            b"data" => {
                let left = len - at - 8;
                let size = if size == 0 { left } else { size.min(left) };
                return (bytes_per_sec > 0.0 && size > 0).then(|| size as f64 / bytes_per_sec);
            }
            _ => {}
        }
        at = at.checked_add(8 + size + size % 2)?;
    }
    None
}

/// Le premier bloc donne la fréquence (20 bits) et le nombre d'échantillons (36 bits).
fn flac(head: &[u8]) -> Option<f64> {
    if head.get(4)? & 0x7f != 0 {
        return None;
    }
    let v = u64::from_be_bytes(head.get(18..26)?.try_into().ok()?);
    let (rate, n) = (v >> 44, v & 0xf_ffff_ffff);
    (rate > 0 && n > 0).then(|| n as f64 / rate as f64)
}

/// Durée de la piste audio, dans `moov/trak/mdia/mdhd`.
fn mp4(f: &mut File, len: u64) -> Option<f64> {
    let (mut at, mut moov) = (0u64, None);
    while at + 8 <= len {
        let h = part(f, at, 16)?;
        let size = match u32::from_be_bytes(h.get(..4)?.try_into().ok()?) {
            0 => len - at,
            1 => u64::from_be_bytes(h.get(8..16)?.try_into().ok()?),
            n => n as u64,
        };
        if size < 8 {
            return None;
        }
        // Pochette comprise, il reste petit ; au-delà, le décodeur s'en charge.
        if h.get(4..8)? == b"moov" && size < 64 << 20 {
            moov = part(f, at + 8, size - 8);
            break;
        }
        // Taille abîmée, proche de la limite : le calcul reviendrait en arrière, sans fin.
        at = at.checked_add(size)?;
    }
    fn boxes(mut b: &[u8]) -> Vec<(&[u8], &[u8])> {
        let mut out = vec![];
        while b.len() >= 8 {
            let n = u32::from_be_bytes(b[..4].try_into().unwrap()) as usize;
            if n < 8 || n > b.len() {
                break;
            }
            out.push((&b[4..8], &b[8..n]));
            b = &b[n..];
        }
        out
    }
    let get = |b: &'_ [u8], name: &[u8]| boxes(b).into_iter().find(|x| x.0 == name).map(|x| x.1.to_vec());
    let moov = moov?;
    for (_, trak) in boxes(&moov).into_iter().filter(|x| x.0 == b"trak") {
        let Some(mdia) = get(trak, b"mdia") else { continue };
        if get(&mdia, b"hdlr").is_none_or(|h| h.get(8..12) != Some(b"soun")) {
            continue;
        }
        let m = get(&mdia, b"mdhd")?;
        let be = |at: usize| Some(u32::from_be_bytes(m.get(at..at + 4)?.try_into().ok()?));
        let (scale, n) = if *m.first()? == 1 { (be(20)?, u64::from_be_bytes(m.get(24..32)?.try_into().ok()?)) } else { (be(12)?, be(16)? as u64) };
        // Un fichier écrit par morceaux n'annonce rien ici.
        return (scale > 0 && n > 0).then(|| n as f64 / scale as f64);
    }
    None
}

fn part(f: &mut File, at: u64, size: u64) -> Option<Vec<u8>> {
    f.seek(SeekFrom::Start(at)).ok()?;
    let mut v = vec![];
    f.take(size).read_to_end(&mut v).ok()?;
    Some(v)
}

fn u32le(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// La dernière page porte le nombre d'échantillons depuis le début.
fn ogg(f: &mut File, len: u64, head: &[u8]) -> Option<f64> {
    let serial = head.get(14..18)?;
    let id = head.get(27 + *head.get(26)? as usize..)?;
    if !id.starts_with(b"\x01vorbis") {
        return None;
    }
    let rate = u32le(id, 12).filter(|r| *r > 0)?;
    // Une page fait 65 Ko au plus : il y en a au moins une ici.
    let end = part(f, len.saturating_sub(1 << 17), 1 << 17)?;
    let page = (0..end.len().saturating_sub(27)).rev().map(|i| &end[i..]).find(|p| p.starts_with(b"OggS\0") && p[6..14] != [255; 8])?;
    // Plusieurs sons à la suite : seul le décodeur en connaît le total.
    if page.get(14..18)? != serial {
        return None;
    }
    let n = u64::from_le_bytes(page[6..14].try_into().ok()?);
    (n > 0).then(|| n as f64 / rate as f64)
}

#[derive(Clone, Copy)]
struct Frame {
    size: usize,
    samples: u32,
    rate: u32,
    kbps: u32,
    /// Version et couche, les mêmes dans tout le fichier.
    kind: u8,
    mono: bool,
    v1: bool,
}

impl Frame {
    /// Trame de couche III ; les autres sont laissées au décodeur.
    fn read(b: &[u8]) -> Option<Frame> {
        const V1: [u32; 14] = [32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
        const V2: [u32; 14] = [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
        if b.len() < 4 || b[0] != 0xff || b[1] & 0xe6 != 0xe2 {
            return None;
        }
        let version = b[1] >> 3 & 3;
        let v1 = version == 3;
        let base = *[44100, 48000, 32000].get((b[2] >> 2 & 3) as usize)?;
        let rate = match version {
            3 => base,
            2 => base / 2,
            0 => base / 4,
            _ => return None,
        };
        let i = ((b[2] >> 4) as usize).checked_sub(1)?;
        let kbps = *if v1 { &V1 } else { &V2 }.get(i)?;
        let samples = if v1 { 1152 } else { 576 };
        let size = (samples / 8 * kbps * 1000 / rate + (b[2] >> 1 & 1) as u32) as usize;
        Some(Frame { size, samples, rate, kbps, kind: b[1] & 0xfe, mono: b[3] >> 6 == 3, v1 })
    }

    fn like(&self, o: &Frame) -> bool {
        self.kind == o.kind && self.rate == o.rate
    }

    /// Première trame suivie d'une autre du même genre.
    fn find(b: &[u8]) -> Option<(usize, Frame)> {
        (0..b.len()).find_map(|i| {
            let f = Frame::read(&b[i..])?;
            Frame::read(b.get(i + f.size..)?).filter(|n| n.like(&f)).map(|_| (i, f))
        })
    }
}

/// Fin de la dernière trame, et nombre de trames. Une trame compte si une autre la suit, ou si le fichier finit là.
fn frames(b: &[u8], first: &Frame) -> (usize, u64) {
    let (mut i, mut end, mut n, mut sure) = (0, 0, 0, false);
    while i + 4 <= b.len() {
        let g = Frame::read(&b[i..]).filter(|g| g.like(first));
        match g.filter(|g| sure || b.get(i + g.size..).and_then(Frame::read).is_some_and(|x| x.like(first))) {
            Some(g) => {
                i += g.size;
                (end, n, sure) = (i.min(b.len()), n + 1, true);
            }
            None => (i, sure) = (i + 1, false),
        }
    }
    (end, n)
}

/// Compte toutes les trames par morceaux de `step` octets : un mix de trois heures n'est jamais entier en mémoire.
fn count(f: &mut File, start: u64, sound: u64, first: &Frame, step: u64) -> Option<u64> {
    let (mut at, mut n) = (0, 0);
    while at < sound {
        let size = step.min(sound - at);
        let b = part(f, start + at, size)?;
        let last = at + size >= sound;
        // La dernière trame d'un morceau peut être coupée : elle est relue au début du suivant.
        let (mut i, mut sure) = (0, false);
        while i + 4 <= b.len() {
            match Frame::read(&b[i..]).filter(|g| g.like(first)) {
                Some(g) if !last && i + g.size + 4 > b.len() => break,
                Some(g) if sure || b.get(i + g.size..).and_then(Frame::read).is_some_and(|x| x.like(first)) => (i, n, sure) = (i + g.size, n + 1, true),
                _ => (i, sure) = (i + 1, false),
            }
        }
        if last || b.is_empty() {
            break;
        }
        at += i.max(1) as u64;
    }
    Some(n)
}

fn mp3(f: &mut File, len: u64) -> Option<f64> {
    let mut at = 0;
    loop {
        let h = part(f, at, 10)?;
        if h.len() < 10 || !h.starts_with(b"ID3") {
            break;
        }
        at += 10 + h[6..10].iter().fold(0, |n, b| n << 7 | (*b & 0x7f) as u64) + if h[5] & 0x10 != 0 { 10 } else { 0 };
    }
    let head = part(f, at, 1 << 16)?;
    let (skip, first) = Frame::find(&head)?;
    let frame = &head[skip..skip + first.size];
    let side = 4 + match (first.v1, first.mono) {
        (true, false) => 32,
        (false, true) => 9,
        _ => 17,
    };
    // En-tête Xing ou VBRI : il donne le nombre de trames. Le décodeur le lit aussi, mais se trompe sur la fraction de
    // seconde : jusqu'à une seconde de moins, ou quatre de plus quand la durée tombe juste.
    let be = |i: usize| frame.get(i..i + 4).map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    let xing = frame.get(side..side + 4).is_some_and(|t| t == b"Xing" || t == b"Info");
    if xing || frame.get(36..40).is_some_and(|t| t == b"VBRI") {
        let n = if !xing { be(50) } else if be(side + 4) & 1 == 1 { be(side + 8) } else { 0 };
        return (n > 0).then(|| n as f64 * first.samples as f64 / first.rate as f64);
    }
    let start = at + skip as u64;
    // Fin du son : après la dernière trame viennent parfois des étiquettes ou des débris.
    let last = len.saturating_sub(1 << 18).max(start);
    let tail = part(f, last, 1 << 18)?;
    let end = last + frames(&tail, &first).0 as u64;
    let sound = end.checked_sub(start)?;

    // Débit constant, vérifié en cinq endroits : la taille donne la durée.
    let steady = (0..5u64).all(|n| {
        let b = part(f, start + sound / 5 * n, 8192).unwrap_or_default();
        Frame::find(&b).is_some_and(|(_, g)| g.like(&first) && g.kbps == first.kbps)
    });
    if steady {
        return Some(sound as f64 * 8.0 / (first.kbps as f64 * 1000.0));
    }
    // Débit variable sans en-tête : toutes les trames sont comptées.
    let n = count(f, start, sound, &first, 4 << 20)?;
    (n > 0).then(|| (n * first.samples as u64) as f64 / first.rate as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Compté par petits morceaux ou d'un coup : le même nombre de trames.
    #[test]
    fn compte_par_morceaux() {
        let b = sound(900, |i| if i % 3 == 0 { 9 } else { 14 });
        let p = std::env::temp_dir().join(format!("rtone_len_{}_morceaux", std::process::id()));
        std::fs::write(&p, &b).unwrap();
        let mut f = File::open(&p).unwrap();
        let first = Frame::read(&b).unwrap();
        for step in [3000, 5001, 65_536, 1 << 22] {
            assert_eq!(count(&mut f, 0, b.len() as u64, &first, step), Some(900), "{step}");
        }
        drop(f);
        std::fs::remove_file(p).unwrap();
    }

    fn at(name: &str, bytes: &[u8]) -> Option<f64> {
        let p = std::env::temp_dir().join(format!("rtone_len_{}_{name}", std::process::id()));
        std::fs::write(&p, bytes).unwrap();
        let d = of_file(p.to_str().unwrap());
        let _ = std::fs::remove_file(p);
        d
    }

    /// Trames 44,1 kHz stéréo ; `code` : 9 pour 128 kb/s, 14 pour 320 kb/s.
    fn sound(n: usize, code: impl Fn(usize) -> u8) -> Vec<u8> {
        (0..n).flat_map(|i| {
            let h = [0xff, 0xfb, code(i) << 4, 0];
            let mut f = vec![0; Frame::read(&h).unwrap().size];
            f[..4].copy_from_slice(&h);
            f
        }).collect()
    }

    /// Les durées lues dans l'en-tête, et un WAV coupé net avant que sa taille soit écrite.
    #[test]
    fn wav_flac_et_m4a() {
        let mut wav = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x02\0".to_vec();
        wav.extend(48_000u32.to_le_bytes());
        wav.extend(192_000u32.to_le_bytes());
        wav.extend([4, 0, 16, 0]);
        wav.extend(b"LIST\x03\0\0\0abc\0data");
        for size in [384_000u32, 0, u32::MAX] {
            let b = [wav.clone(), size.to_le_bytes().to_vec(), vec![1; 384_000]].concat();
            assert_eq!(at("wav", &b), Some(2.0), "{size}");
        }
        let mut flac = b"fLaC\0\0\0\x22".to_vec();
        flac.extend([0; 10]);
        flac.extend((44_100u64 << 44 | 1 << 41 | 15 << 36 | 441_000).to_be_bytes());
        flac.extend([0; 16]);
        assert_eq!(at("flac", &flac), Some(10.0));
        let bx = |n: &[u8], b: &[u8]| [&(b.len() as u32 + 8).to_be_bytes()[..], n, b].concat();
        let md = |scale: u32, n: u32| bx(b"mdhd", &[&[0; 12][..], &scale.to_be_bytes(), &n.to_be_bytes(), &[0; 4]].concat());
        let hd = |k: &[u8]| bx(b"hdlr", &[&[0; 8][..], k, &[0; 12]].concat());
        let tr = |k: &[u8], s, n| bx(b"trak", &bx(b"mdia", &[md(s, n), hd(k)].concat()));
        let moov = bx(b"moov", &[bx(b"mvhd", &[0; 20]), tr(b"vide", 90_000, 1), tr(b"soun", 44_100, 220_500)].concat());
        let m4a = [bx(b"ftyp", b"M4A \0\0\0\0"), bx(b"mdat", &[9; 5000]), moov].concat();
        assert_eq!(at("m4a", &m4a), Some(5.0));
    }

    #[test]
    fn mp3_sans_en_tete() {
        let secs = 1000.0 * 1152.0 / 44100.0;
        let mut tagged = b"ID3\x03\0\0\0\0\x02\0".to_vec();
        tagged.extend([0; 256]);
        tagged.extend(sound(1000, |_| 9));
        tagged.extend([0; 60000]);
        tagged.extend(b"TAG");
        tagged.extend([0; 125]);
        assert!((at("cbr", &tagged).unwrap() - secs).abs() < 0.1);
        let vbr = at("vbr", &sound(1000, |i| if i % 3 == 0 { 14 } else { 9 })).unwrap();
        assert!((vbr - secs).abs() < 0.03, "{vbr}");
        let mut xing = sound(20, |_| 9);
        xing[36..40].copy_from_slice(b"Xing");
        assert_eq!(at("xing", &xing), None, "sans nombre de trames : au décodeur");
        xing[43] = 1;
        xing[44..48].copy_from_slice(&1000u32.to_be_bytes());
        assert!((at("xing2", &xing).unwrap() - secs).abs() < 1e-9);
        let late = [vec![0; 417], sound(1000, |_| 9)].concat();
        assert!((at("blanc", &late).unwrap() - secs).abs() < 0.1);
        assert_eq!(at("vide", b""), None);
        assert_eq!(at("autre", &[7; 5000]), None);
    }

    #[test]
    fn ogg_par_sa_derniere_page() {
        let page = |granule: u64, serial: u32, body: &[u8]| {
            let mut p = b"OggS\0\0".to_vec();
            p.extend(granule.to_le_bytes());
            p.extend(serial.to_le_bytes());
            p.extend([0; 8]);
            p.extend([1, body.len() as u8]);
            p.extend(body);
            p
        };
        let mut id = b"\x01vorbis\0\0\0\0\x02".to_vec();
        id.extend(48000u32.to_le_bytes());
        id.extend([0; 14]);
        let ok = [page(0, 5, &id), page(48000 * 7, 5, &[1; 90]), page(u64::MAX, 5, &[1; 90])].concat();
        assert_eq!(at("ogg", &ok), Some(7.0));
        assert_eq!(at("ogg2", &[ok, page(99, 6, &[1; 90])].concat()), None);
    }
}
