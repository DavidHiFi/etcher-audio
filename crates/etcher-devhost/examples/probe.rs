//! Checks a running device host the way programs and the engine use it. Never run it on a PC in use.
//!
//! - `probe measure <playback id> <recording id> [seconds] [engine drift in ppm] [engine block]`: plays numbered
//!   24-bit samples into one device, carries them ring to ring as the engine would, records them from the other
//!   and checks every one. A block of 0 leaves the carrying to a real engine that is running.
//! - `probe play [seconds]`: a quiet tone on whatever output Windows gives this program, opened anew each second.
//! - `probe record [seconds] [recording id]`: the level of that device, or of whatever input Windows gives this
//!   program, opened anew each second.
//! - `probe meter <playback id>` / `probe feed <recording id> [seconds]`: the engine's side of one device.
//! - `probe defaults`: Windows' default devices.

use etcher_devhost::{endpoints, http, ring, win};
use serde_json::json;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::HSTRING;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::CLSCTX_ALL;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

type Fallible<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const CODES: u64 = 1 << 18;

/// Sample `n` as a 24-bit number at -18 dB: its number in the upper bits, and two more to check the lowest ones.
fn numbered(n: u64, right: bool) -> i32 {
    let scramble = if right { 0x1_35c1 } else { 0x2_9e4d };
    let low = 2 + (n / 3 + right as u64) % 4;
    ((((n * scramble) % CODES) << 3 | low) as i32) - (1 << 20)
}

fn number_of(left: i32) -> u64 {
    // the inverse of the odd left scramble modulo CODES, by Newton's method
    let inverse = (0..5).fold(1u64, |x, _| x.wrapping_mul(2u64.wrapping_sub(0x2_9e4d_u64.wrapping_mul(x)))) % CODES;
    (((left + (1 << 20)) as u64 >> 3) % CODES * inverse) % CODES
}

fn as_int(s: f32) -> i32 {
    (s * 8_388_608.0).round() as i32
}

#[derive(Default)]
struct Check {
    exact: u64,
    /// The right number, but not to the last bit.
    near: u64,
    silent: u64,
    wrong: u64,
    /// Second and frames of every place where the numbers do not follow on.
    jumps: Vec<(f64, i64)>,
    last: Option<u64>,
    seen: u64,
}

impl Check {
    /// Returns the sample's number.
    fn add(&mut self, left: f32, right: f32) -> Option<u64> {
        self.seen += 1;
        let (l, r) = (as_int(left), as_int(right));
        if l == 0 && r == 0 {
            self.silent += self.last.is_some() as u64;
            return None;
        }
        let n = number_of(l);
        // the low bits need the real number, not the wrapped one; three codes' worth of candidates cover it
        let candidates = [n, n + CODES, n + 2 * CODES];
        let exact = candidates.iter().any(|&n| {
            (numbered(n, false), numbered(n, true)) == (l, r)
                && (left, right) == (l as f32 / 8_388_608.0, r as f32 / 8_388_608.0)
        });
        let near = candidates.iter().any(|&n| (numbered(n, false) - l).abs() <= 2 && (numbered(n, true) - r).abs() <= 2);
        match (exact, near) {
            (true, _) => self.exact += 1,
            (_, true) => self.near += 1,
            _ => {
                self.wrong += 1;
                return None;
            }
        }
        if let Some(last) = self.last {
            let step = (n + CODES - last) % CODES;
            if step != 1 {
                let step = if step > CODES / 2 { step as i64 - CODES as i64 } else { step as i64 };
                self.jumps.push((self.seen as f64 / 48_000.0, step - 1));
            }
        }
        self.last = Some(n);
        Some(n)
    }

    fn report(&self) -> serde_json::Value {
        json!({
            "samples": self.seen, "bit_exact": self.exact, "within_2_steps": self.near, "wrong": self.wrong,
            "silent_after_start": self.silent, "jumps": self.jumps.len(),
            "first_jumps_second_and_frames": &self.jumps[..self.jumps.len().min(20)],
        })
    }
}

/// When each block of numbers was handed to Windows.
#[derive(Default)]
struct Sent(Mutex<VecDeque<(u64, u64, Instant)>>);

impl Sent {
    fn delay_ms(&self, n: u64, now: Instant) -> Option<f64> {
        let sent = self.0.lock().unwrap();
        let block = sent.iter().rev().find(|(start, len, _)| (n + CODES - start % CODES) % CODES < *len)?;
        Some((now - block.2).as_secs_f64() * 1000.0)
    }
}

fn spread(mut delays: Vec<f64>) -> serde_json::Value {
    if delays.is_empty() {
        return json!(null);
    }
    delays.sort_by(f64::total_cmp);
    let at = |p: f64| (delays[((delays.len() - 1) as f64 * p) as usize] * 100.0).round() / 100.0;
    let mean = delays.iter().sum::<f64>() / delays.len() as f64;
    json!({ "min": at(0.0), "mean": (mean * 100.0).round() / 100.0, "median": at(0.5), "p99": at(0.99), "max": at(1.0) })
}

struct Stream {
    client: IAudioClient,
    ready: windows::Win32::Foundation::HANDLE,
    channels: usize,
    rate: u32,
}

// each stream is used by one thread at a time
unsafe impl Send for Stream {}

fn open(flow: EDataFlow, endpoint: Option<&str>) -> Fallible<Stream> {
    unsafe {
        let all = endpoints::enumerator()?;
        let device = match endpoint {
            Some(id) => all.GetDevice(&HSTRING::from(id))?,
            None => all.GetDefaultAudioEndpoint(flow, eMultimedia)?,
        };
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        let format = client.GetMixFormat()?;
        let (channels, rate, bits) = ((*format).nChannels as usize, (*format).nSamplesPerSec, (*format).wBitsPerSample);
        if bits != 32 {
            return Err("the mix format is not float32".into());
        }
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, 200_000, 0, format, None)?;
        let ready = CreateEventW(None, false, false, None)?;
        client.SetEventHandle(ready)?;
        Ok(Stream { client, ready, channels, rate })
    }
}

/// Plays what `fill` gives until `stop`. `fill` gets the frame number, the channels and the block.
fn play(s: &Stream, stop: &AtomicBool, mut fill: impl FnMut(u64, usize, &mut [f32])) -> Fallible<()> {
    unsafe {
        win::audio_thread();
        let out: IAudioRenderClient = s.client.GetService()?;
        let (size, mut frame) = (s.client.GetBufferSize()?, 0);
        s.client.Start()?;
        while !stop.load(Relaxed) {
            WaitForSingleObject(s.ready, 200);
            let free = size - s.client.GetCurrentPadding()?;
            if free > 0 {
                let block = std::slice::from_raw_parts_mut(out.GetBuffer(free)? as *mut f32, free as usize * s.channels);
                fill(frame, s.channels, block);
                out.ReleaseBuffer(free, 0)?;
                frame += free as u64;
            }
        }
        s.client.Stop()?;
        Ok(())
    }
}

/// Hands every recorded block to `take`, with whether Windows marked a break before it.
fn record(s: &Stream, length: Duration, mut take: impl FnMut(&[f32], bool)) -> Fallible<()> {
    unsafe {
        win::audio_thread();
        let input: IAudioCaptureClient = s.client.GetService()?;
        let end = Instant::now() + length;
        s.client.Start()?;
        while Instant::now() < end {
            WaitForSingleObject(s.ready, 200);
            while input.GetNextPacketSize()? > 0 {
                let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
                input.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                take(std::slice::from_raw_parts(data as *const f32, frames as usize * s.channels), flags & 1 != 0);
                input.ReleaseBuffer(frames)?;
            }
        }
        s.client.Stop()?;
        Ok(())
    }
}

fn state() -> Fallible<serde_json::Value> {
    Ok(http::call(http::PORT, "GET", "/state", &json!({}))?.1)
}

fn device(id: &str) -> Fallible<serde_json::Value> {
    let state = state()?;
    let found = state["devices"].as_array().and_then(|all| all.iter().find(|d| d["id"] == id)).cloned();
    Ok(found.ok_or("there is no such device")?)
}

fn endpoint(id: &str) -> Fallible<String> {
    match device(id)?["endpoint_id"].as_str() {
        Some(endpoint) if !endpoint.is_empty() => Ok(endpoint.into()),
        _ => Err(format!("{id} is not in Windows").into()),
    }
}

fn measure(from: &str, to: &str, seconds: u64, ppm: f64, block: usize) -> Fallible<()> {
    let (output, input) = (open(eRender, Some(&endpoint(from)?))?, open(eCapture, Some(&endpoint(to)?))?);
    assert_eq!((output.rate, input.rate, input.channels), (48_000, 48_000, 2));
    let (sent, stop) = (Arc::new(Sent::default()), Arc::new(AtomicBool::new(false)));

    // the engine: one steady clock of its own, a block from one ring to the other
    let engine = if block == 0 {
        None
    } else {
        let (mut reader, mut writer) = (ring::open_reader(from)?, ring::open_writer(to)?);
        let (sent, stop) = (sent.clone(), stop.clone());
        Some(std::thread::spawn(move || {
            win::audio_thread();
            let (mut samples, mut check, mut delays) = (vec![0.0; block * 2], Check::default(), vec![]);
            let (start, period) = (Instant::now(), block as f64 / 48_000.0 / (1.0 + ppm * 1e-6));
            let mut turn = 0u64;
            while !stop.load(Relaxed) {
                turn += 1;
                std::thread::sleep((start + Duration::from_secs_f64(turn as f64 * period)).saturating_duration_since(Instant::now()));
                reader.read(&mut samples);
                let now = Instant::now();
                writer.write(&samples);
                for (i, s) in samples.chunks(2).enumerate() {
                    let n = check.add(s[0], s[1]);
                    if i == 0 && turn % 8 == 0 {
                        delays.extend(n.and_then(|n| sent.delay_ms(n, now)));
                    }
                }
            }
            (check, delays)
        }))
    };
    let player = {
        let (sent, stop) = (sent.clone(), stop.clone());
        std::thread::spawn(move || {
            win::init_com();
            let output = output;
            play(&output, &stop, |frame, channels, out| {
                let frames = out.len() / channels;
                for (i, f) in out.chunks_mut(channels).enumerate() {
                    f.fill(0.0);
                    f[0] = numbered(frame + i as u64, false) as f32 / 8_388_608.0;
                    f[1] = numbered(frame + i as u64, true) as f32 / 8_388_608.0;
                }
                let mut sent = sent.0.lock().unwrap();
                sent.push_back((frame, frames as u64, Instant::now()));
                if sent.len() > 100 {
                    sent.pop_front();
                }
            })
        })
    };

    let (mut check, mut delays, mut breaks) = (Check::default(), vec![], 0);
    record(&input, Duration::from_secs(seconds), |samples, broken| {
        let now = Instant::now();
        breaks += (broken && check.last.is_some()) as u32;
        for (i, s) in samples.chunks(2).enumerate() {
            let n = check.add(s[0], s[1]);
            if i == 0 {
                delays.extend(n.and_then(|n| sent.delay_ms(n, now)));
            }
        }
    })?;
    let (from, to) = (device(from)?, device(to)?);
    stop.store(true, Relaxed);
    player.join().map_err(|_| "the player failed")??;
    let (heard, heard_delays) = match engine {
        Some(engine) => engine.join().map_err(|_| "the engine failed")?,
        None => Default::default(),
    };
    let side = |d: &serde_json::Value| {
        json!({ "underruns": d["underruns"], "overruns": d["overruns"], "dropped": d["dropped_frames"], "margin_ms": d["margin_ms"], "clock_ppm": d["clock_ppm"] })
    };
    println!("{:#}", json!({
        "seconds": seconds, "engine_drift_ppm": ppm, "engine_block": block,
        "engine_heard": heard.report(), "engine_delay_ms": spread(heard_delays),
        "program_recorded": check.report(), "round_trip_delay_ms": spread(delays), "windows_breaks": breaks,
        "playback_ring": side(&from), "recording_ring": side(&to),
    }));
    Ok(())
}

fn peak(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0, |most, s| most.max(s.abs()))
}

fn tone(frame: u64) -> f32 {
    ((frame % 48_000) as f64 * 440.0 * std::f64::consts::TAU / 48_000.0).sin() as f32 * 0.1
}

fn main() -> Fallible<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let number = |at: usize, usual: f64| args.get(at).and_then(|a| a.parse::<f64>().ok()).unwrap_or(usual);
    win::init_com();
    win::stay_awake();
    match args[..] {
        ["measure", from, to, ..] => measure(from, to, number(3, 60.0) as u64, number(4, 0.0), number(5, 480.0) as usize)?,
        ["play", ..] => {
            for _ in 0..number(1, 10.0) as u64 {
                let stream = open(eRender, None)?;
                let stop = AtomicBool::new(false);
                std::thread::scope(|threads| {
                    threads.spawn(|| {
                        std::thread::sleep(Duration::from_secs(1));
                        stop.store(true, Relaxed);
                    });
                    play(&stream, &stop, |frame, channels, out| {
                        out.chunks_mut(channels).enumerate().for_each(|(i, f)| f.fill(tone(frame + i as u64)))
                    })
                })?;
            }
        }
        ["record", ..] => {
            let from = args.get(2).map(|id| endpoint(id)).transpose()?;
            for _ in 0..number(1, 10.0) as u64 {
                let mut most = 0.0f32;
                record(&open(eCapture, from.as_deref())?, Duration::from_secs(1), |samples, _| most = most.max(peak(samples)))?;
                println!("{most:.4}");
            }
        }
        ["meter", id] => {
            let (mut reader, mut samples, mut most) = (ring::open_reader(id)?, vec![0.0; 960], 0.0f32);
            for _ in 0..300 {
                std::thread::sleep(Duration::from_millis(10));
                reader.read(&mut samples);
                most = most.max(peak(&samples));
            }
            println!("{most:.4}");
        }
        ["feed", id, ..] => {
            let (mut writer, start, mut frame) = (ring::open_writer(id)?, Instant::now(), 0u64);
            while start.elapsed().as_secs_f64() < number(2, 5.0) {
                std::thread::sleep(Duration::from_millis(5));
                let due = (start.elapsed().as_secs_f64() * 48_000.0) as u64;
                let block: Vec<f32> = (frame..due).flat_map(|n| [tone(n); 2]).collect();
                writer.write(&block);
                frame = due;
            }
        }
        ["defaults"] => println!("{:#?}", endpoints::Defaults::now()?),
        _ => return Err("see the top of examples/probe.rs".into()),
    }
    Ok(())
}
