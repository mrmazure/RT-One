//! Lecture des M4A / MP4 (AAC et ALAC).
//!
//! rodio 0.20 n'annonce pas la taille du fichier à symphonia, qui en a besoin pour ce conteneur :
//! l'ouverture d'un M4A y provoque une panique. On passe donc directement par symphonia.

use rodio::Source;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{Decoder, DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error;
use symphonia::core::formats::{FormatOptions, FormatReader};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

/// Le contenu fait foi, pas l'extension.
pub fn is_mp4(path: &Path) -> bool {
    let mut head = [0u8; 8];
    File::open(path).and_then(|mut f| f.read_exact(&mut head)).is_ok() && &head[4..] == b"ftyp"
}

pub struct Mp4 {
    path: PathBuf,
    looped: bool,
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track: u32,
    buf: Option<SampleBuffer<i16>>,
    i: usize,
    channels: u16,
    rate: u32,
    length: Option<Duration>,
}

impl Mp4 {
    pub fn open(path: &Path, looped: bool) -> Option<Mp4> {
        let file = File::open(path).ok()?;
        let stream = MediaSourceStream::new(Box::new(file), Default::default());
        let mut hint = Hint::new();
        hint.with_extension("m4a");
        let format = symphonia::default::get_probe().format(&hint, stream, &FormatOptions::default(), &MetadataOptions::default()).ok()?.format;
        // Une vidéo ou une pochette peut accompagner le son.
        let known = |t: &&symphonia::core::formats::Track| t.codec_params.codec != CODEC_TYPE_NULL && symphonia::default::get_codecs().get_codec(t.codec_params.codec).is_some();
        let track = format.tracks().iter().find(known)?;
        let (id, params) = (track.id, track.codec_params.clone());
        let decoder = symphonia::default::get_codecs().make(&params, &DecoderOptions::default()).ok()?;
        let length = params.time_base.zip(params.n_frames).map(|(b, n)| b.calc_time(n)).map(|t| Duration::from_secs_f64(t.seconds as f64 + t.frac));
        let mut m = Mp4 { path: path.to_path_buf(), looped, format, decoder, track: id, buf: None, i: 0, channels: 0, rate: 0, length };
        // Canaux et fréquence ne sont sûrs qu'une fois le son décodé.
        m.fill()?;
        Some(m)
    }

    /// Décode le paquet suivant.
    fn fill(&mut self) -> Option<()> {
        loop {
            let packet = self.format.next_packet().ok()?;
            if packet.track_id() != self.track {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(d) if d.frames() > 0 => {
                    let spec = *d.spec();
                    (self.channels, self.rate) = (spec.channels.count() as u16, spec.rate);
                    let mut buf = SampleBuffer::new(d.capacity() as u64, spec);
                    buf.copy_interleaved_ref(d);
                    (self.buf, self.i) = (Some(buf), 0);
                    return Some(());
                }
                // Un paquet abîmé est sauté.
                Ok(_) | Err(Error::DecodeError(_)) => {}
                Err(_) => return None,
            }
        }
    }
}

impl Iterator for Mp4 {
    type Item = i16;
    fn next(&mut self) -> Option<i16> {
        if self.i >= self.buf.as_ref()?.len() && self.fill().is_none() {
            if !self.looped {
                self.buf = None;
                return None;
            }
            *self = Mp4::open(&self.path, true)?;
        }
        self.i += 1;
        self.buf.as_ref()?.samples().get(self.i - 1).copied()
    }
}

impl Source for Mp4 {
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
        self.length.filter(|_| !self.looped)
    }
}
