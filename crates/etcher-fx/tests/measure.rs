//! Spectrum and Tuner measured against known tones.

use etcher_fx::measure::{hz_at, x_of, Reader, Shot, FLOOR, POINTS};
use etcher_fx::{find, make};

fn show(kind: &str, set: &[(&str, f32)], rate: f32, wave: impl Fn(f64) -> [f32; 2]) -> Shot {
    let mut e = make(kind, rate, 2).unwrap();
    e.set(&find(kind).unwrap().with(set));
    let sent: Vec<f32> = (0..20_000).flat_map(|i| wave(i as f64 / rate as f64)).collect();
    let mut buf = sent.clone();
    buf.chunks_mut(512).for_each(|b| e.process(b));
    assert_eq!(buf, sent, "{kind} must not touch the sound");
    Reader::default().read(&e.tap().unwrap(), 0.0).clone()
}

fn sine(hz: f64, level: f64) -> impl Fn(f64) -> [f32; 2] {
    move |t| [(level * (std::f64::consts::TAU * hz * t).sin()) as f32; 2]
}

fn cents(a: f32, b: f64) -> f64 {
    1200.0 * (a as f64 / b).log2()
}

#[test]
fn spectrum_puts_a_tone_at_the_right_pitch_and_level() {
    for block in 0..5 {
        for (hz, level) in [(1000.0, 1.0), (437.3, 0.1), (9871.0, 0.5)] {
            let s = show("spectrum", &[("block", block as f32)], 48_000.0, sine(hz, level));
            let want = 20.0 * level.log10() as f32;
            assert!((s.db - want).abs() < 0.1, "block {block}, {hz} Hz: {} dB, not {want}", s.db);
            assert!((s.hz as f64 / hz - 1.0).abs() < 0.01, "block {block}: {} Hz, not {hz}", s.hz);
            let i = (0..POINTS).max_by(|a, b| s.curve[*a].total_cmp(&s.curve[*b])).unwrap();
            let there = x_of(0, hz as f32) * (POINTS - 1) as f32;
            if block >= 2 {
                assert!((i as f32 - there).abs() <= 1.0, "drawn at point {i}, not {there}");
                assert!((s.curve[i] - want).abs() < 0.6, "drawn at {} dB, not {want}", s.curve[i]);
            }
        }
    }
}

#[test]
fn spectrum_hears_each_side_alone() {
    let wave = |t: f64| [sine(500.0, 0.5)(t)[0], sine(4000.0, 0.5)(t)[0]];
    for (side, hz) in [(1.0, 500.0), (2.0, 4000.0)] {
        let s = show("spectrum", &[("side", side)], 48_000.0, wave);
        assert!((s.hz - hz).abs() < 5.0, "{}", s.hz);
        let other = s.curve[(x_of(0, 4500.0 - hz) * (POINTS - 1) as f32) as usize];
        assert!(other < -80.0, "the other side leaks in at {other} dB");
    }
}

#[test]
fn spectrum_goes_quiet_when_the_sound_stops() {
    let mut e = make("spectrum", 48_000.0, 2).unwrap();
    e.process(&mut (0..16_384).flat_map(|i| sine(1000.0, 1.0)(i as f64 / 48_000.0)).collect::<Vec<_>>());
    let (tap, mut r) = (e.tap().unwrap(), Reader::default());
    assert!(r.read(&tap, 0.0).db > -1.0);
    let s = (1..200).fold(Shot::default(), |_, i| r.read(&tap, i as f64 * 0.033).clone());
    assert_eq!((s.hz, s.db), (0.0, FLOOR));
    assert!(s.curve.iter().all(|v| *v < -100.0));
}

#[test]
fn the_two_ends_of_the_scale_agree() {
    for scale in 0..3 {
        for x in [0.0, 0.3, 1.0] {
            assert!((x_of(scale, hz_at(scale, x)) - x).abs() < 1e-4);
        }
    }
}

#[test]
fn tuner_is_within_half_a_cent() {
    for rate in [44_100.0, 48_000.0, 96_000.0] {
        for hz in [41.2, 55.0, 82.41, 110.0, 146.83, 196.0, 246.94, 329.63, 440.0, 443.1, 659.3, 1000.0] {
            // A plain tone, and one shaped like a string with a weak first tone.
            let string = move |t: f64| {
                let v: f64 = [0.2, 0.5, 0.4, 0.3, 0.1].iter().enumerate().map(|(i, a)| a * (std::f64::consts::TAU * hz * (i + 1) as f64 * t + i as f64).sin()).sum();
                [0.5 * v as f32; 2]
            };
            for (name, s) in [("tone", show("tuner", &[], rate, sine(hz, 0.3))), ("string", show("tuner", &[], rate, string))] {
                let off = cents(s.hz, hz);
                assert!(off.abs() < 0.5, "{name} at {hz} Hz, rate {rate}: heard {} Hz, {off:.2} cents out", s.hz);
            }
        }
    }
}

#[test]
fn tuner_says_nothing_for_silence_and_noise() {
    assert_eq!(show("tuner", &[], 48_000.0, |_| [0.0; 2]).hz, 0.0);
    let hiss = show("tuner", &[], 48_000.0, |t| {
        let x = ((t * 48_000.0).round() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        [((x ^ (x >> 31)).wrapping_mul(0xbf58_476d_1ce4_e5b9) >> 40) as f32 / (1u32 << 24) as f32 - 0.5; 2]
    });
    assert_eq!(hiss.hz, 0.0, "heard a note in noise");
}

#[test]
fn silent_tuner_still_hears_the_note() {
    let mut e = make("tuner", 48_000.0, 2).unwrap();
    e.set(&find("tuner").unwrap().with(&[("mute", 1.0)]));
    let mut buf: Vec<f32> = (0..16_384).flat_map(|i| sine(220.0, 0.5)(i as f64 / 48_000.0)).collect();
    e.process(&mut buf);
    assert!(buf[2000..].iter().all(|v| *v == 0.0));
    assert!(cents(Reader::default().read(&e.tap().unwrap(), 0.0).hz, 220.0).abs() < 0.5);
}

#[test]
fn loudness_matches_the_standard() {
    use etcher_fx::measure::{Loudness, QUIET};
    // The standard's own check: a full 997 Hz tone on one side reads -3.01.
    for rate in [44_100u32, 48_000, 96_000] {
        let tone = |i: usize| (std::f64::consts::TAU * 997.0 * i as f64 / rate as f64).sin() as f32;
        let hear = |right: f32, gain: f32| {
            let mut l = Loudness::default();
            let all: Vec<f32> = (0..rate as usize * 4).flat_map(|i| [tone(i) * gain, tone(i) * right * gain]).collect();
            all.chunks(512).for_each(|b| l.push(rate, b));
            (l.lufs(), l)
        };
        let (one, _) = hear(0.0, 1.0);
        assert!((one + 3.01).abs() < 0.05, "one side at {rate}: {one}");
        let (both, mut l) = hear(1.0, 0.1);
        assert!((both + 20.0).abs() < 0.05, "both sides at {rate}: {both}");
        // It lets go after three seconds, and bad samples don't stick.
        l.push(rate, &[f32::NAN; 64]);
        l.push(rate, &vec![0.0; rate as usize * 8]);
        assert_eq!(l.lufs(), QUIET);
    }
}
