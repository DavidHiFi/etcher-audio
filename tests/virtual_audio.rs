//! Run inside the test PC with the driver installed and the proof session running.
use std::f32::consts::TAU;
use std::time::{Duration, Instant};

use etcher::wasapi::{self, Flow};
use windows::Win32::Media::Audio::{
    IAudioCaptureClient, IAudioClient, IMMDevice, AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_SILENT,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
};
use windows::Win32::System::Com::{CoTaskMemFree, CLSCTX_ALL};

const RATE: usize = 48_000;
const HZ: f32 = 997.0;
const BURSTS: usize = 5;
const BURST_PERIOD: usize = RATE * 3 / 10;
const BURST_LEN: usize = RATE / 10;
const STEADY: usize = BURSTS * BURST_PERIOD + RATE / 2;

struct Recorder {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    samples: Vec<f32>,
    starts: Vec<u64>,
    sounding: bool,
    /// Where Windows said this reader fell behind and lost sound.
    breaks: Vec<usize>,
}

impl Recorder {
    fn start(dev: &IMMDevice, loopback: bool) -> windows::core::Result<Self> {
        unsafe {
            let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
            let fmt = client.GetMixFormat()?;
            let layout = ((*fmt).nChannels, (*fmt).nSamplesPerSec, (*fmt).wBitsPerSample);
            let flags = if loopback { AUDCLNT_STREAMFLAGS_LOOPBACK } else { 0 };
            let initialized = client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 800_000, 0, fmt, None);
            CoTaskMemFree(Some(fmt.cast()));
            initialized?;
            assert_eq!(layout, (2, RATE as u32, 32));
            let capture = client.GetService()?;
            client.Start()?;
            Ok(Self { client, capture, samples: Vec::new(), starts: Vec::new(), sounding: false, breaks: Vec::new() })
        }
    }

    fn drain(&mut self) -> windows::core::Result<()> {
        unsafe {
            while self.capture.GetNextPacketSize()? > 0 {
                let (mut ptr, mut frames, mut flags, mut time) = (std::ptr::null_mut(), 0, 0, 0);
                self.capture.GetBuffer(&mut ptr, &mut frames, &mut flags, None, Some(&mut time))?;
                if flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0 {
                    self.breaks.push(self.samples.len());
                }
                let silent = ptr.is_null() || flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                for i in 0..frames as usize {
                    let value = if silent { 0.0 } else { *ptr.cast::<f32>().add(i * 2) };
                    if value.abs() >= 0.025 && !self.sounding {
                        self.starts.push(time + (i as u64 * 10_000_000 / RATE as u64));
                        self.sounding = true;
                    }
                    self.samples.push(value);
                }
                // Mark a new burst only after 30 ms of quiet, not at each zero crossing.
                if self.samples.len() >= 1440 && self.samples[self.samples.len() - 1440..].iter().all(|s| s.abs() < 0.025) {
                    self.sounding = false;
                }
                self.capture.ReleaseBuffer(frames)?;
            }
        }
        Ok(())
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        unsafe { let _ = self.client.Stop(); }
    }
}

fn steady_start(samples: &[f32]) -> usize {
    let mut first = 0;
    let mut run = 0;
    for (i, chunk) in samples.chunks_exact(RATE / 100).enumerate() {
        if chunk.iter().any(|s| s.abs() > 0.08) {
            run += 1;
            if run >= 20 && first == 0 {
                first = (i + 1 - run) * (RATE / 100);
            }
        } else {
            run = 0;
        }
    }
    first
}

#[test]
#[ignore = "requires a test PC with the virtual audio driver and proof session"]
fn routes_a_tone_through_etcher() {
    wasapi::init_com();
    let (_, output) = wasapi::find_device("Proof playback", Flow::Render).unwrap();
    let (_, input) = wasapi::find_device("Proof recording", Flow::Capture).unwrap();
    let (_, feed) = wasapi::find_device("Proof recording Feed", Flow::Render).unwrap();
    let mut before = Recorder::start(&output, true).unwrap();
    let mut after = Recorder::start(&input, false).unwrap();
    let mut feed_render = Recorder::start(&feed, true).unwrap();
    let play = wasapi::open_render(&output).unwrap();
    assert_eq!((play.channels, play.rate), (2, RATE as u32));

    let seconds = std::env::var("ETCHER_PROOF_SECONDS").ok().and_then(|x| x.parse::<usize>().ok()).unwrap_or(30).clamp(5, 600);
    let steady_frames = RATE * seconds;
    let end = STEADY + steady_frames;
    let until = Instant::now() + Duration::from_secs(seconds as u64 + 6);
    let mut at = 0;
    let mut block = Vec::new();
    while Instant::now() < until && at < end + RATE {
        let n = (play.space().unwrap() as usize).min(end + RATE - at);
        block.clear();
        for frame in at..at + n {
            let active = (frame < BURSTS * BURST_PERIOD && frame % BURST_PERIOD < BURST_LEN)
                || (STEADY..end).contains(&frame);
            let v = if active { 0.2 * (TAU * HZ * (frame % RATE) as f32 / RATE as f32).sin() } else { 0.0 };
            block.extend_from_slice(&[v, v]);
        }
        at += play.write(&block).unwrap();
        before.drain().unwrap();
        after.drain().unwrap();
        feed_render.drain().unwrap();
        std::thread::sleep(Duration::from_millis(1));
    }
    let proof_audio = etcher::wav::encode(
        &after.samples,
        RATE as u32,
        1,
        etcher::wav::Format::Pcm16,
    );
    std::fs::write("out/tone-recorded.wav", proof_audio).unwrap();
    let feed_audio = etcher::wav::encode(
        &feed_render.samples,
        RATE as u32,
        1,
        etcher::wav::Format::Pcm16,
    );
    std::fs::write("out/tone-feed-render.wav", feed_audio).unwrap();
    assert_eq!(at, end + RATE, "the player reached the end");
    assert!(after.samples.len() >= steady_frames, "the recording reached the end");
    println!("reference markers (s): {:?}; routed markers (s): {:?}", before.starts.iter().map(|t| *t as f64 / 10_000_000.0).collect::<Vec<_>>(), after.starts.iter().map(|t| *t as f64 / 10_000_000.0).collect::<Vec<_>>());
    let delays: Vec<f64> = after.starts.iter().zip(&before.starts)
        .map(|(a, b)| (*a as i64 - *b as i64) as f64 / 10_000.0)
        .collect();
    // Find the final sustained tone independently of the capture packet boundaries.
    let last_run = steady_start(&after.samples);
    assert!(last_run > 0, "no long tone reached Input 1");
    let start = last_run + RATE / 4;
    let data = &after.samples[start..start + steady_frames - RATE / 2];
    let feed_start = steady_start(&feed_render.samples);
    assert!(feed_start > 0, "no long tone reached the feed render endpoint");
    let feed_data = &feed_render.samples[feed_start + RATE / 4..feed_start + steady_frames - RATE / 2];
    let short_at: Vec<f64> = data.chunks_exact(RATE / 100).enumerate()
        .filter(|(_, chunk)| chunk.iter().filter(|s| s.abs() > 0.025).count() < 330)
        .map(|(i, _)| (start + i * RATE / 100) as f64 / RATE as f64)
        .collect();
    let short_windows = short_at.len();
    let feed_short: Vec<f64> = feed_data.chunks_exact(RATE / 100).enumerate()
        .filter(|(_, chunk)| chunk.iter().filter(|s| s.abs() > 0.025).count() < 330)
        .map(|(i, _)| (feed_start + RATE / 4 + i * RATE / 100) as f64 / RATE as f64)
        .collect();
    // The same check on the sound before Etcher shows whether a gap was already in what the test played.
    let before_short: Vec<f64> = before.samples.get(start..start + steady_frames - RATE / 2).unwrap_or(&[])
        .chunks_exact(RATE / 100).enumerate()
        .filter(|(_, chunk)| chunk.iter().filter(|s| s.abs() > 0.025).count() < 330)
        .map(|(i, _)| (start + i * RATE / 100) as f64 / RATE as f64)
        .collect();
    let secs = |v: &[usize]| v.iter().map(|&n| n as f64 / RATE as f64).collect::<Vec<_>>();
    println!("gaps before the feed driver at {feed_short:.2?} s, after Etcher at {short_at:.2?} s, before Etcher at {before_short:.2?} s; reader fell behind: before {:.2?} s, after {:.2?} s",
        secs(&before.breaks), secs(&after.breaks));
    let rms = (data.iter().map(|s| (s * s) as f64).sum::<f64>() / data.len() as f64).sqrt();
    let hz = data.windows(2).filter(|p| p[0] <= 0.0 && p[1] > 0.0).count() as f64 * RATE as f64 / data.len() as f64;
    println!("routed tone: {hz:.2} Hz, {rms:.4} RMS, delays in ms {delays:?}, dropouts in {seconds}s: {short_windows} short 10 ms windows");
    assert_eq!(before.starts.len(), BURSTS + 1, "reference marker count");
    assert_eq!(after.starts.len(), BURSTS + 1, "routed marker count");
    assert_eq!(feed_render.starts.len(), BURSTS + 1, "feed render marker count");
    assert!((hz - f64::from(HZ)).abs() < 2.0, "tone frequency");
    assert!((0.055..0.085).contains(&rms), "the 6 dB cut ran in the mixer");
    assert!(delays.iter().all(|&ms| (0.0..150.0).contains(&ms)), "delay on every marker");
    assert_eq!(short_windows, 0, "dropout windows");
}
