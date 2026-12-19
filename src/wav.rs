//! WAV files: a streaming writer for recordings, and a reader and writer for
//! whole files that the sound editor uses.

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Sample formats Etcher writes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Format {
    Pcm16,
    Pcm24,
    Float32,
}

impl Format {
    pub fn parse(s: &str) -> Format {
        match s {
            "16" | "pcm16" => Format::Pcm16,
            "24" | "pcm24" => Format::Pcm24,
            _ => Format::Float32,
        }
    }

    fn bits(self) -> u16 {
        match self {
            Format::Pcm16 => 16,
            Format::Pcm24 => 24,
            Format::Float32 => 32,
        }
    }

    fn tag(self) -> u16 {
        if self == Format::Float32 {
            3
        } else {
            1
        }
    }
}

fn header(rate: u32, ch: u16, fmt: Format, data_bytes: u32) -> Vec<u8> {
    let block = ch * fmt.bits() / 8;
    let mut h = Vec::with_capacity(44);
    h.extend_from_slice(b"RIFF");
    h.extend_from_slice(&(36u32.saturating_add(data_bytes)).to_le_bytes());
    h.extend_from_slice(b"WAVEfmt ");
    h.extend_from_slice(&16u32.to_le_bytes());
    h.extend_from_slice(&fmt.tag().to_le_bytes());
    h.extend_from_slice(&ch.to_le_bytes());
    h.extend_from_slice(&rate.to_le_bytes());
    h.extend_from_slice(&(rate * block as u32).to_le_bytes());
    h.extend_from_slice(&block.to_le_bytes());
    h.extend_from_slice(&fmt.bits().to_le_bytes());
    h.extend_from_slice(b"data");
    h.extend_from_slice(&data_bytes.to_le_bytes());
    h
}

/// Past this many sound bytes a plain RIFF header can no longer hold the
/// sizes (the 32-bit size field is also reserved at 0xFFFF_FFFF), so the
/// file must carry its sizes in a 64-bit ds64 chunk instead (RF64).
const RIFF_LIMIT: u64 = u32::MAX as u64 - 72;

/// An 80-byte header that can become RF64 without moving any sound: the
/// chunk after WAVE starts out as an ignorable JUNK filler and, once the
/// take passes `RIFF_LIMIT`, is rewritten in place as the ds64 chunk with
/// the real 64-bit sizes. Small takes stay plain RIFF files every player
/// already reads; long ones become RF64.
fn big_header(rate: u32, ch: u16, fmt: Format, data: u64, rf64: bool) -> Vec<u8> {
    let block = ch * fmt.bits() / 8;
    let frames = if block > 0 { data / block as u64 } else { 0 };
    let mut h = Vec::with_capacity(80);
    h.extend_from_slice(if rf64 { b"RF64" } else { b"RIFF" });
    h.extend_from_slice(&if rf64 { u32::MAX } else { (72 + data).min(u32::MAX as u64) as u32 }.to_le_bytes());
    h.extend_from_slice(b"WAVE");
    h.extend_from_slice(if rf64 { b"ds64" } else { b"JUNK" });
    h.extend_from_slice(&28u32.to_le_bytes());
    if rf64 {
        h.extend_from_slice(&(72 + data).to_le_bytes());
        h.extend_from_slice(&data.to_le_bytes());
        h.extend_from_slice(&frames.to_le_bytes());
        h.extend_from_slice(&0u32.to_le_bytes());
    } else {
        h.resize(h.len() + 28, 0);
    }
    h.extend_from_slice(b"fmt ");
    h.extend_from_slice(&16u32.to_le_bytes());
    h.extend_from_slice(&fmt.tag().to_le_bytes());
    h.extend_from_slice(&ch.to_le_bytes());
    h.extend_from_slice(&rate.to_le_bytes());
    h.extend_from_slice(&(rate * block as u32).to_le_bytes());
    h.extend_from_slice(&block.to_le_bytes());
    h.extend_from_slice(&fmt.bits().to_le_bytes());
    h.extend_from_slice(b"data");
    h.extend_from_slice(&if rf64 { u32::MAX } else { data as u32 }.to_le_bytes());
    h
}

fn push_sample(out: &mut Vec<u8>, x: f32, fmt: Format) {
    // One conversion table, mirrored exactly in ui/editor.js writeWav and
    // the inverse of decode below (which divides by 32768 / 8388608):
    // negatives scale by the full range so -1.0 round-trips exactly,
    // positives by one less so +1.0 lands on the top code instead of
    // wrapping past it.
    let y = x.clamp(-1.0, 1.0);
    match fmt {
        Format::Float32 => out.extend_from_slice(&x.to_le_bytes()),
        Format::Pcm16 => {
            let v = (if y < 0.0 { y * 32768.0 } else { y * 32767.0 })
                .round()
                .clamp(-32768.0, 32767.0) as i16;
            out.extend_from_slice(&v.to_le_bytes());
        }
        Format::Pcm24 => {
            let v = (if y < 0.0 { y * 8_388_608.0 } else { y * 8_388_607.0 })
                .round()
                .clamp(-8_388_608.0, 8_388_607.0) as i32;
            out.extend_from_slice(&v.to_le_bytes()[..3]);
        }
    }
}

/// A whole file in memory: interleaved samples. Over the RIFF limit the
/// header is RF64 (ds64 chunk) instead of plain RIFF.
pub fn encode(samples: &[f32], rate: u32, ch: u16, fmt: Format) -> Vec<u8> {
    let bytes = samples.len() as u64 * fmt.bits() as u64 / 8;
    let mut out = if bytes > RIFF_LIMIT {
        big_header(rate, ch, fmt, bytes, true)
    } else {
        header(rate, ch, fmt, bytes as u32)
    };
    out.reserve(bytes as usize);
    for &x in samples {
        push_sample(&mut out, x, fmt);
    }
    out
}

/// What a WAV holds.
#[derive(Debug, Clone, PartialEq)]
pub struct Info {
    pub rate: u32,
    pub channels: u16,
    pub frames: u64,
    pub bits: u16,
    pub float: bool,
    /// True when sizes live in a ds64 chunk (a file past the RIFF limit).
    pub rf64: bool,
}

/// Find the fmt and data chunks. Returns the info and the data range.
fn parse(b: &[u8]) -> Result<(Info, usize, usize), String> {
    let rf64 = b.len() >= 4 && &b[0..4] == b"RF64";
    if b.len() < 12 || (!rf64 && &b[0..4] != b"RIFF") || &b[8..12] != b"WAVE" {
        return Err("not a WAV file".into());
    }
    let u16_at = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
    let u32_at = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let u64_at = |i: usize| u64::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3], b[i + 4], b[i + 5], b[i + 6], b[i + 7]]);
    let mut i = 12;
    let mut fmt: Option<(u16, u16, u32, u16)> = None;
    let mut ds64_data: Option<u64> = None;
    while i + 8 <= b.len() {
        let id = &b[i..i + 4];
        let len = u32_at(i + 4) as usize;
        let body = i + 8;
        if id == b"fmt " && body + 16 <= b.len() {
            let mut tag = u16_at(body);
            let ch = u16_at(body + 2);
            let rate = u32_at(body + 4);
            let bits = u16_at(body + 14);
            // WAVE_FORMAT_EXTENSIBLE keeps the real tag in its sub-format.
            if tag == 0xFFFE && len >= 26 && body + 26 <= b.len() {
                tag = u16_at(body + 24);
            }
            fmt = Some((tag, ch, rate, bits));
        } else if id == b"ds64" && body + 28 <= b.len() {
            // RF64 sizes: riff size, sound size, sample count, table length.
            ds64_data = Some(u64_at(body + 8));
        } else if id == b"data" {
            let (tag, ch, rate, bits) = fmt.ok_or("the WAV has no format block before its sound")?;
            let float = match (tag, bits) {
                (1, 8) | (1, 16) | (1, 24) | (1, 32) => false,
                (3, 32) | (3, 64) => true,
                _ => return Err(format!("this WAV uses a sample format Etcher can't read ({bits} bit, type {tag})")),
            };
            if ch == 0 || rate == 0 {
                return Err("the WAV says it has no channels".into());
            }
            // The sound size comes from ds64 when the 32-bit field is the
            // 0xFFFF_FFFF placeholder. A recording cut off before its header
            // was finished says 0 or too much: read to the end of the file
            // instead of trusting it (sizes never run past the bytes here).
            let declared = if len == u32::MAX as usize { ds64_data.unwrap_or(0) } else { len as u64 };
            let avail = (b.len() - body) as u64;
            let use_len = if declared == 0 { avail } else { declared.min(avail) };
            let block = ch as usize * bits as usize / 8;
            let frames = use_len / block.max(1) as u64;
            return Ok((Info { rate, channels: ch, frames, bits, float, rf64 }, body, body + frames as usize * block));
        }
        i = body.saturating_add(len).saturating_add(len & 1);
    }
    Err("the WAV has no sound in it".into())
}

pub fn info(b: &[u8]) -> Result<Info, String> {
    parse(b).map(|(i, _, _)| i)
}

/// Read the first part of a file and work out its length from the header.
pub fn info_file(p: &Path) -> Result<Info, String> {
    use std::io::Read;
    let mut f = File::open(p).map_err(|e| e.to_string())?;
    let total = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut head = vec![0u8; 4096.min(total as usize)];
    f.read_exact(&mut head).map_err(|e| e.to_string())?;
    // Only the header is read, so take the data length from the file size.
    let (mut i, body, _) = match parse(&head) {
        Ok(v) => v,
        Err(e) => return Err(e),
    };
    let block = i.channels as u64 * i.bits as u64 / 8;
    i.frames = total.saturating_sub(body as u64) / block.max(1);
    Ok(i)
}

/// Decode a whole WAV to interleaved f32.
pub fn decode(b: &[u8]) -> Result<(Info, Vec<f32>), String> {
    let (info, start, end) = parse(b)?;
    let d = &b[start..end];
    let s: Vec<f32> = match (info.float, info.bits) {
        (true, 64) => d.chunks_exact(8).map(|c| f64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]) as f32).collect(),
        (true, _) => d.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect(),
        (false, 8) => d.iter().map(|c| (*c as f32 - 128.0) / 128.0).collect(),
        (false, 16) => d.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect(),
        (false, 24) => d
            .chunks_exact(3)
            .map(|c| (i32::from_le_bytes([0, c[0], c[1], c[2]]) >> 8) as f32 / 8_388_608.0)
            .collect(),
        (false, _) => d.chunks_exact(4).map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]]) as f32 / 2_147_483_648.0).collect(),
    };
    Ok((info, s))
}

/// Change a whole sound's sample rate offline, with a windowed sinc
/// (Hann window), so sharing a 44.1 kHz bounce doesn't bake in the aliasing
/// of the live linear resampler. Weights are normalised per output frame,
/// which keeps constant level exact right up to the edges.
pub fn resample(samples: &[f32], from: u32, to: u32, ch: u16) -> Result<Vec<f32>, String> {
    if from == 0 || to == 0 || ch == 0 {
        return Err("the WAV says it has no channels or rate".into());
    }
    let ch = ch as usize;
    if samples.len() % ch != 0 {
        return Err("the sound doesn't line up in whole frames".into());
    }
    if from == to {
        return Ok(samples.to_vec());
    }
    let in_frames = samples.len() / ch;
    let out_frames = ((in_frames as f64 * to as f64 / from as f64).round()) as usize;
    // Cutoff, as a share of the input Nyquist rate; widens the kernel when
    // going down in rate so nothing above the new Nyquist gets through.
    let fc = (to as f64 / from as f64).min(1.0);
    let radius = (32.0 / fc).ceil();
    let mut out = vec![0f32; out_frames * ch];
    let mut acc = vec![0f32; ch];
    for i in 0..out_frames {
        let centre = i as f64 * from as f64 / to as f64;
        let lo = ((centre - radius).ceil() as i64).max(0);
        let hi = ((centre + radius).floor() as i64).min(in_frames as i64 - 1);
        let mut wsum = 0f64;
        acc.iter_mut().for_each(|a| *a = 0.0);
        let mut k = lo;
        while k <= hi {
            let d = centre - k as f64;
            if d.abs() < radius {
                let x = fc * d;
                let sinc = if x == 0.0 { 1.0 } else { (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x) };
                let w = fc * sinc * (0.5 + 0.5 * (std::f64::consts::PI * d / radius).cos());
                wsum += w;
                let base = k as usize * ch;
                for c in 0..ch {
                    acc[c] += (w * samples[base + c] as f64) as f32;
                }
            }
            k += 1;
        }
        if wsum.abs() > 1e-12 {
            for c in 0..ch {
                out[i * ch + c] = (acc[c] as f64 / wsum) as f32;
            }
        }
    }
    Ok(out)
}

/// A recording being written as it happens: 32-bit float, the header patched
/// with the real length when it closes (and every few seconds, so a crash
/// still leaves a file that opens). Past the RIFF limit the header becomes
/// RF64 in place (see `big_header`), so long takes stay valid. The first
/// write or patch failure is sticky: later writes fail at once without
/// touching the file, `bytes_written` only ever counts sound that reached
/// the file, and `finish` reports that first failure even if a later patch
/// happens to work — a disk-full take must never look like a finished one.
pub struct Writer {
    f: BufWriter<File>,
    rate: u32,
    ch: u16,
    bytes: u64,
    since_patch: u64,
    rf64: bool,
    error: Option<String>,
    pub path: PathBuf,
}

impl Writer {
    pub fn create(path: PathBuf, rate: u32, ch: u16) -> Result<Writer, String> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d).map_err(|e| format!("can't make {}: {e}", d.display()))?;
        }
        let f = File::create(&path).map_err(|e| format!("can't write {}: {e}", path.display()))?;
        let mut f = BufWriter::with_capacity(1 << 16, f);
        f.write_all(&big_header(rate, ch, Format::Float32, 0, false)).map_err(|e| e.to_string())?;
        Ok(Writer { f, rate, ch, bytes: 0, since_patch: 0, rf64: false, error: None, path })
    }

    pub fn write(&mut self, samples: &[f32]) -> Result<(), String> {
        if let Some(e) = &self.error {
            return Err(e.clone());
        }
        let mut buf = Vec::with_capacity(samples.len() * 4);
        for &x in samples {
            buf.extend_from_slice(&x.to_le_bytes());
        }
        if let Err(e) = self.f.write_all(&buf) {
            let m = e.to_string();
            self.error = Some(m.clone());
            return Err(m);
        }
        self.bytes += buf.len() as u64;
        self.since_patch += buf.len() as u64;
        // About every five seconds of stereo 48 kHz.
        if self.since_patch > 2_000_000 {
            self.since_patch = 0;
            self.patch()?;
        }
        Ok(())
    }

    fn patch(&mut self) -> Result<(), String> {
        match self.patch_inner() {
            Ok(()) => Ok(()),
            Err(e) => {
                if self.error.is_none() {
                    self.error = Some(e.clone());
                }
                Err(e)
            }
        }
    }

    fn patch_inner(&mut self) -> Result<(), String> {
        if self.bytes >= RIFF_LIMIT {
            self.rf64 = true;
        }
        let h = big_header(self.rate, self.ch, Format::Float32, self.bytes, self.rf64);
        self.f.flush().map_err(|e| e.to_string())?;
        let file = self.f.get_mut();
        file.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
        file.write_all(&h).map_err(|e| e.to_string())?;
        file.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Patch the header, flush and sync to disk. A failure remembered from
    /// an earlier write is reported (after one last patch attempt, so what
    /// did reach the file is still a valid, shorter recording).
    pub fn finish(mut self) -> Result<PathBuf, String> {
        let mut err = self.error.take();
        if let Err(e) = self.patch() {
            if err.is_none() {
                err = Some(e);
            }
        }
        if let Err(e) = self.f.flush().map_err(|e| e.to_string()) {
            if err.is_none() {
                err = Some(e);
            }
        }
        if let Err(e) = self.f.get_mut().sync_all().map_err(|e| e.to_string()) {
            if err.is_none() {
                err = Some(e);
            }
        }
        match err {
            Some(e) => Err(e),
            None => Ok(self.path.clone()),
        }
    }

    /// Sound bytes that actually reached the file (never offered-but-lost).
    pub fn bytes_written(&self) -> u64 {
        self.bytes
    }

    /// Whole frames that actually reached the file.
    pub fn frames_written(&self) -> u64 {
        self.bytes / (4 * self.ch.max(1) as u64)
    }

    /// The first failure, if writing has gone wrong.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// True once the header has been upgraded to RF64 (past the RIFF limit).
    pub fn is_rf64(&self) -> bool {
        self.rf64
    }

    pub fn seconds(&self) -> f64 {
        self.bytes as f64 / (4.0 * self.ch as f64 * self.rate as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_every_format() {
        let s: Vec<f32> = (0..200).map(|i| ((i as f32) * 0.05).sin() * 0.8).collect();
        for (fmt, tol) in [(Format::Float32, 1e-7), (Format::Pcm24, 1e-6), (Format::Pcm16, 1e-4)] {
            let b = encode(&s, 44_100, 2, fmt);
            let (i, back) = decode(&b).unwrap();
            assert_eq!((i.rate, i.channels, i.frames), (44_100, 2, 100));
            assert!(s.iter().zip(&back).all(|(a, b)| (a - b).abs() < tol), "{fmt:?}");
        }
    }

    #[test]
    fn streaming_writer_leaves_a_valid_file() {
        let p = std::env::temp_dir().join(format!("etcher-wav-{}.wav", std::process::id()));
        let mut w = Writer::create(p.clone(), 48_000, 2).unwrap();
        w.write(&[0.5, -0.5, 0.25, -0.25]).unwrap();
        let p = w.finish().unwrap();
        let b = std::fs::read(&p).unwrap();
        let (i, s) = decode(&b).unwrap();
        assert_eq!(i.frames, 2);
        assert_eq!(s, vec![0.5, -0.5, 0.25, -0.25]);
        assert_eq!(info_file(&p).unwrap().frames, 2);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn rf64_header_carries_64_bit_sizes() {
        let data = u32::MAX as u64 + 12_345;
        let h = big_header(48_000, 2, Format::Float32, data, true);
        assert_eq!(&h[0..4], &b"RF64"[..]);
        assert_eq!(&h[4..8], &u32::MAX.to_le_bytes()[..]);
        assert_eq!(&h[12..16], &b"ds64"[..]);
        let u64_at = |i: usize| u64::from_le_bytes(h[i..i + 8].try_into().unwrap());
        assert_eq!(u64_at(20), 72 + data, "ds64 riff size");
        assert_eq!(u64_at(28), data, "ds64 sound size");
        assert_eq!(u64_at(36), data / 8, "ds64 sample count");
        assert_eq!(&h[44..48], &0u32.to_le_bytes(), "ds64 table length");
        assert_eq!(&h[76..80], &u32::MAX.to_le_bytes(), "sound size placeholder");
        // A file claiming more sound than it holds clamps to what is there.
        let mut b = h;
        b.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        let (i, s) = decode(&b).unwrap();
        assert!(i.rf64);
        assert_eq!(i.frames, 1);
        assert_eq!(s.len(), 2);
    }

    #[test]
    fn writer_upgrades_to_rf64_past_the_limit() {
        let p = std::env::temp_dir().join(format!("etcher-wav-rf64-{}.wav", std::process::id()));
        let mut w = Writer::create(p.clone(), 48_000, 2).unwrap();
        w.write(&[0.5, -0.5, 0.25, -0.25]).unwrap();
        w.patch().unwrap();
        assert!(!w.is_rf64());
        let head = std::fs::read(&p).unwrap();
        assert_eq!(&head[0..4], &b"RIFF"[..]);
        assert_eq!(&head[12..16], &b"JUNK"[..]);
        // Pretend the take has passed 4 GB (no need to write 4 GB of sound:
        // patch only rewrites the header from the byte count).
        w.bytes = RIFF_LIMIT + 8;
        w.patch().unwrap();
        assert!(w.is_rf64());
        let head = std::fs::read(&p).unwrap();
        assert_eq!(&head[0..4], &b"RF64"[..]);
        assert_eq!(&head[12..16], &b"ds64"[..]);
        let claimed = u64::from_le_bytes(head[28..36].try_into().unwrap());
        assert_eq!(claimed, RIFF_LIMIT + 8);
        let p = w.finish().unwrap();
        let b = std::fs::read(&p).unwrap();
        let (i, s) = decode(&b).unwrap();
        assert!(i.rf64);
        assert_eq!(i.frames, 2);
        assert_eq!(s, vec![0.5, -0.5, 0.25, -0.25]);
        assert_eq!(info_file(&p).unwrap().frames, 2);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn first_write_failure_is_sticky_and_reported() {
        let p = std::env::temp_dir().join(format!("etcher-wav-fail-{}.wav", std::process::id()));
        let mut w = Writer::create(p.clone(), 48_000, 2).unwrap();
        w.error = Some("disk full (test)".into());
        let e = w.write(&[1.0, 1.0]).unwrap_err();
        assert!(e.contains("disk full"), "{e}");
        assert_eq!(w.bytes_written(), 0);
        assert_eq!(w.error(), Some("disk full (test)"));
        let e = w.finish().unwrap_err();
        assert!(e.contains("disk full"), "{e}");
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn reads_8bit_and_float64_like_the_editor() {
        // 8-bit unsigned PCM, one channel.
        let mut b = header(48_000, 1, Format::Pcm16, 4);
        b[20..22].copy_from_slice(&1u16.to_le_bytes());
        b[34..36].copy_from_slice(&8u16.to_le_bytes());
        b.extend_from_slice(&[128, 255, 0, 64]);
        let (i, s) = decode(&b).unwrap();
        assert_eq!((i.bits, i.frames), (8, 4));
        assert_eq!(s, vec![0.0, 127.0 / 128.0, -1.0, -0.5]);
        // 64-bit float, one channel.
        let mut b = header(48_000, 1, Format::Pcm16, 8);
        b[20..22].copy_from_slice(&3u16.to_le_bytes());
        b[34..36].copy_from_slice(&64u16.to_le_bytes());
        b.extend_from_slice(&0.5f64.to_le_bytes());
        let (i, s) = decode(&b).unwrap();
        assert_eq!((i.bits, i.frames, i.float), (64, 1, true));
        assert_eq!(s, vec![0.5]);
    }

    #[test]
    fn resample_keeps_level_and_length() {
        let dc = vec![0.25f32; 4800];
        let out = resample(&dc, 48_000, 44_100, 1).unwrap();
        assert_eq!(out.len(), 4410);
        assert!(out.iter().all(|x| (x - 0.25).abs() < 1e-3), "steady level stays steady");
        let s: Vec<f32> = (0..4800).map(|i| (((i as f32) * 2.0 * std::f32::consts::PI * 1000.0 / 48_000.0).sin() * 0.5)).collect();
        let out = resample(&s, 48_000, 44_100, 1).unwrap();
        assert_eq!(out.len(), 4410);
        let mid = &out[1000..3000];
        let rms = (mid.iter().map(|x| x * x).sum::<f32>() / mid.len() as f32).sqrt();
        assert!((rms - 0.5 / std::f32::consts::SQRT_2).abs() < 0.02, "sine level preserved, rms {rms}");
        assert_eq!(resample(&s, 48_000, 48_000, 1).unwrap(), s);
        assert!(resample(&[0.0], 48_000, 44_100, 2).is_err());
    }

    #[test]
    fn integer_round_trip_is_exact_at_both_polarities() {
        let s = [0.0f32, 0.5, -0.5, 1.0, -1.0, 0.25, -0.25];
        let (_, back) = decode(&encode(&s, 48_000, 1, Format::Pcm16)).unwrap();
        assert_eq!(back, vec![0.0, 0.5, -0.5, 32767.0 / 32768.0, -1.0, 0.25, -0.25]);
        let (_, back) = decode(&encode(&s, 48_000, 1, Format::Pcm24)).unwrap();
        assert_eq!(back, vec![0.0, 0.5, -0.5, 8_388_607.0 / 8_388_608.0, -1.0, 0.25, -0.25]);
    }

    #[test]
    fn refuses_junk() {
        assert!(decode(b"hello").is_err());
        assert!(decode(b"RIFF\0\0\0\0WAVE").is_err());
    }
}
