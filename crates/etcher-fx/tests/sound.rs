//! Each effect measured against what it is meant to do.

use etcher_fx::{find, make, Effect, KINDS, PRESETS};
use std::f32::consts::TAU;

const RATE: f32 = 48_000.0;

fn fx(kind: &str, set: &[(&str, f32)]) -> Box<dyn Effect> {
    let mut e = make(kind, RATE, 2).unwrap();
    e.set(&find(kind).unwrap().with(set));
    // Let gliding settings settle.
    e.process(&mut vec![0.0; 9600]);
    e
}

fn tone(hz: f32, level: f32, secs: f32) -> Vec<f32> {
    (0..(secs * RATE) as usize)
        .flat_map(|i| {
            let v = level * (TAU as f64 * hz as f64 * i as f64 / RATE as f64).sin() as f32;
            [v, v]
        })
        .collect()
}

fn run(e: &mut dyn Effect, mut buf: Vec<f32>) -> Vec<f32> {
    for block in buf.chunks_mut(512) {
        e.process(block);
    }
    buf
}

fn side(buf: &[f32], c: usize) -> Vec<f32> {
    buf.iter().skip(c).step_by(2).copied().collect()
}

/// Level of one frequency in dB (a full-scale sine reads 0). Blackman-Harris.
fn at(x: &[f32], hz: f32) -> f32 {
    let n = x.len() as f64;
    let (mut re, mut im, mut sum) = (0.0f64, 0.0f64, 0.0f64);
    for (i, v) in x.iter().enumerate() {
        let t = std::f64::consts::TAU * i as f64 / n;
        let w = 0.35875 - 0.48829 * t.cos() + 0.14128 * (2.0 * t).cos() - 0.01168 * (3.0 * t).cos();
        let a = std::f64::consts::TAU * hz as f64 * i as f64 / RATE as f64;
        re += *v as f64 * w * a.cos();
        im += *v as f64 * w * a.sin();
        sum += w;
    }
    (20.0 * (2.0 * re.hypot(im) / sum).max(1e-12).log10()) as f32
}

fn loudest(x: &[f32], from: f32, to: f32, step: f32) -> f32 {
    let mut best = (f32::MIN, 0.0);
    let mut f = from;
    while f <= to {
        let l = at(x, f);
        if l > best.0 {
            best = (l, f);
        }
        f += step;
    }
    best.1
}

/// Exact frequency near `guess`, from how far its phase turns between two
/// short windows. Works on notes that die quickly.
fn pitch(x: &[f32], guess: f64) -> f64 {
    const TURN: f64 = std::f64::consts::TAU;
    let (n, gap) = (4096, 1200);
    let phase = |from: usize| {
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for i in 0..n {
            let w = 0.5 - 0.5 * (TURN * i as f64 / n as f64).cos();
            let a = TURN * guess * (from + i) as f64 / RATE as f64;
            re += w * x[from + i] as f64 * a.cos();
            im -= w * x[from + i] as f64 * a.sin();
        }
        im.atan2(re)
    };
    let mut turn = phase(gap) - phase(0);
    turn -= (turn / TURN).round() * TURN;
    guess + turn / TURN * RATE as f64 / gap as f64
}

fn top(x: &[f32]) -> f32 {
    x.iter().fold(0.0, |m, v| m.max(v.abs()))
}

fn db(x: f32) -> f32 {
    20.0 * x.max(1e-9).log10()
}

fn tail(x: &[f32], n: usize) -> Vec<f32> {
    x[x.len() - n..].to_vec()
}

fn impulse(secs: f32) -> Vec<f32> {
    let mut b = vec![0.0; (secs * RATE) as usize * 2];
    b[0] = 1.0;
    b[1] = 1.0;
    b
}

#[test]
fn every_setting_at_both_ends_stays_finite_and_sane() {
    let mut seed = 1u32;
    let mut noise = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        seed as f32 / u32::MAX as f32 * 2.0 - 1.0
    };
    let input: Vec<f32> = (0..4800).map(|_| noise() * 0.8).collect();
    for k in KINDS {
        for ch in [1, 2] {
            for (i, p) in k.params.iter().enumerate() {
                assert!(p.min <= p.def && p.def <= p.max, "{} {} default", k.id, p.id);
                for v in [p.min, p.max] {
                    let mut set = k.defaults();
                    set[i] = v;
                    let mut e = make(k.id, RATE, ch).unwrap();
                    e.set(&set);
                    let out = run(e.as_mut(), input.clone());
                    assert!(out.iter().all(|x| x.is_finite() && x.abs() < 200.0), "{} {}={v} on {ch}: {}", k.id, p.id, top(&out));
                }
            }
        }
    }
}

#[test]
fn bad_settings_lists_do_not_crash() {
    for k in KINDS {
        let mut e = make(k.id, RATE, 2).unwrap();
        e.set(&[]);
        e.process(&mut [0.1; 64]);
        e.set(&k.defaults());
        e.process(&mut []);
    }
}

#[test]
fn silence_in_is_silence_out() {
    for k in KINDS.iter().filter(|k| k.id != "vinyl-distortion") {
        let mut e = fx(k.id, &[]);
        run(e.as_mut(), tone(220.0, 0.5, 0.2));
        let out = run(e.as_mut(), vec![0.0; RATE as usize * 2 * 12]);
        let left = db(top(&tail(&out, 9600)));
        assert!(left < -90.0, "{} still at {left} dB", k.id);
    }
}

#[test]
fn band_splitters_are_flat_when_neutral() {
    for (kind, slack) in [("eq-three", 0.02), ("multiband-dynamics", 0.05)] {
        for hz in [40.0, 120.0, 250.0, 700.0, 2500.0, 6000.0, 15000.0] {
            let out = run(fx(kind, &[]).as_mut(), tone(hz, 0.5, 1.0));
            let got = at(&tail(&side(&out, 0), 24000), hz) - db(0.5);
            assert!(got.abs() < slack, "{kind} at {hz}: {got} dB");
        }
    }
}

#[test]
fn eq_three_kills_a_band() {
    let out = run(fx("eq-three", &[("low_on", 0.0), ("slope", 1.0)]).as_mut(), tone(60.0, 0.5, 1.0));
    assert!(at(&tail(&side(&out, 0), 24000), 60.0) < -60.0);
}

#[test]
fn multiband_follows_its_ratios() {
    let set = [("mid_above", -30.0), ("mid_above_ratio", 4.0), ("mid_below", -50.0), ("mid_below_ratio", 2.0)];
    // 20 dB over at 4 to 1 loses 15. 10 dB under at 2 to 1 gains 5.
    for (level, change) in [(-10.0f32, -15.0f32), (-60.0, 5.0), (-40.0, 0.0)] {
        let out = run(fx("multiband-dynamics", &set).as_mut(), tone(600.0, 10f32.powf(level / 20.0), 2.0));
        let got = at(&tail(&side(&out, 0), 24000), 600.0) - level;
        assert!((got - change).abs() < 1.0, "{level} dB moved {got}, wanted {change}");
    }
}

#[test]
fn ott_style_preset_squeezes_loud_and_quiet_together() {
    let p = &PRESETS[0];
    let level = |l: f32| {
        let out = run(fx(p.kind, p.set).as_mut(), tone(600.0, 10f32.powf(l / 20.0), 2.0));
        at(&tail(&side(&out, 0), 24000), 600.0)
    };
    let gap = level(-6.0) - level(-60.0);
    assert!(gap > 0.0 && gap < 25.0, "54 dB apart became {gap}");
}

#[test]
fn glue_holds_its_ratio_and_ceiling() {
    let mut e = fx("glue-compressor", &[("threshold", -20.0), ("ratio", 1.0), ("attack", 0.0), ("release", 5.0)]);
    run(e.as_mut(), tone(1000.0, 10f32.powf(-8.0 / 20.0), 1.0));
    assert!((e.reduction() - 9.0).abs() < 0.3, "{} dB", e.reduction());
    let mut e = fx("glue-compressor", &[("makeup", 20.0), ("soft_clip", 1.0)]);
    let out = run(e.as_mut(), tone(997.0, 1.0, 0.5));
    assert!(db(top(&out)) <= -0.499, "{} dB", db(top(&out)));
}

#[test]
fn drum_boom_rings_at_its_note() {
    let out = run(fx("drum-buss", &[("boom", 100.0), ("boom_freq", 50.0), ("boom_decay", 1500.0), ("drive", 0.0)]).as_mut(), impulse(3.0));
    let hz = loudest(&side(&out, 0)[2400..], 40.0, 60.0, 0.1);
    assert!((hz - 50.0).abs() <= 1.0, "{hz} Hz");
}

#[test]
fn tremolo_reaches_silence_and_pan_keeps_its_power() {
    let env = |b: &[f32]| b.chunks(480).map(top).collect::<Vec<_>>();
    let out = run(fx("auto-pan", &[("mode", 1.0), ("amount", 100.0), ("phase", 0.0)]).as_mut(), tone(1000.0, 0.5, 2.0));
    let e = env(&side(&out, 0));
    assert!(e.iter().fold(1.0f32, |m, v| m.min(*v)) < 0.01);
    assert!((db(e.iter().fold(0.0f32, |m, v| m.max(*v))) - db(0.5)).abs() < 0.5);
    let out = run(fx("auto-pan", &[("amount", 100.0)]).as_mut(), tone(1000.0, 0.5, 2.0));
    for (l, r) in env(&side(&out, 0)).iter().zip(env(&side(&out, 1))) {
        let p = 10.0 * ((l * l + r * r) / 0.5).log10();
        assert!(p.abs() < 0.5, "{p} dB");
    }
}

#[test]
fn high_quality_drive_adds_no_false_tones() {
    for (kind, set) in [("saturator", &[("drive", 18.0), ("hq", 1.0)][..]), ("overdrive", &[("mix", 100.0), ("drive", 60.0)][..])] {
        let out = tail(&side(&run(fx(kind, set).as_mut(), tone(5000.0, 0.5, 1.0)), 0), 24000);
        for i in 1..46 {
            let hz = i as f32 * 500.0;
            if i % 10 != 0 {
                let l = at(&out, hz) - at(&out, 5000.0);
                assert!(l < -70.0, "{kind}: {hz} Hz at {l} dB");
            }
        }
    }
}

#[test]
fn redux_noise_matches_its_bits() {
    let e = &mut fx("redux", &[("rate", 40000.0), ("bits", 8.0)]);
    // Same rate as the session, so only the bits are measured.
    e.set(&{
        let mut v = find("redux").unwrap().with(&[("bits", 8.0)]);
        v[0] = RATE;
        v
    });
    let input = tone(997.0, 0.99, 1.0);
    let out = run(e.as_mut(), input.clone());
    let (mut s, mut n) = (0.0f64, 0.0f64);
    for (a, b) in input.iter().zip(&out).skip(9600) {
        s += (*a as f64).powi(2);
        n += (*b as f64 - *a as f64).powi(2);
    }
    let snr = 10.0 * (s / n).log10();
    assert!((snr - 49.9).abs() < 1.5, "{snr} dB");
}

#[test]
fn erosion_adds_sidebands() {
    let out = run(fx("erosion", &[("freq", 3000.0), ("blend", 0.0), ("amount", 60.0)]).as_mut(), tone(1000.0, 0.5, 1.0));
    let x = tail(&side(&out, 0), 24000);
    assert!(at(&x, 4000.0) > -40.0 && at(&x, 4500.0) < -90.0, "{} {}", at(&x, 4000.0), at(&x, 4500.0));
}

#[test]
fn vinyl_pops_at_the_rate_asked_for() {
    let out = run(fx("vinyl-distortion", &[("trace_drive", 0.0), ("crackle", 50.0), ("crackle_volume", 0.0)]).as_mut(), vec![0.0; RATE as usize * 2 * 60]);
    let (mut pops, mut quiet) = (0, 1000);
    for v in side(&out, 0) {
        if v.abs() > 1e-3 {
            if quiet > 96 {
                pops += 1;
            }
            quiet = 0;
        } else {
            quiet += 1;
        }
    }
    assert!((1080..=1320).contains(&pops), "{pops} pops in a minute, wanted 1200");
}

#[test]
fn filter_delay_lands_on_time() {
    let set = [("left_sync", 0.0), ("left_time", 250.0), ("left_filter", 0.0), ("left_feedback", 50.0), ("both_on", 0.0), ("right_on", 0.0), ("dry", -60.0)];
    let l = side(&run(fx("filter-delay", &set).as_mut(), impulse(1.0)), 0);
    assert!(l[12000] > 0.5 && (l[24000] / l[12000] - 0.5).abs() < 0.01, "{} {}", l[12000], l[24000]);
    assert!(top(&l[..11990]) < 1e-3);
}

#[test]
fn grain_delay_retunes_by_an_octave() {
    // Whole cycles fit each piece here, so the pieces join without a seam.
    let set = [("sync", 0.0), ("time", 100.0), ("freq", 5.0), ("pitch", 12.0), ("feedback", 0.0), ("mix", 100.0)];
    let out = run(fx("grain-delay", &set).as_mut(), tone(440.0, 0.5, 3.0));
    let hz = loudest(&tail(&side(&out, 0), 48000), 850.0, 910.0, 0.25);
    assert!((1200.0 * (hz / 880.0).log2()).abs() < 5.0, "{hz} Hz");
}

#[test]
fn resonators_ring_in_tune() {
    for (mode, note, want) in [(0.0, 57.0, 220.0), (1.0, 57.0, 110.0), (0.0, 72.0, 523.25)] {
        for color in [40.0, 100.0] {
            let set = [("mode", mode), ("r1_note", note), ("r2_on", 0.0), ("r3_on", 0.0), ("mix", 100.0), ("decay", 3000.0), ("color", color)];
            let out = run(fx("resonators", &set).as_mut(), impulse(2.5));
            let hz = pitch(&side(&out, 0)[1200..], want as f64) as f32;
            let cents = 1200.0 * (hz / want).log2();
            assert!(cents.abs() < 1.5, "note {note} colour {color}: {hz} Hz, {cents} cents");
        }
    }
}

#[test]
fn corpus_beam_has_a_real_beams_overtones() {
    let set = [("tune", 200.0), ("decay", 2000.0), ("material", 0.0), ("mix", 100.0), ("hit", 20.0), ("pos_l", 20.0)];
    let l = side(&run(fx("corpus", &set).as_mut(), impulse(2.0)), 0);
    for ratio in [1.0, 2.756, 5.404] {
        let want = 200.0 * ratio;
        let hz = loudest(&l, want * 0.95, want * 1.05, want * 0.001);
        assert!((hz / want - 1.0).abs() < 0.01, "{hz} Hz, wanted {want}");
    }
    let drop = at(&l[4800..24000], 200.0) - at(&l[28800..48000], 200.0);
    assert!((drop - 15.0).abs() < 1.5, "fell {drop} dB in half a second, wanted 15");
}

#[test]
fn shifter_moves_one_line_and_leaves_no_mirror() {
    for hz in [200.0, 1000.0, 8000.0] {
        let out = run(fx("shifter", &[("mode", 1.0), ("freq", 100.0)]).as_mut(), tone(hz, 0.5, 2.0));
        let x = tail(&side(&out, 0), 48000);
        let up = at(&x, hz + 100.0);
        assert!((up - db(0.5)).abs() < 0.5, "{hz}: {up} dB");
        assert!(at(&x, hz - 100.0) - up < -60.0, "{hz}: mirror at {}", at(&x, hz - 100.0) - up);
    }
}

#[test]
fn vocoder_puts_the_voices_shape_on_noise() {
    let out = run(fx("vocoder", &[("carrier", 0.0), ("unvoiced", 0.0)]).as_mut(), tone(400.0, 0.5, 11.0));
    let x = tail(&side(&out, 0), 480000);
    let power = |lo: f32, hi: f32| {
        // Noise wobbles, so ten separate seconds are averaged.
        let n = 20;
        let sum: f32 = x.chunks(48000).flat_map(|x| (0..n).map(move |i| 10f32.powf(at(x, lo + (hi - lo) * i as f32 / n as f32) / 10.0))).sum();
        10.0 * (sum / (n * 10) as f32).log10()
    };
    let (near, far) = (power(350.0, 450.0), power(3000.0, 4000.0));
    assert!(near - far > 40.0, "{near} against {far}");
}

#[test]
fn vocoder_synth_follows_the_voice() {
    // A buzzy voice at 150 Hz.
    let voice: Vec<f32> = (0..96000).flat_map(|i| { let v = 0.4 * ((i as f32 * 150.0 / RATE).fract() * 2.0 - 1.0); [v, v] }).collect();
    let out = run(fx("vocoder", &[("note", 12.0), ("unvoiced", 0.0)]).as_mut(), voice);
    let hz = loudest(&tail(&side(&out, 0), 48000), 260.0, 340.0, 0.5);
    assert!((hz - 300.0).abs() < 3.0, "{hz} Hz");
}

/// Run with `--release -- --ignored --nocapture`.
#[test]
#[ignore]
fn cost() {
    let input: Vec<f32> = tone(330.0, 0.4, 10.0);
    for k in KINDS {
        let mut e = make(k.id, RATE, 2).unwrap();
        let mut b = input.clone();
        let t = std::time::Instant::now();
        for block in b.chunks_mut(512) {
            e.process(block);
        }
        println!("{:<20} {:.3}% of one core", k.id, t.elapsed().as_secs_f64() * 10.0);
    }
}

/// How much of a tone's strength is overtones, in dB under it.
fn dirt(x: &[f32], hz: f32) -> f32 {
    let sum: f32 = (2..=9).map(|i| 10f32.powf(at(x, hz * i as f32) / 10.0)).sum();
    10.0 * sum.log10() - at(x, hz)
}

#[test]
fn amps_go_from_clean_to_heavy() {
    let play = |model: f32, gain: f32| {
        let out = run(fx("amp", &[("model", model), ("gain", gain)]).as_mut(), tone(220.0, 0.1, 1.5));
        let x = tail(&side(&out, 0), 24000);
        (dirt(&x, 220.0), at(&x, 220.0))
    };
    let clean = play(0.0, 2.0);
    let heavy = play(5.0, 8.0);
    assert!(clean.0 < -25.0, "Clean at low gain has {} dB of overtones", clean.0);
    assert!(heavy.0 > -12.0, "Heavy at high gain has {} dB of overtones", heavy.0);
    // Changing the amp must not blow anyone's ears off.
    let loud: Vec<f32> = (0..7).map(|m| play(m as f32, 5.0).1).collect();
    let (lo, hi) = loud.iter().fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
    assert!(hi - lo < 14.0, "models differ by {} dB: {loud:?}", hi - lo);
}

#[test]
fn cabinet_keeps_the_middle_and_drops_both_ends() {
    for spk in 0..5 {
        let level = |hz: f32, mic: f32| {
            let out = run(fx("cabinet", &[("speaker", spk as f32), ("mic", mic)]).as_mut(), tone(hz, 0.3, 1.0));
            at(&tail(&side(&out, 0), 24000), hz) - db(0.3)
        };
        let mid = level(1000.0, 0.0);
        assert!(mid.abs() < 9.0, "speaker {spk}: 1 kHz at {mid} dB");
        assert!(level(12000.0, 0.0) < mid - 20.0, "speaker {spk} lets fizz through");
        assert!(level(20.0, 0.0) < mid - 6.0, "speaker {spk} lets rumble through");
        assert!(level(5000.0, 1.0) < level(5000.0, 0.0) - 3.0, "speaker {spk}: to the side should be darker");
    }
}

#[test]
fn roar_is_clean_at_zero_and_dirty_when_pushed() {
    let play = |set: &[(&str, f32)]| tail(&side(&run(fx("roar", set).as_mut(), tone(220.0, 0.3, 1.5)), 0), 24000);
    let still = play(&[("amount1", 0.0)]);
    assert!((at(&still, 220.0) - db(0.3)).abs() < 0.2 && dirt(&still, 220.0) < -70.0, "{} {}", at(&still, 220.0), dirt(&still, 220.0));
    for shape in 0..12 {
        let x = play(&[("shape1", shape as f32), ("amount1", 80.0)]);
        assert!(dirt(&x, 220.0) > -30.0, "shape {shape} has {} dB of overtones", dirt(&x, 220.0));
    }
}

#[test]
fn roar_feedback_never_runs_away() {
    for route in 0..7 {
        let set = [("route", route as f32), ("feedback", 100.0), ("amount1", 100.0), ("amount2", 100.0), ("drive", 24.0), ("fb_time", 10.0)];
        let out = run(fx("roar", &set).as_mut(), tone(220.0, 0.5, 4.0));
        assert!(top(&out) < 8.0, "path {route} reached {}", top(&out));
    }
}

#[test]
fn roar_waves_move_what_they_point_at() {
    let set = [("amount1", 0.0), ("wave1_to", 11.0), ("wave1_amount", 50.0), ("wave1_rate", 2.0)];
    let out = side(&run(fx("roar", &set).as_mut(), tone(1000.0, 0.2, 2.0)), 0);
    let e: Vec<f32> = out.chunks(480).map(top).collect();
    let (lo, hi) = e.iter().fold((f32::MAX, 0.0f32), |(a, b), v| (a.min(*v), b.max(*v)));
    assert!((db(hi) - db(lo) - 24.0).abs() < 2.0, "volume moved {} dB, wanted 24", db(hi) - db(lo));
}

#[test]
fn spectral_resonator_rings_in_tune_and_on_time() {
    let set = [("freq", 220.0), ("harmonics", 4.0), ("decay", 2000.0), ("high_damp", 0.0), ("mix", 100.0)];
    let l = side(&run(fx("spectral-resonator", &set).as_mut(), impulse(2.0)), 0);
    for h in 1..=4 {
        let want = 220.0 * h as f32;
        let hz = pitch(&l[1200..], want as f64) as f32;
        assert!((1200.0 * (hz / want).log2()).abs() < 1.0, "{hz} Hz, wanted {want}");
    }
    // 60 dB in two seconds is 15 dB in half a second.
    let drop = at(&l[4800..24000], 220.0) - at(&l[28800..48000], 220.0);
    assert!((drop - 15.0).abs() < 1.0, "fell {drop} dB, wanted 15");
}

#[test]
fn spectral_time_passes_sound_untouched_and_on_time() {
    for size in 0..4 {
        let mut e = fx("spectral-time", &[("delay", 0.0), ("size", size as f32)]);
        let late = e.latency_samples() as usize;
        let input = tone(440.0, 0.5, 1.0);
        let out = run(e.as_mut(), input.clone());
        let worst = (24000..90000).map(|i| (out[i] - input[i - late * 2]).abs()).fold(0.0, f32::max);
        assert!(worst < 1e-3, "size {size} is off by {worst}");
    }
}

#[test]
fn spectral_time_holds_a_note_after_it_stops() {
    let mut e = fx("spectral-time", &[("delay", 0.0)]);
    run(e.as_mut(), tone(440.0, 0.5, 1.0));
    e.set(&find("spectral-time").unwrap().with(&[("delay", 0.0), ("freeze", 1.0)]));
    run(e.as_mut(), tone(440.0, 0.5, 0.5));
    let out = tail(&side(&run(e.as_mut(), vec![0.0; 48000 * 2 * 5]), 0), 48000);
    let l = at(&out, 440.0) - db(0.5);
    assert!(l.abs() < 1.5, "the held note is {l} dB off after five seconds");
    e.set(&find("spectral-time").unwrap().with(&[("delay", 0.0)]));
    let gone = run(e.as_mut(), vec![0.0; 48000 * 2]);
    assert!(db(top(&tail(&gone, 9600))) < -90.0, "the held note never left");
}

#[test]
fn spectral_time_echo_lands_on_time_and_shifts() {
    let mut e = fx("spectral-time", &[("time", 500.0), ("feedback", 0.0), ("blend", 100.0)]);
    let late = e.latency_samples() as usize;
    let l = side(&run(e.as_mut(), impulse(1.5)), 0);
    let peak = (0..l.len()).max_by(|a, b| l[*a].abs().total_cmp(&l[*b].abs())).unwrap();
    // Echoes land on the nearest quarter of a slice.
    assert!(peak.abs_diff(late + 24000) <= late / 8 + 2, "echo at {peak}, wanted {}", late + 24000);
    let mut e = fx("spectral-time", &[("time", 100.0), ("feedback", 0.0), ("blend", 100.0), ("shift", 234.375)]);
    let x = tail(&side(&run(e.as_mut(), tone(1000.0, 0.5, 2.0)), 0), 48000);
    assert!((at(&x, 1234.375) - db(0.5)).abs() < 1.0, "shifted tone at {} dB", at(&x, 1234.375));
    assert!(at(&x, 1000.0) < -50.0, "the old tone is still there at {} dB", at(&x, 1000.0));
}
