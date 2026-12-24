//! Etcher's built-in effects that used to need plug-ins.
//!
//! Every effect works on interleaved `f32` blocks, allocates only in `make`,
//! and reports the same catalogue shape as the mixer's older effects.

mod amp;
mod catalogue;
mod clean;
mod color;
mod convolve;
mod dsp;
mod dynamics;
pub mod eq;
pub mod eq100;
mod hybrid;
pub mod measure;
pub mod modulate;
mod pitch;
mod roar;
mod space;
mod spectral;
mod tune;

pub use catalogue::{find, Kind, Preset, KINDS, P, PRESETS};
pub use convolve::{set_opener, Opener};
pub use dsp::{set_tempo_bpm, tempo_bpm};

/// The effects that can listen to another track.
pub const SIDECHAIN: &[&str] = &["multiband-dynamics", "glue-compressor", "vocoder"];

/// The devices that leave the sound alone and move other devices' settings.
pub const MOVERS: &[&str] = &["lfo", "envelope-follower", "shaper"];

pub trait Effect: Send {
    /// New settings, in the catalogue's order.
    fn set(&mut self, p: &[f32]);
    fn process(&mut self, buf: &mut [f32]);
    /// How far the effect is turning the sound down right now, in dB.
    fn reduction(&self) -> f32 {
        0.0
    }
    /// How many samples late the sound comes out.
    fn latency_samples(&self) -> u32 {
        0
    }
    /// This block's sidechain sound, the same shape as the block.
    fn set_sidechain(&mut self, _buf: &[f32]) {}
    /// The sound going past, for devices that show it.
    fn tap(&self) -> Option<std::sync::Arc<measure::Tap>> {
        None
    }
    /// What it puts out, for devices that move other devices' settings.
    fn drive(&self) -> Option<std::sync::Arc<modulate::Drive>> {
        None
    }
    /// A sound file to work with, or "" for none. Never waits for it.
    fn load(&mut self, _file: &str) {}
    /// Still getting ready, so it cannot sound right yet.
    fn warming(&self) -> bool {
        false
    }
}

/// Build one effect for a session running at `rate` with `ch` channels.
pub fn make(kind: &str, rate: f32, ch: usize) -> Option<Box<dyn Effect>> {
    let k = find(kind)?;
    let ch = ch.max(1);
    let mut fx: Box<dyn Effect> = match kind {
        "multiband-dynamics" => Box::new(dynamics::Multiband::new(rate, ch)),
        "glue-compressor" => Box::new(dynamics::Glue::new(rate, ch)),
        "drum-buss" => Box::new(dynamics::DrumBuss::new(rate, ch)),
        "eq-three" => Box::new(dynamics::EqThree::new(rate, ch)),
        eq100::KIND => Box::new(eq100::Hundred::new(rate, ch)),
        "auto-pan" => Box::new(dynamics::AutoPan::new(rate, ch)),
        "saturator" => Box::new(color::Saturator::new(rate, ch)),
        "overdrive" => Box::new(color::Overdrive::new(rate, ch)),
        "dynamic-tube" => Box::new(color::Tube::new(rate, ch)),
        "redux" => Box::new(color::Redux::new(rate, ch)),
        "erosion" => Box::new(color::Erosion::new(rate, ch)),
        "vinyl-distortion" => Box::new(color::Vinyl::new(rate, ch)),
        "filter-delay" => Box::new(space::FilterDelay::new(rate, ch)),
        "grain-delay" => Box::new(space::GrainDelay::new(rate, ch)),
        "resonators" => Box::new(space::Resonators::new(rate, ch)),
        "corpus" => Box::new(space::Corpus::new(rate, ch)),
        "shifter" => Box::new(pitch::Shifter::new(rate, ch)),
        "vocoder" => Box::new(pitch::Vocoder::new(rate, ch)),
        "auto-shift" => Box::new(tune::AutoShift::new(rate, ch)),
        "amp" => Box::new(amp::Amp::new(rate, ch)),
        "cabinet" => Box::new(amp::Cabinet::new(rate, ch)),
        "roar" => Box::new(roar::Roar::new(rate, ch)),
        "spectral-resonator" => Box::new(spectral::Resonator::new(rate, ch)),
        "spectral-time" => Box::new(spectral::SpectralTime::new(rate, ch)),
        "hybrid-reverb" => Box::new(hybrid::Hybrid::new(rate, ch)),
        "voice-cleaner" => Box::new(clean::Cleaner::new(rate, ch)),
        "spectrum" => Box::new(measure::Measure::new(rate, ch, false)),
        "tuner" => Box::new(measure::Measure::new(rate, ch, true)),
        "lfo" => Box::new(modulate::Wave::new(rate, ch)),
        "envelope-follower" => Box::new(modulate::Follower::new(rate, ch)),
        "shaper" => Box::new(modulate::Shaper::new(rate, ch)),
        _ => return None,
    };
    fx.set(&k.defaults());
    Some(fx)
}
