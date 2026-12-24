//! The devices that move other settings: right speed, right shape, right times.

use etcher_fx::modulate::{curve, NODES};
use etcher_fx::{find, make};

const RATE: f32 = 48_000.0;
const BLOCK: usize = 64;

/// Runs `kind` for `secs` over a level and returns its value after every block.
fn run(kind: &str, set: &[(&str, f32)], secs: f32, level: impl Fn(f32) -> f32) -> Vec<f32> {
    let mut fx = make(kind, RATE, 2).unwrap();
    fx.set(&find(kind).unwrap().with(set));
    let out = fx.drive().unwrap();
    (0..(secs * RATE) as usize / BLOCK)
        .map(|b| {
            let mut buf = vec![level(b as f32 * BLOCK as f32 / RATE); BLOCK * 2];
            let was = buf.clone();
            fx.process(&mut buf);
            assert_eq!(buf, was, "{kind} changed the sound");
            out.value()
        })
        .collect()
}

fn secs(blocks: usize) -> f32 {
    blocks as f32 * BLOCK as f32 / RATE
}

#[test]
fn the_wave_keeps_its_speed_and_shape() {
    let v = run("lfo", &[("sync", 0.0), ("rate", 2.0), ("smooth", 0.0)], 20.0, |_| 0.0);
    let ups: Vec<usize> = (1..v.len()).filter(|&i| v[i - 1] < 0.5 && v[i] >= 0.5).collect();
    let hz = (ups.len() - 1) as f32 / secs(ups[ups.len() - 1] - ups[0]);
    assert!((hz / 2.0 - 1.0).abs() < 0.001, "{hz} Hz");
    for (i, x) in v.iter().enumerate().take(2000) {
        let want = 0.5 + 0.5 * (std::f32::consts::TAU * 2.0 * secs(i + 1)).sin();
        assert!((x - want).abs() < 0.01, "block {i}: {x} not {want}");
    }
    let half = run("lfo", &[("sync", 0.0), ("rate", 2.0), ("smooth", 0.0), ("depth", 50.0)], 2.0, |_| 0.0);
    let (lo, hi) = half.iter().fold((1f32, 0f32), |(l, h), v| (l.min(*v), h.max(*v)));
    assert!((lo - 0.25).abs() < 0.01 && (hi - 0.75).abs() < 0.01, "{lo} to {hi}");
}

#[test]
fn the_follower_rises_and_falls_in_the_time_it_says() {
    let set = [("gain", 0.0), ("rise", 100.0), ("fall", 300.0), ("delay", 0.0)];
    let v = run("envelope-follower", &set, 4.0, |t| if t < 2.0 { 0.8 } else { 0.0 });
    let up = secs(v.iter().position(|x| *x >= 0.8 * 0.632).unwrap());
    assert!((up - 0.1).abs() < 0.01, "rose in {up} s");
    let off = (2.0 * RATE) as usize / BLOCK;
    let down = secs(v[off..].iter().position(|x| *x <= 0.8 * 0.368).unwrap());
    assert!((down - 0.3).abs() < 0.03, "fell in {down} s");
    let late = run("envelope-follower", &[("rise", 0.0), ("delay", 200.0), ("gain", 0.0)], 1.0, |_| 0.8);
    let wait = secs(late.iter().position(|x| *x > 0.4).unwrap());
    assert!((wait - 0.2).abs() < 0.01, "waited {wait} s");
}

#[test]
fn the_shaper_goes_through_every_point() {
    let nodes: [f32; NODES] = [0.0, 0.9, 0.3, 1.0, 0.2, 0.6, 0.1, 0.7];
    for join in 0..3 {
        for (i, n) in nodes.iter().enumerate() {
            assert!((curve(&nodes, join, i as f32 / NODES as f32) - n).abs() < 1e-6);
        }
    }
    let ids: Vec<String> = (1..=NODES).map(|i| format!("p{i}")).collect();
    let mut set: Vec<(&str, f32)> = ids.iter().zip(nodes).map(|(i, n)| (i.as_str(), n * 100.0)).collect();
    set.extend([("sync", 0.0), ("rate", 1.0), ("smooth", 0.0)]);
    let v = run("shaper", &set, 1.0, |_| 0.0);
    for (i, x) in v.iter().enumerate() {
        let want = curve(&nodes, 0, secs(i + 1));
        assert!((x - want).abs() < 0.02, "block {i}: {x} not {want}");
    }
}
