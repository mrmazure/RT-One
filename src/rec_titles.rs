//! Titres diffusés, écrits dans les fichiers de la pige et des enregistrements : repères d'un WAV, chapitres des
//! autres formats. Un logiciel de montage les montre, et RT One les annonce quand il rediffuse le fichier.

use crate::ffmpeg::{ffmpeg_cmd, resolve_ffmpeg};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Secondes depuis le début du fichier, et « Artiste - Titre ».
pub type Title = (f64, String);

/// Signature de nos fichiers : les repères d'un autre logiciel ne sont pas des titres.
const MADE_BY: &str = "RT One";
/// Deux changements plus proches que cela : seul le dernier compte.
const BRIEF: f64 = 1.0;

// ---------------------------------------------------------------- Pendant l'enregistrement

/// Titres du fichier en cours.
#[derive(Default)]
pub struct Sheet(Mutex<(String, Vec<Title>)>);

impl Sheet {
    /// `text` passe à l'antenne, à `pos` secondes du début du fichier.
    pub fn now(&self, pos: f64, text: &str) {
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if text.is_empty() || s.0 == text {
            return;
        }
        s.0 = text.into();
        if s.1.last().is_some_and(|l| pos - l.0 < BRIEF) {
            s.1.pop();
        }
        // Revenu au titre d'avant : rien n'a changé.
        if s.1.last().is_none_or(|l| l.1 != text) {
            s.1.push((pos, text.into()));
        }
    }
    /// Un fichier se termine : ses titres. Le suivant commence avec celui qui passe encore.
    pub fn turn(&self) -> Vec<Title> {
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        // Le changement de fichier peut croiser un changement de titre : rien ne recule dans le temps.
        let mut last = 0.0;
        s.1.retain(|t| {
            let ok = t.0 >= last;
            last = t.0.max(last);
            ok
        });
        let next = if s.0.is_empty() { vec![] } else { vec![(0.0, s.0.clone())] };
        std::mem::replace(&mut s.1, next)
    }
}

// ---------------------------------------------------------------- Fin du programme

static BUSY: AtomicUsize = AtomicUsize::new(0);

/// Un fichier est ouvert ou en train d'être terminé, tant que cette valeur existe.
pub struct Busy(());

impl Busy {
    pub fn new() -> Busy {
        BUSY.fetch_add(1, Ordering::SeqCst);
        Busy(())
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        BUSY.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Avant de quitter : attend que les fichiers soient terminés, au plus `most`.
pub fn wait_all(most: Duration) {
    let t = Instant::now();
    while BUSY.load(Ordering::SeqCst) > 0 && t.elapsed() < most {
        std::thread::sleep(Duration::from_millis(20));
    }
}

// ---------------------------------------------------------------- Écriture

fn is_wav(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav"))
}

/// Écrit les titres dans un fichier terminé, qui dure `len` secondes. En cas d'échec, il reste tel qu'il était.
pub fn write(path: &Path, titles: &[Title], len: f64, ffmpeg: &str) -> Result<(), String> {
    let titles: Vec<Title> = titles.iter().filter(|t| t.0 < len).cloned().collect();
    if titles.is_empty() {
        return Ok(());
    }
    let r = if is_wav(path) { write_wav(path, &titles).map_err(|e| e.to_string()) } else { write_other(path, &titles, len, ffmpeg) };
    if let Err(e) = &r {
        crate::logger::log("ERROR", &format!("Titres non écrits dans « {} » : {e}", path.display()));
    }
    r
}

fn chunk(out: &mut Vec<u8>, id: &[u8; 4], body: &[u8]) {
    out.extend_from_slice(id);
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(body);
    if body.len() % 2 == 1 {
        out.push(0);
    }
}

/// Cherche les blocs d'un WAV : nom, début du contenu, longueur.
fn chunks(f: &mut std::fs::File) -> std::io::Result<Vec<([u8; 4], u64, u64)>> {
    let bad = || std::io::Error::new(std::io::ErrorKind::InvalidData, "ce n'est pas un WAV");
    let end = f.seek(SeekFrom::End(0))?;
    f.seek(SeekFrom::Start(0))?;
    let mut h = [0u8; 12];
    f.read_exact(&mut h)?;
    if &h[..4] != b"RIFF" || &h[8..] != b"WAVE" {
        return Err(bad());
    }
    let (mut at, mut out) = (12u64, vec![]);
    while at + 8 <= end && out.len() < 200 {
        f.seek(SeekFrom::Start(at))?;
        let mut h = [0u8; 8];
        f.read_exact(&mut h)?;
        let len = u32::from_le_bytes([h[4], h[5], h[6], h[7]]) as u64;
        out.push(([h[0], h[1], h[2], h[3]], at + 8, len));
        at += 8 + len + len % 2;
    }
    Ok(out)
}

fn wav_rate(f: &mut std::fs::File, all: &[([u8; 4], u64, u64)]) -> std::io::Result<u32> {
    let bad = || std::io::Error::new(std::io::ErrorKind::InvalidData, "WAV sans format");
    let fmt = all.iter().find(|c| &c.0 == b"fmt " && c.2 >= 16).ok_or_else(bad)?;
    f.seek(SeekFrom::Start(fmt.1 + 4))?;
    let mut b = [0u8; 4];
    f.read_exact(&mut b)?;
    Some(u32::from_le_bytes(b)).filter(|r| *r > 0).ok_or_else(bad)
}

/// Repères « cue » et leurs noms, ajoutés derrière le son : lui n'est pas touché.
fn write_wav(path: &Path, titles: &[Title]) -> std::io::Result<()> {
    let mut f = std::fs::OpenOptions::new().read(true).write(true).open(path)?;
    let all = chunks(&mut f)?;
    let rate = wav_rate(&mut f, &all)?;
    let (mut cue, mut names) = ((titles.len() as u32).to_le_bytes().to_vec(), b"adtl".to_vec());
    for (i, (t, text)) in titles.iter().enumerate() {
        let (id, frame) = ((i as u32 + 1).to_le_bytes(), ((t * rate as f64).round() as u32).to_le_bytes());
        for part in [&id[..], &frame, b"data", &[0; 4], &[0; 4], &frame] {
            cue.extend_from_slice(part);
        }
        chunk(&mut names, b"labl", &[&id[..], text.as_bytes(), &[0]].concat());
    }
    let mut info = b"INFO".to_vec();
    chunk(&mut info, b"ISFT", &[MADE_BY.as_bytes(), &[0]].concat());
    let mut add = vec![];
    chunk(&mut add, b"cue ", &cue);
    chunk(&mut add, b"LIST", &names);
    chunk(&mut add, b"LIST", &info);
    let end = f.seek(SeekFrom::End(0))?;
    let total = end + end % 2 + add.len() as u64;
    let size = u32::try_from(total - 8).map_err(|_| std::io::Error::new(std::io::ErrorKind::Other, "fichier de plus de 4 Go"))?;
    if end % 2 == 1 {
        f.write_all(&[0])?;
    }
    f.write_all(&add)?;
    f.seek(SeekFrom::Start(4))?;
    f.write_all(&size.to_le_bytes())
}

/// Caractères qui ont un sens dans un fichier de métadonnées de ffmpeg.
fn escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '=' | ';' | '#' | '\\' => out.extend(['\\', c]),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

fn beside(path: &Path, end: &str) -> PathBuf {
    let mut n = path.file_name().unwrap_or_default().to_os_string();
    n.push(end);
    path.with_file_name(n)
}

/// Le son est recopié tel quel, sans nouvelle compression, puis le nouveau fichier prend la place de l'ancien.
fn write_other(path: &Path, titles: &[Title], len: f64, ffmpeg: &str) -> Result<(), String> {
    let exe = resolve_ffmpeg(ffmpeg).ok_or("ffmpeg introuvable")?;
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let ms = |t: f64| (t * 1000.0).round() as u64;
    let comments = matches!(ext.as_str(), "ogg" | "opus" | "flac");
    let mut meta = format!(";FFMETADATA1\nencoded_by={MADE_BY}\n");
    for (i, (t, text)) in titles.iter().enumerate() {
        let (a, b, text) = (ms(*t), ms(titles.get(i + 1).map_or(len, |n| n.0)), escape(text));
        if comments {
            let n = i + 1;
            meta += &format!("CHAPTER{n:03}={:02}:{:02}:{:02}.{:03}\nCHAPTER{n:03}NAME={text}\n", a / 3_600_000, a / 60_000 % 60, a / 1000 % 60, a % 1000);
        } else {
            meta += &format!("[CHAPTER]\nTIMEBASE=1/1000\nSTART={a}\nEND={b}\ntitle={text}\n");
        }
    }
    let (list, new) = (beside(path, ".titres.txt"), beside(path, ".titres.tmp"));
    let done = (|| {
        std::fs::write(&list, meta).map_err(|e| e.to_string())?;
        let format = match ext.as_str() {
            "ogg" | "opus" => "ogg",
            "flac" => "flac",
            "aac" => "adts",
            "mp3" => "mp3",
            _ => return Err(format!("format « {ext} » sans titres")),
        };
        let mut c = ffmpeg_cmd(&exe);
        c.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-i"]).arg(path).arg("-i").arg(&list);
        c.args(["-map", "0:a", "-c", "copy", "-map_metadata", "1", "-map_chapters", if comments { "-1" } else { "1" }]);
        if format == "ogg" {
            c.args(["-map_metadata:s:a:0", "1:g"]);
        }
        if format == "adts" {
            c.args(["-write_id3v2", "1"]);
        }
        let out = c.args(["-f", format]).arg(&new).stdin(Stdio::null()).output().map_err(|e| e.to_string())?;
        // Un fichier plus court que l'original aurait perdu du son : on garde l'original.
        let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        if !out.status.success() || size(&new) * 100 < size(path) * 98 {
            return Err(String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("copie incomplète").to_string());
        }
        std::fs::rename(&new, path).map_err(|e| e.to_string())
    })();
    let _ = std::fs::remove_file(&list);
    let _ = std::fs::remove_file(&new);
    done
}

// ---------------------------------------------------------------- Lecture

/// Titres écrits par RT One dans ce fichier ; vide s'il n'en a pas.
pub fn read(path: &Path, ffmpeg: &str) -> Vec<Title> {
    if is_wav(path) { read_wav(path).unwrap_or_default() } else { read_other(path, ffmpeg).unwrap_or_default() }
}

fn read_wav(path: &Path) -> std::io::Result<Vec<Title>> {
    let mut f = std::fs::File::open(path)?;
    let all = chunks(&mut f)?;
    let rate = wav_rate(&mut f, &all)?;
    let (mut at, mut names, mut ours) = (std::collections::HashMap::new(), std::collections::HashMap::new(), false);
    let num = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    for (id, from, len) in all.iter().filter(|c| matches!(&c.0, b"cue " | b"LIST") && c.2 < 4_000_000) {
        let mut b = vec![0u8; *len as usize];
        f.seek(SeekFrom::Start(*from))?;
        f.read_exact(&mut b)?;
        if id == b"cue " {
            at.extend(b.get(4..).unwrap_or(&[]).chunks_exact(24).map(|c| (num(c), num(&c[20..]) as f64 / rate as f64)));
            continue;
        }
        let (kind, mut rest) = b.split_at(b.len().min(4));
        while rest.len() >= 8 {
            let n = (num(&rest[4..]) as usize).min(rest.len() - 8);
            let (id, body) = (&rest[..4], &rest[8..8 + n]);
            let text = |b: &[u8]| String::from_utf8_lossy(b).trim_end_matches('\0').to_string();
            if kind == b"adtl" && id == b"labl" && n > 4 {
                names.insert(num(body), text(&body[4..]));
            }
            ours |= kind == b"INFO" && id == b"ISFT" && text(body) == MADE_BY;
            rest = &rest[(8 + n + n % 2).min(rest.len())..];
        }
    }
    if !ours {
        return Ok(vec![]);
    }
    let mut v: Vec<Title> = names.into_iter().filter_map(|(id, t)| Some((*at.get(&id)?, t))).collect();
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    Ok(v)
}

fn read_other(path: &Path, ffmpeg: &str) -> Option<Vec<Title>> {
    let exe = resolve_ffmpeg(ffmpeg)?;
    let ogg = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ogg") || e.eq_ignore_ascii_case("opus"));
    let mut c = ffmpeg_cmd(&exe);
    c.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-i"]).arg(path);
    if ogg {
        c.args(["-map_metadata", "0:s:a:0"]);
    }
    let out = c.args(["-f", "ffmetadata", "-"]).stdin(Stdio::null()).output().ok()?;
    Some(parse(&String::from_utf8_lossy(&out.stdout)))
}

fn parse(meta: &str) -> Vec<Title> {
    let (mut ours, mut out, mut start, mut base) = (false, vec![], 0.0, 0.001);
    for l in meta.lines() {
        // Le premier « = » qui n'est pas échappé sépare le nom de la valeur.
        let Some((k, v)) = l.split_once('=') else { continue };
        let mut text = String::new();
        let mut c = v.chars();
        while let Some(x) = c.next() {
            text.extend(if x == '\\' { c.next() } else { Some(x) });
        }
        match k.to_ascii_lowercase().as_str() {
            "encoded_by" => ours |= text == MADE_BY,
            "timebase" => base = text.split_once('/').and_then(|(a, b)| Some(a.parse::<f64>().ok()? / b.parse::<f64>().ok().filter(|b| *b > 0.0)?)).unwrap_or(0.001),
            "start" => start = text.parse::<f64>().unwrap_or(0.0) * base,
            "title" if l.starts_with("title") && !text.is_empty() => out.push((start, text)),
            _ => {}
        }
    }
    if ours { out } else { vec![] }
}

// ---------------------------------------------------------------- Rediffusion

/// Titres du fichier à l'antenne, lus dans un autre fil.
pub struct Replay {
    path: String,
    asked: Instant,
    list: Arc<Mutex<Option<Vec<Title>>>>,
}

impl Default for Replay {
    fn default() -> Self {
        Replay { path: String::new(), asked: Instant::now(), list: Arc::default() }
    }
}

impl Replay {
    /// Titre à `pos` secondes de `path`. `None` : pas encore lu, à redemander ; vide : ce fichier n'en a pas.
    pub fn title(&mut self, path: &str, pos: f64, ffmpeg: &str) -> Option<String> {
        if self.path != path {
            (self.path, self.asked, self.list) = (path.into(), Instant::now(), Arc::default());
            let (list, path, ffmpeg) = (self.list.clone(), PathBuf::from(path), ffmpeg.to_string());
            std::thread::spawn(move || {
                let v = read(&path, &ffmpeg);
                *list.lock().unwrap_or_else(|e| e.into_inner()) = Some(v);
            });
        }
        self.at(pos).or_else(|| (self.asked.elapsed() > Duration::from_secs(4)).then(String::new))
    }
    fn at(&self, pos: f64) -> Option<String> {
        let l = self.list.lock().unwrap_or_else(|e| e.into_inner());
        let l = l.as_ref()?;
        Some(l.iter().rev().find(|t| t.0 <= pos + 0.05).or(l.first()).map(|t| t.1.clone()).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rtone-titres-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn titres_du_fichier_en_cours() {
        let s = Sheet::default();
        for (t, x) in [(0.0, "A - Un"), (0.0, "A - Un"), (10.0, ""), (12.0, "Jingle"), (12.4, "B - Deux"), (30.0, "C"), (30.5, "B - Deux")] {
            s.now(t, x);
        }
        assert_eq!(s.turn(), [(0.0, "A - Un".to_string()), (12.0 + 0.4, "B - Deux".into())]);
        // Le fichier suivant reprend le titre qui passe encore.
        s.now(5.0, "D");
        assert_eq!(s.turn(), [(0.0, "B - Deux".to_string()), (5.0, "D".into())]);
        assert_eq!(parse("encoded_by=RT One\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=2500\nEND=9\ntitle=A\\=B \\\\ C\n"), [(2.5, "A=B \\ C".to_string())]);
        assert!(parse("[CHAPTER]\nSTART=0\ntitle=Chapitre d'un autre\n").is_empty());
    }

    #[test]
    fn titres_dans_un_wav() {
        let d = folder("wav");
        let p = d.join("a.wav");
        for frames in [44100 * 3, 44100 * 3 + 1] {
            let spec = hound::WavSpec { channels: 1, sample_rate: 44100, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
            let mut w = hound::WavWriter::create(&p, spec).unwrap();
            (0..frames).for_each(|i| w.write_sample((i % 1000) as i16).unwrap());
            w.finalize().unwrap();
            assert!(read(&p, "").is_empty());
            let t = vec![(0.0, "ADÉ - Tout savoir".to_string()), (1.5, "Dua Lipa - Go Easy".into())];
            write(&p, &[t.clone(), vec![(99.0, "Après la fin".into())]].concat(), 3.0, "").unwrap();
            assert_eq!(read(&p, ""), t);
            // Le son n'a pas bougé, et la taille annoncée est la bonne.
            assert_eq!(hound::WavReader::open(&p).unwrap().into_samples::<i16>().count(), frames);
            let b = std::fs::read(&p).unwrap();
            assert_eq!(u32::from_le_bytes([b[4], b[5], b[6], b[7]]) as usize + 8, b.len());
            assert!((crate::audio::quick_duration(&p.to_string_lossy()).unwrap() - 3.0).abs() < 0.01);
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Chaque codec de la pige, avec un vrai ffmpeg s'il y en a un.
    #[test]
    fn titres_dans_les_autres_formats() {
        let Some(exe) = resolve_ffmpeg("").or_else(crate::ffmpeg::find_ffmpeg) else { return };
        let d = folder("codecs");
        for (ext, codec) in [("mp3", "libmp3lame"), ("ogg", "libvorbis"), ("flac", "flac"), ("aac", "aac"), ("opus", "libopus")] {
            let p = d.join(format!("a.{ext}"));
            let f = if ext == "aac" { "adts" } else if ext == "opus" { "ogg" } else { ext };
            let ok = ffmpeg_cmd(&exe).args(["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=440:d=6", "-c:a", codec, "-f", f]).arg(&p).status().unwrap();
            assert!(ok.success(), "{ext}");
            let t = vec![(0.0, "ADÉ - Tout = savoir ; #1".to_string()), (2.5, "Dua Lipa - Go Easy".into())];
            write(&p, &t, 6.0, &exe).unwrap();
            let back = read(&p, &exe);
            assert_eq!(back.iter().map(|x| &x.1).collect::<Vec<_>>(), t.iter().map(|x| &x.1).collect::<Vec<_>>(), "{ext}");
            assert!(back.iter().zip(&t).all(|(a, b)| (a.0 - b.0).abs() < 0.06), "{ext} {back:?}");
            // RT One ne lit pas l'Opus.
            if ext == "opus" {
                continue;
            }
            let len = crate::audio::quick_duration(&p.to_string_lossy()).unwrap_or(0.0);
            assert!((len - 6.0).abs() < 0.15, "{ext} : {len}");
            assert!(crate::audio::decoder(&p.to_string_lossy(), false).is_some(), "{ext}");
        }
        // Rien ne traîne à côté.
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 5);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
