//! Auto Shift measured on known notes.

use etcher_fx::{find, make, Effect};

const RATE: f32 = 48_000.0;

fn fx(set: &[(&str, f32)]) -> Box<dyn Effect> {
    let mut e = make("auto-shift", RATE, 2).unwrap();
    e.set(&find("auto-shift").unwrap().with(set));
    e
}

/// A buzzy voice: 12 harmonics, falling.
fn voice(hz: f64, secs: f32) -> Vec<f32> {
    (0..(secs * RATE) as usize)
        .flat_map(|i| {
            let t = std::f64::consts::TAU * hz * i as f64 / RATE as f64;
            let v = (1..=12).map(|k| (t * k as f64).sin() / k as f64).sum::<f64>() as f32 * 0.25;
            [v, v]
        })
        .collect()
}

fn run(e: &mut dyn Effect, mut buf: Vec<f32>) -> Vec<f32> {
    buf.chunks_mut(512).for_each(|b| e.process(b));
    buf.iter().step_by(2).copied().collect()
}

/// Exact frequency near `guess`, from how fast its phase turns.
fn hz(x: &[f32], guess: f64) -> f64 {
    let n = 12_000;
    let phase = |from: usize| {
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for i in 0..n {
            let w = 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n as f64).cos();
            let a = std::f64::consts::TAU * guess * (from + i) as f64 / RATE as f64;
            re += w * x[from + i] as f64 * a.cos();
            im -= w * x[from + i] as f64 * a.sin();
        }
        im.atan2(re)
    };
    let (start, gap) = (x.len() - n - 4800, 2400);
    let mut turn = phase(start + gap) - phase(start);
    turn -= (turn / std::f64::consts::TAU).round() * std::f64::consts::TAU;
    guess + turn / std::f64::consts::TAU * RATE as f64 / gap as f64
}

fn cents(a: f64, b: f64) -> f64 {
    1200.0 * (a / b).log2()
}

#[test]
fn a_flat_note_lands_on_the_scale() {
    for note in [110.0f64, 220.0, 440.0] {
        let flat = note * 2f64.powf(-30.0 / 1200.0);
        let out = run(fx(&[("smooth", 0.0)]).as_mut(), voice(flat, 2.0));
        let off = cents(hz(&out, note), note);
        assert!(off.abs() < 3.0, "{note} Hz came out {off} cents off");
    }
}

#[test]
fn the_key_picks_the_note() {
    // A# is not in C major, and this one leans towards B.
    let out = run(fx(&[("smooth", 0.0), ("scale", 1.0)]).as_mut(), voice(236.0, 2.0));
    let off = cents(hz(&out, 246.942), 246.942);
    assert!(off.abs() < 3.0, "{off} cents off B");
}

#[test]
fn pitch_moves_by_the_amount_asked() {
    for st in [-12.0f32, -5.0, 4.0, 7.0] {
        let out = run(fx(&[("correct", 0.0), ("shift", st)]).as_mut(), voice(200.0, 2.0));
        let want = 200.0 * 2f64.powf(st as f64 / 12.0);
        let off = cents(hz(&out, want), want);
        assert!(off.abs() < 3.0, "{st}: {off} cents off");
    }
}

#[test]
fn doing_nothing_is_only_a_delay() {
    let mut e = fx(&[("correct", 0.0)]);
    let late = e.latency_samples() as usize;
    let dry = voice(170.0, 1.0);
    let out = run(e.as_mut(), dry.clone());
    let worst = (12_000..48_000).map(|i| (out[i] - dry[(i - late) * 2]).abs()).fold(0.0, f32::max);
    assert!(worst < 1e-3, "off by {worst} at {late} samples");
}
