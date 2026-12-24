//! What an EQ band does to each frequency. EQ Hundred filters with these very
//! numbers and EQ Eight is checked against them, so the picture matches the sound.

use std::f64::consts::{FRAC_1_SQRT_2, LN_2, PI};

/// One band's settings. `shape` counts as in the catalogue: 0 high pass 12,
/// 1 high pass 24, 2 low shelf, 3 bell, 4 notch, 5 high shelf, 6 low pass 12,
/// 7 low pass 24, 8 high pass 48, 9 low pass 48.
#[derive(Clone, Copy, Debug)]
pub struct Band {
    pub shape: u32,
    pub hz: f32,
    pub gain: f32,
    pub q: f32,
}

impl Band {
    /// Only shelves and the bell turn anything up or down by an amount.
    pub fn has_gain(&self) -> bool {
        matches!(self.shape, 2 | 3 | 5)
    }
}

/// One filter stage: `b0 b1 b2 a0 a1 a2`.
pub type Section = [f64; 6];

/// One band, worked out once and then asked about many frequencies.
pub struct Curve {
    parts: [Section; 4],
    count: usize,
    rate: f64,
}

const Q24: [f64; 2] = [0.541_196_10, 1.306_562_97];
const Q48: [f64; 4] = [0.509_795_58, 0.601_344_89, 0.900_968_87, 2.562_915_45];

/// The filter stages that make a band, and how many of the four are used.
pub fn parts(b: &Band, rate: f32) -> ([Section; 4], usize) {
    let rate = rate as f64;
    let w = 2.0 * PI * (b.hz as f64).clamp(10.0, rate * 0.49) / rate;
    let (c, s) = (w.cos(), w.sin());
    let q = (b.q as f64).max(0.05);
    let a = 10f64.powf(b.gain as f64 / 40.0);
    let pass = |high: bool, q: f64| -> Section {
        let al = s / (2.0 * q);
        let k = if high { -1.0 } else { 1.0 };
        let e = 1.0 - k * c;
        [e / 2.0, k * e, e / 2.0, 1.0 + al, -2.0 * c, 1.0 - al]
    };
    let shelf = |k: f64| -> Section {
        // k is 1 for the low shelf and -1 for the high one.
        let r = 2.0 * a.sqrt() * (s / 2.0 * 2f64.sqrt() / q);
        let (up, dn) = (a + 1.0, a - 1.0);
        [
            a * (up - k * dn * c + r),
            k * 2.0 * a * (dn - k * up * c),
            a * (up - k * dn * c - r),
            up + k * dn * c + r,
            -k * 2.0 * (dn + k * up * c),
            up + k * dn * c - r,
        ]
    };
    let few = |list: &[Section]| {
        let mut all = [[0.0; 6]; 4];
        all[..list.len()].copy_from_slice(list);
        (all, list.len())
    };
    let step = |high: bool, x: f64| pass(high, (x * q / FRAC_1_SQRT_2).clamp(0.05, 4.0));
    match b.shape {
        0 => few(&[pass(true, q)]),
        1 => few(&Q24.map(|x| step(true, x))),
        2 => few(&[shelf(1.0)]),
        3 => {
            let octaves = 2.0 * (1.0 / (2.0 * q.max(0.1))).asinh() / LN_2;
            let al = s * (LN_2 / 2.0 * octaves * w / s).clamp(-80.0, 80.0).sinh();
            few(&[[1.0 + al * a, -2.0 * c, 1.0 - al * a, 1.0 + al / a, -2.0 * c, 1.0 - al / a]])
        }
        4 => {
            let al = s / (2.0 * q);
            few(&[[1.0, -2.0 * c, 1.0, 1.0 + al, -2.0 * c, 1.0 - al]])
        }
        5 => few(&[shelf(-1.0)]),
        6 => few(&[pass(false, q)]),
        8 => few(&Q48.map(|x| step(true, x))),
        9 => few(&Q48.map(|x| step(false, x))),
        _ => few(&Q24.map(|x| step(false, x))),
    }
}

impl Curve {
    pub fn new(b: &Band, rate: f32) -> Curve {
        let (parts, count) = parts(b, rate);
        Curve { parts, count, rate: rate as f64 }
    }

    /// How much louder or quieter the band makes this frequency, in dB.
    pub fn db(&self, hz: f32) -> f32 {
        total(std::slice::from_ref(self), hz)
    }

    fn power(&self, c1: f64, s1: f64) -> f64 {
        let (c2, s2) = (2.0 * c1 * c1 - 1.0, 2.0 * s1 * c1);
        let size = |a: f64, b: f64, c: f64| (a + b * c1 + c * c2).powi(2) + (b * s1 + c * s2).powi(2);
        self.parts[..self.count].iter().map(|p| size(p[0], p[1], p[2]) / size(p[3], p[4], p[5]).max(1e-30)).product()
    }
}

/// What many bands do together, in dB. They must share a sample rate.
pub fn total(all: &[Curve], hz: f32) -> f32 {
    let Some(first) = all.first() else { return 0.0 };
    let (s, c) = (2.0 * PI * hz as f64 / first.rate).sin_cos();
    // Kept in range at every step: a hundred deep notches would run out of numbers.
    let power = all.iter().fold(1.0, |p: f64, one| (p * one.power(c, s)).clamp(1e-150, 1e150));
    (10.0 * power.max(1e-20).log10()) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(shape: u32, gain: f32, q: f32, hz: f32) -> f32 {
        Curve::new(&Band { shape, hz: 1000.0, gain, q }, 48_000.0).db(hz)
    }

    #[test]
    fn each_shape_does_what_its_name_says() {
        assert!((at(3, 6.0, 1.0, 1000.0) - 6.0).abs() < 0.01 && at(3, 6.0, 1.0, 50.0).abs() < 0.1, "bell");
        assert!((at(2, -9.0, 1.0, 20.0) + 9.0).abs() < 0.1 && at(2, -9.0, 1.0, 18_000.0).abs() < 0.1, "low shelf");
        assert!((at(5, 9.0, 1.0, 20_000.0) - 9.0).abs() < 0.1 && at(5, 9.0, 1.0, 30.0).abs() < 0.1, "high shelf");
        assert!(at(4, 0.0, 1.0, 1000.0) < -80.0, "notch");
        for (high, low, slope) in [(0, 6, 12.0), (1, 7, 24.0), (8, 9, 48.0)] {
            let q = std::f32::consts::FRAC_1_SQRT_2;
            assert!((at(high, 0.0, q, 1000.0) + 3.01).abs() < 0.05 && (at(low, 0.0, q, 1000.0) + 3.01).abs() < 0.05, "{slope} dB corner");
            let fall = at(high, 0.0, q, 200.0) - at(high, 0.0, q, 100.0);
            assert!((fall - slope).abs() < 0.5, "{slope} dB a step down, got {fall}");
            assert!(at(low, 0.0, q, 100.0).abs() < 0.1);
        }
    }

    #[test]
    fn many_bands_add_up() {
        let all: Vec<Curve> = (0..100).map(|i| Curve::new(&Band { shape: 3, hz: 20.0 * 1.07f32.powi(i), gain: if i % 2 == 0 { 2.0 } else { -3.0 }, q: 4.0 }, 48_000.0)).collect();
        for hz in [30.0, 440.0, 1000.0, 9000.0] {
            let sum: f32 = all.iter().map(|c| c.db(hz)).sum();
            assert!((total(&all, hz) - sum).abs() < 0.01, "{hz} Hz");
        }
        let notches: Vec<Curve> = (0..100).map(|_| Curve::new(&Band { shape: 4, hz: 1000.0, gain: 0.0, q: 0.1 }, 48_000.0)).collect();
        assert!(total(&notches, 1000.0) <= -190.0 && total(&[], 1000.0) == 0.0);
    }
}
