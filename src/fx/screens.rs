//! Which devices show the sound, and what they show right now.
//!
//! Chains list a device here when they build it. The meter feed reads the
//! list, so the sound thread never waits for a picture.

use etcher_fx::measure::{Reader, Shot, Tap};
use etcher_fx::modulate::Drive;
use serde::Serialize;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Instant;

struct Entry {
    chain: String,
    step: String,
    tap: Weak<Tap>,
    reader: Arc<Mutex<Reader>>,
}

static LIST: Mutex<Vec<Entry>> = Mutex::new(Vec::new());

#[derive(Serialize)]
pub struct Screen {
    pub chain: String,
    pub step: String,
    #[serde(flatten)]
    pub shot: Shot,
}

/// Add a device, or note its new name if it is already here.
pub fn list(chain: &str, step: &str, tap: &Arc<Tap>) {
    let mut l = LIST.lock().unwrap_or_else(|e| e.into_inner());
    l.retain(|e| e.tap.strong_count() > 0);
    match l.iter_mut().find(|e| e.tap.as_ptr() == Arc::as_ptr(tap)) {
        Some(e) => (e.chain, e.step) = (chain.into(), step.into()),
        None => l.push(Entry { chain: chain.into(), step: step.into(), tap: Arc::downgrade(tap), reader: Default::default() }),
    }
}

/// Every device's picture. Two strips can run one chain; the louder is shown.
pub fn read() -> Vec<Screen> {
    static START: OnceLock<Instant> = OnceLock::new();
    let now = START.get_or_init(Instant::now).elapsed().as_secs_f64();
    let found: Vec<_> = {
        let l = LIST.lock().unwrap_or_else(|e| e.into_inner());
        l.iter().filter_map(|e| Some((e.chain.clone(), e.step.clone(), e.tap.upgrade()?, e.reader.clone()))).collect()
    };
    let mut out: Vec<Screen> = Vec::with_capacity(found.len());
    for (chain, step, tap, reader) in found {
        let shot = reader.lock().unwrap_or_else(|e| e.into_inner()).read(&tap, now).clone();
        match out.iter_mut().find(|s| s.chain == chain && s.step == step) {
            Some(s) if s.shot.db >= shot.db => {}
            Some(s) => s.shot = shot,
            None => out.push(Screen { chain, step, shot }),
        }
    }
    out
}

struct Moving {
    chain: String,
    step: String,
    out: Weak<Drive>,
}

static MOVING: Mutex<Vec<Moving>> = Mutex::new(Vec::new());

/// Where an LFO, Envelope Follower or Shaper stands.
#[derive(Serialize)]
pub struct Move {
    pub chain: String,
    pub step: String,
    pub value: f32,
    pub phase: f32,
}

pub fn list_move(chain: &str, step: &str, out: &Arc<Drive>) {
    let mut l = MOVING.lock().unwrap_or_else(|e| e.into_inner());
    l.retain(|e| e.out.strong_count() > 0);
    match l.iter_mut().find(|e| e.out.as_ptr() == Arc::as_ptr(out)) {
        Some(e) => (e.chain, e.step) = (chain.into(), step.into()),
        None => l.push(Moving { chain: chain.into(), step: step.into(), out: Arc::downgrade(out) }),
    }
}

pub fn moves() -> Vec<Move> {
    let l = MOVING.lock().unwrap_or_else(|e| e.into_inner());
    let mut out: Vec<Move> = Vec::with_capacity(l.len());
    for e in l.iter() {
        let Some(d) = e.out.upgrade() else { continue };
        let (value, phase) = (d.value(), d.phase());
        if !value.is_finite() {
            continue;
        }
        match out.iter_mut().find(|m| m.chain == e.chain && m.step == e.step) {
            Some(m) if m.value >= value => {}
            Some(m) => (m.value, m.phase) = (value, phase),
            None => out.push(Move { chain: e.chain.clone(), step: e.step.clone(), value, phase }),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fx::effects::make;

    #[test]
    fn the_louder_of_two_strips_shows_and_a_gone_device_leaves() {
        let mut two: Vec<_> = [0.1f32, 0.8].iter().map(|v| {
            let mut fx = make("spectrum", 48_000.0, 2).unwrap();
            let tap = fx.tap().unwrap();
            let mut buf: Vec<f32> = (0..8192).flat_map(|i| [v * (i as f32 * 0.13).sin(); 2]).collect();
            fx.process(&mut buf);
            // Listed last: another test may read the shared list at any moment.
            list("screens-test", "s1", &tap);
            fx
        }).collect();
        let mine = || read().into_iter().filter(|s| s.chain == "screens-test").collect::<Vec<_>>();
        let seen = mine();
        assert_eq!(seen.len(), 1);
        assert!((seen[0].shot.db - 20.0 * 0.8f32.log10()).abs() < 0.2, "{}", seen[0].shot.db);
        two.clear();
        assert!(mine().is_empty());
    }

    #[test]
    fn eq_eight_shows_the_sound_after_its_bands() {
        let k = crate::fx::catalogue::find("eq8").unwrap();
        let mut fx = make("eq8", 48_000.0, 2).unwrap();
        let set: Vec<f32> = k.params.iter().map(|p| match p.id { "b1on" => 1.0, "b1type" => 3.0, "b1freq" => 1000.0, "b1gain" => 12.0, "b1q" => 1.0, id if id.ends_with("on") => 0.0, _ => p.def }).collect();
        fx.set(&set);
        let tap = fx.tap().unwrap();
        let mut buf: Vec<f32> = (0..24_000).flat_map(|i| [0.1 * (i as f32 * std::f32::consts::TAU / 48.0).sin(); 2]).collect();
        buf.chunks_mut(512).for_each(|b| fx.process(b));
        list("screens-eq", "s1", &tap);
        let shot = read().into_iter().find(|s| s.chain == "screens-eq").unwrap().shot;
        assert!((shot.hz - 1000.0).abs() < 2.0 && (shot.db + 8.0).abs() < 0.3, "{} Hz, {} dB", shot.hz, shot.db);
    }
}
