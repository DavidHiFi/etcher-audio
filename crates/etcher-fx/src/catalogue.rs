//! Names, ranges and help for every effect here, in the order `set` reads them.

use crate::amp::{MICS, MODELS, SPEAKERS};
use crate::clean::DETAIL;
use crate::convolve::ROOMS;
use crate::dsp::WAVES;
use crate::eq100;
use crate::hybrid::{ALGORITHMS, EDGES, ROUTINGS, VINTAGE};
use crate::roar::{FILTERS, ROUTES, SHAPES, TARGETS, TIMES};
use crate::measure::{BLOCKS, SCALES as SPACINGS, SIDES, SPELLINGS, TUNER_VIEWS, VIEWS};
use crate::modulate::{JOINS, LENGTHS};
use crate::spectral::{FREEZES, MODS, SIZES, VOICES};
use crate::tune::{RANGES, ROOTS, SCALES};
use serde::ser::SerializeStruct;
use serde::Serialize;

#[derive(Serialize, Debug, Clone, Copy)]
pub struct P {
    pub id: &'static str,
    pub label: &'static str,
    /// What the number means: "dB", "Hz", "ms", "%", "x", "semitones", "Q",
    /// "octaves", "s", "cents", "st", "".
    pub unit: &'static str,
    pub min: f32,
    pub max: f32,
    pub def: f32,
    pub step: f32,
    pub help: &'static str,
    /// For a pick-one setting: the names, in order (value 0, 1, 2...).
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    pub choices: &'static [&'static str],
    /// "number", "switch" or "pick".
    pub kind: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct Kind {
    pub id: &'static str,
    pub name: &'static str,
    /// "Voice", "Fun" or "Tools".
    pub group: &'static str,
    pub about: &'static str,
    pub params: &'static [P],
}

/// An effect made of many equal parts sends only its first part and how often it repeats.
/// The full list is asked for often and would be a hundred times longer than it says.
impl Serialize for Kind {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        let mut s = to.serialize_struct("Kind", 6)?;
        s.serialize_field("id", self.id)?;
        s.serialize_field("name", self.name)?;
        s.serialize_field("group", self.group)?;
        s.serialize_field("about", self.about)?;
        if self.id == eq100::KIND {
            let short: Vec<&P> = self.params[..eq100::EACH].iter().chain(&self.params[eq100::EACH * eq100::BANDS..]).collect();
            s.serialize_field("params", &short)?;
            s.serialize_field("repeat", &eq100::BANDS)?;
        } else {
            s.serialize_field("params", self.params)?;
        }
        s.end()
    }
}

impl Kind {
    /// The defaults with some settings changed by name.
    pub fn with(&self, changes: &[(&str, f32)]) -> Vec<f32> {
        let mut v = self.defaults();
        for (id, x) in changes {
            let i = self.index(id).unwrap_or_else(|| panic!("{} has no setting called {id}", self.id));
            v[i] = self.params[i].clamp(*x);
        }
        v
    }

    pub fn defaults(&self) -> Vec<f32> {
        self.params.iter().map(|p| p.def).collect()
    }

    pub fn index(&self, id: &str) -> Option<usize> {
        self.params.iter().position(|p| p.id == id)
    }
}

impl P {
    pub fn clamp(&self, v: f32) -> f32 {
        if !v.is_finite() {
            return self.def;
        }
        let v = v.clamp(self.min, self.max);
        match self.kind {
            "switch" => {
                if v >= 0.5 {
                    1.0
                } else {
                    0.0
                }
            }
            "pick" => v.round(),
            _ => v,
        }
    }
}

const fn num(id: &'static str, label: &'static str, unit: &'static str, min: f32, max: f32, def: f32, step: f32, help: &'static str) -> P {
    P { id, label, unit, min, max, def, step, help, choices: &[], kind: "number" }
}

const fn sw(id: &'static str, label: &'static str, def: bool, help: &'static str) -> P {
    P { id, label, unit: "", min: 0.0, max: 1.0, def: if def { 1.0 } else { 0.0 }, step: 1.0, help, choices: &[], kind: "switch" }
}

const fn pick(id: &'static str, label: &'static str, choices: &'static [&'static str], def: f32, help: &'static str) -> P {
    P { id, label, unit: "", min: 0.0, max: (choices.len() - 1) as f32, def, step: 1.0, help, choices, kind: "pick" }
}

const MIX: P = num("mix", "Mix", "%", 0.0, 100.0, 100.0, 1.0, "How much of the effect you hear. 0 is your plain voice.");

pub fn find(id: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|k| k.id == id)
}

pub const KINDS: &[Kind] = &[
    Kind {
        id: "auto-shift",
        name: "Auto Shift",
        group: "Voice",
        about: "Pulls a voice onto the right notes, and can move it higher or lower without the chipmunk sound.",
        params: &[
            num("correct", "Correction", "%", 0.0, 100.0, 100.0, 1.0, "How far each note is pulled onto the scale."),
            pick("root", "Key", &ROOTS, 0.0, "The note the scale starts on."),
            pick("scale", "Scale", &SCALES, 0.0, "Which notes are allowed."),
            num("smooth", "Smooth", "ms", 0.0, 200.0, 20.0, 1.0, "How slowly it slides to the right note. 0 gives the hard robot sound."),
            num("shift", "Pitch", "semitones", -24.0, 24.0, 0.0, 1.0, "Moves every note up or down."),
            num("fine", "Fine", "cents", -100.0, 100.0, 0.0, 1.0, "Small pitch moves."),
            num("formant", "Character", "%", -100.0, 100.0, 0.0, 1.0, "Makes the voice sound bigger or smaller without changing the note."),
            num("follow", "Character follow", "%", 0.0, 100.0, 0.0, 1.0, "How much the character moves along with the pitch."),
            num("vibrato", "Vibrato", "cents", 0.0, 200.0, 0.0, 1.0, "Adds a wobble to held notes."),
            num("vibrato_rate", "Vibrato speed", "Hz", 2.0, 15.0, 5.5, 0.1, "How fast the wobble is."),
            num("vibrato_in", "Vibrato fade", "ms", 0.0, 2000.0, 300.0, 10.0, "How long a note is held before the wobble is full."),
            pick("range", "Voice range", &RANGES, 1.0, "Pick the highest range that still follows the voice. Lower ones add more delay."),
            num("output", "Output", "dB", -24.0, 24.0, 0.0, 0.1, "Final volume."),
            MIX,
        ],
    },
    Kind {
        id: "multiband-dynamics",
        name: "Multiband Dynamics",
        group: "Tools",
        about: "Splits sound into low, mid and high, then evens out or pushes each one. Does the job of OTT.",
        params: &[
            num("amount", "Amount", "%", 0.0, 100.0, 100.0, 1.0, "How strongly every band is changed."),
            num("time", "Time", "%", 10.0, 1000.0, 100.0, 1.0, "Speeds up or slows down every attack and release together."),
            sw("soft_knee", "Soft knee", false, "Eases into the change instead of starting it at once."),
            pick("detect", "Listen to", &["Peaks", "Average"], 0.0, "Peaks catches hits. Average follows loudness."),
            num("output", "Output", "dB", -36.0, 36.0, 0.0, 0.1, "Final volume."),
            num("split_low", "Low split", "Hz", 30.0, 1000.0, 120.0, 1.0, "Where low hands over to mid."),
            num("split_high", "High split", "Hz", 500.0, 16000.0, 2500.0, 1.0, "Where mid hands over to high."),
            sw("low_on", "Low on", true, "Lets this band change the level."),
            sw("low_solo", "Low solo", false, "Hear only this band."),
            num("low_in", "Low input", "dB", -24.0, 24.0, 0.0, 0.1, "Level going into the band."),
            num("low_above", "Low loud line", "dB", -80.0, 0.0, -20.0, 0.1, "Sound louder than this gets changed."),
            num("low_above_ratio", "Low loud ratio", "x", 0.25, 100.0, 1.0, 0.01, "Above 1 turns loud parts down. Below 1 makes them louder. 1 does nothing."),
            num("low_below", "Low quiet line", "dB", -80.0, 0.0, -50.0, 0.1, "Sound quieter than this gets changed."),
            num("low_below_ratio", "Low quiet ratio", "x", 0.25, 100.0, 1.0, 0.01, "Above 1 lifts quiet parts. Below 1 pushes them down. 1 does nothing."),
            num("low_attack", "Low attack", "ms", 0.1, 1000.0, 50.0, 0.1, "How fast it reacts when the sound gets louder."),
            num("low_release", "Low release", "ms", 1.0, 3000.0, 280.0, 1.0, "How fast it lets go."),
            num("low_out", "Low output", "dB", -24.0, 24.0, 0.0, 0.1, "Level coming out of the band."),
            sw("mid_on", "Mid on", true, "Lets this band change the level."),
            sw("mid_solo", "Mid solo", false, "Hear only this band."),
            num("mid_in", "Mid input", "dB", -24.0, 24.0, 0.0, 0.1, "Level going into the band."),
            num("mid_above", "Mid loud line", "dB", -80.0, 0.0, -20.0, 0.1, "Sound louder than this gets changed."),
            num("mid_above_ratio", "Mid loud ratio", "x", 0.25, 100.0, 1.0, 0.01, "Above 1 turns loud parts down. Below 1 makes them louder. 1 does nothing."),
            num("mid_below", "Mid quiet line", "dB", -80.0, 0.0, -50.0, 0.1, "Sound quieter than this gets changed."),
            num("mid_below_ratio", "Mid quiet ratio", "x", 0.25, 100.0, 1.0, 0.01, "Above 1 lifts quiet parts. Below 1 pushes them down. 1 does nothing."),
            num("mid_attack", "Mid attack", "ms", 0.1, 1000.0, 20.0, 0.1, "How fast it reacts when the sound gets louder."),
            num("mid_release", "Mid release", "ms", 1.0, 3000.0, 280.0, 1.0, "How fast it lets go."),
            num("mid_out", "Mid output", "dB", -24.0, 24.0, 0.0, 0.1, "Level coming out of the band."),
            sw("high_on", "High on", true, "Lets this band change the level."),
            sw("high_solo", "High solo", false, "Hear only this band."),
            num("high_in", "High input", "dB", -24.0, 24.0, 0.0, 0.1, "Level going into the band."),
            num("high_above", "High loud line", "dB", -80.0, 0.0, -20.0, 0.1, "Sound louder than this gets changed."),
            num("high_above_ratio", "High loud ratio", "x", 0.25, 100.0, 1.0, 0.01, "Above 1 turns loud parts down. Below 1 makes them louder. 1 does nothing."),
            num("high_below", "High quiet line", "dB", -80.0, 0.0, -50.0, 0.1, "Sound quieter than this gets changed."),
            num("high_below_ratio", "High quiet ratio", "x", 0.25, 100.0, 1.0, 0.01, "Above 1 lifts quiet parts. Below 1 pushes them down. 1 does nothing."),
            num("high_attack", "High attack", "ms", 0.1, 1000.0, 12.0, 0.1, "How fast it reacts when the sound gets louder."),
            num("high_release", "High release", "ms", 1.0, 3000.0, 130.0, 1.0, "How fast it lets go."),
            num("high_out", "High output", "dB", -24.0, 24.0, 0.0, 0.1, "Level coming out of the band."),
        ],
    },
    Kind {
        id: "glue-compressor",
        name: "Glue Compressor",
        group: "Tools",
        about: "A mixing desk compressor that makes separate sounds sit together.",
        params: &[
            num("threshold", "Threshold", "dB", -60.0, 10.0, -10.0, 0.1, "Sound louder than this gets turned down."),
            pick("ratio", "Ratio", &["2 to 1", "4 to 1", "10 to 1"], 0.0, "How hard loud sound is held back."),
            pick("attack", "Attack", &["0.01 ms", "0.1 ms", "0.3 ms", "1 ms", "3 ms", "10 ms", "30 ms"], 3.0, "How fast it reacts."),
            pick("release", "Release", &["0.1 s", "0.2 s", "0.4 s", "0.6 s", "0.8 s", "1.2 s", "Auto"], 6.0, "How fast it lets go. Auto suits most sounds."),
            num("range", "Range", "dB", 0.0, 60.0, 60.0, 0.1, "The most it may turn sound down."),
            num("makeup", "Makeup", "dB", -20.0, 20.0, 0.0, 0.1, "Adds back the volume it took away."),
            sw("soft_clip", "Soft clip", false, "Rounds off peaks so nothing passes -0.5 dB."),
            num("sc_low_cut", "Ignore bass below", "Hz", 20.0, 500.0, 20.0, 1.0, "Stops bass from setting it off. 20 is off."),
            MIX,
        ],
    },
    Kind {
        id: "drum-buss",
        name: "Drum Buss",
        group: "Tools",
        about: "Drive, punch and deep boom for drums, all in one place.",
        params: &[
            num("trim", "Trim", "dB", -36.0, 12.0, 0.0, 0.1, "Level going in."),
            sw("comp", "Compressor", false, "Evens the drums out before the drive."),
            pick("type", "Drive type", &["Soft", "Medium", "Hard"], 0.0, "How rough the drive sounds."),
            num("drive", "Drive", "%", 0.0, 100.0, 20.0, 1.0, "Pushes the drums harder."),
            num("crunch", "Crunch", "%", 0.0, 100.0, 0.0, 1.0, "Adds bite to the mids and highs."),
            num("damp", "Damp", "Hz", 500.0, 20000.0, 20000.0, 10.0, "Turns down the top end above this."),
            num("transients", "Hits", "%", -100.0, 100.0, 0.0, 1.0, "Up sharpens each hit. Down softens it."),
            num("boom", "Boom", "%", 0.0, 100.0, 0.0, 1.0, "Adds a deep ringing low note under each hit."),
            num("boom_freq", "Boom note", "Hz", 30.0, 90.0, 50.0, 0.1, "How deep the boom is."),
            num("boom_decay", "Boom length", "ms", 50.0, 3000.0, 600.0, 1.0, "How long the boom rings."),
            MIX,
            num("output", "Output", "dB", -36.0, 36.0, 0.0, 0.1, "Final volume."),
        ],
    },
    Kind {
        id: "eq-three",
        name: "EQ Three",
        group: "Tools",
        about: "A DJ-style three-band control with a kill switch on each band.",
        params: &[
            num("low", "Low", "dB", -60.0, 6.0, 0.0, 0.1, "All the way down removes it completely."),
            num("mid", "Mid", "dB", -60.0, 6.0, 0.0, 0.1, "All the way down removes it completely."),
            num("high", "High", "dB", -60.0, 6.0, 0.0, 0.1, "All the way down removes it completely."),
            sw("low_on", "Low on", true, "Off cuts this band out."),
            sw("mid_on", "Mid on", true, "Off cuts this band out."),
            sw("high_on", "High on", true, "Off cuts this band out."),
            num("freq_low", "Low split", "Hz", 50.0, 2000.0, 250.0, 1.0, "Where low hands over to mid."),
            num("freq_high", "High split", "Hz", 400.0, 18000.0, 2500.0, 1.0, "Where mid hands over to high."),
            pick("slope", "Split", &["24 dB", "48 dB"], 0.0, "48 separates the bands more sharply."),
        ],
    },
    Kind {
        id: "auto-pan",
        name: "Auto Pan-Tremolo",
        group: "Fun",
        about: "Moves sound from side to side, or pulses its volume.",
        params: &[
            pick("mode", "Mode", &["Panning", "Tremolo", "Harmonic"], 0.0, "Harmonic pulses the lows and highs in turn."),
            num("amount", "Amount", "%", 0.0, 100.0, 50.0, 1.0, "How far it moves."),
            pick("wave", "Shape of movement", &WAVES, 0.0, "The path the movement follows."),
            num("rate", "Rate", "Hz", 0.02, 90.0, 1.0, 0.01, "Speed when not synced."),
            sw("sync", "Sync to tempo", false, "Times it in beats instead of hertz."),
            num("steps", "Beats", "sixteenths", 1.0, 64.0, 4.0, 1.0, "Length of one full move in sixteenth notes."),
            num("phase", "Left and right gap", "degrees", 0.0, 360.0, 180.0, 1.0, "How far the right side trails the left. Panning mode does not use it."),
            num("shape", "Chop", "%", 0.0, 100.0, 0.0, 1.0, "Turns a smooth move into an on and off chop."),
            sw("invert", "Flip", false, "Starts the move from the other side."),
        ],
    },
    Kind {
        id: "saturator",
        name: "Saturator",
        group: "Tools",
        about: "Warms or roughs up sound by bending its peaks.",
        params: &[
            num("drive", "Drive", "dB", -36.0, 36.0, 6.0, 0.1, "How hard the sound is pushed."),
            pick("curve", "Curve", &["Analog clip", "Soft sine", "Medium", "Hard", "Sine fold", "Digital clip", "Waveshaper"], 0.0, "The kind of bend."),
            num("depth", "Waveshaper depth", "%", 0.0, 100.0, 50.0, 1.0, "How far the waveshaper folds. Only that curve uses it."),
            sw("color", "Colour", false, "Pushes one part of the sound harder than the rest."),
            num("color_amount", "Colour amount", "dB", -24.0, 24.0, 6.0, 0.1, "How much harder."),
            num("color_freq", "Colour at", "Hz", 30.0, 18000.0, 1000.0, 1.0, "Which part of the sound."),
            num("color_width", "Colour width", "%", 0.0, 100.0, 50.0, 1.0, "How wide that part is."),
            pick("clip", "Ceiling", &["Off", "Soft", "Hard"], 0.0, "Stops the result from passing full level."),
            sw("dc", "Centre first", false, "Removes a constant offset before the bend."),
            sw("hq", "High quality", true, "Cleaner highs for a little more work."),
            num("output", "Output", "dB", -36.0, 36.0, 0.0, 0.1, "Final volume."),
            MIX,
        ],
    },
    Kind {
        id: "overdrive",
        name: "Overdrive",
        group: "Fun",
        about: "A guitar pedal style drive you can aim at one part of the sound.",
        params: &[
            num("freq", "Drive at", "Hz", 50.0, 20000.0, 1250.0, 1.0, "The part of the sound that gets driven."),
            num("width", "Width", "octaves", 0.5, 9.0, 6.5, 0.1, "How much around it gets driven too."),
            num("drive", "Drive", "%", 0.0, 100.0, 50.0, 1.0, "How hard it is pushed."),
            num("tone", "Tone", "%", 0.0, 100.0, 50.0, 1.0, "Darker or brighter."),
            num("dynamics", "Dynamics", "%", 0.0, 100.0, 50.0, 1.0, "High keeps loud and quiet apart. Low squashes them together."),
            num("mix", "Mix", "%", 0.0, 100.0, 50.0, 1.0, "How much of the effect you hear."),
        ],
    },
    Kind {
        id: "dynamic-tube",
        name: "Dynamic Tube",
        group: "Tools",
        about: "Valve warmth that follows how loud you are.",
        params: &[
            pick("tube", "Valve", &["A, clean", "B, warm", "C, rough"], 1.0, "Each valve breaks up differently."),
            num("drive", "Drive", "dB", -15.0, 30.0, 6.0, 0.1, "How hard the valve is pushed."),
            num("bias", "Bias", "%", 0.0, 100.0, 20.0, 1.0, "Pushes the valve off centre for more grit."),
            num("envelope", "Follow level", "%", -300.0, 300.0, 0.0, 1.0, "Lets loud sound move the bias."),
            num("attack", "Attack", "ms", 0.1, 500.0, 10.0, 0.1, "How fast it follows."),
            num("release", "Release", "ms", 1.0, 2000.0, 100.0, 1.0, "How fast it lets go."),
            num("tone", "Tone", "%", -100.0, 100.0, 0.0, 1.0, "Darker or brighter."),
            sw("hq", "High quality", false, "Cleaner highs for a little more work."),
            num("output", "Output", "dB", -36.0, 36.0, 0.0, 0.1, "Final volume."),
            MIX,
        ],
    },
    Kind {
        id: "redux",
        name: "Redux",
        group: "Fun",
        about: "Makes sound crunchy and old, like an early sampler.",
        params: &[
            num("rate", "Sample rate", "Hz", 20.0, 40000.0, 12000.0, 1.0, "Lower is crunchier."),
            num("jitter", "Jitter", "%", 0.0, 100.0, 0.0, 1.0, "Makes the timing uneven."),
            sw("pre", "Filter before", false, "Tames harsh tones going in."),
            sw("post", "Filter after", false, "Tames harsh tones coming out."),
            num("post_octave", "Filter after, shift", "octaves", -3.0, 3.0, 0.0, 0.1, "Moves that filter up or down."),
            num("bits", "Bits", "", 1.0, 16.0, 16.0, 0.1, "Fewer bits is rougher."),
            num("shape", "Shape", "%", 0.0, 100.0, 0.0, 1.0, "Keeps more detail in quiet sound."),
            num("dc_shift", "Shift", "%", -100.0, 100.0, 0.0, 1.0, "Moves the steps off centre. Changes the grit at low bits."),
            MIX,
        ],
    },
    Kind {
        id: "erosion",
        name: "Erosion",
        group: "Fun",
        about: "Adds a gritty digital edge by shaking the sound very fast.",
        params: &[
            num("freq", "Frequency", "Hz", 30.0, 18000.0, 5000.0, 1.0, "How fast it shakes."),
            num("amount", "Amount", "%", 0.0, 100.0, 30.0, 1.0, "How hard it shakes."),
            num("blend", "Noise", "%", 0.0, 100.0, 50.0, 1.0, "0 is a clean tone, 100 is noise."),
            num("width", "Noise width", "%", 0.0, 100.0, 50.0, 1.0, "Narrow is a whistle, wide is a hiss."),
            num("stereo", "Stereo", "%", 0.0, 100.0, 0.0, 1.0, "Shakes left and right differently."),
        ],
    },
    Kind {
        id: "vinyl-distortion",
        name: "Vinyl Distortion",
        group: "Fun",
        about: "The warp, pinch and crackle of an old record.",
        params: &[
            num("trace_drive", "Tracing drive", "%", 0.0, 100.0, 20.0, 1.0, "Warm distortion from the needle."),
            num("trace_freq", "Tracing at", "Hz", 50.0, 18000.0, 2000.0, 1.0, "Which part of the sound."),
            num("trace_q", "Tracing width", "Q", 0.1, 3.0, 0.7, 0.01, "High is narrow."),
            num("pinch_drive", "Pinch drive", "%", 0.0, 100.0, 0.0, 1.0, "Wider, brighter distortion."),
            num("pinch_freq", "Pinch at", "Hz", 50.0, 18000.0, 4000.0, 1.0, "Which part of the sound."),
            num("pinch_q", "Pinch width", "Q", 0.1, 3.0, 0.7, 0.01, "High is narrow."),
            pick("type", "Type", &["Soft", "Hard"], 0.0, "Soft like a record, hard like a cut master."),
            sw("stereo", "Stereo pinch", true, "Spreads the pinch across both sides."),
            num("crackle", "Crackle", "%", 0.0, 100.0, 10.0, 1.0, "How many pops you hear."),
            num("crackle_volume", "Crackle volume", "dB", -60.0, 0.0, -30.0, 0.1, "How loud they are. -60 is off."),
        ],
    },
    Kind {
        id: "filter-delay",
        name: "Filter Delay",
        group: "Fun",
        about: "Three separate echoes, each with its own filter, time and place.",
        params: &[
            sw("left_on", "Left echo on", true, "Turns this echo on."),
            sw("left_filter", "Left filter", true, "Thins the echo out to one part of the sound."),
            num("left_freq", "Left filter at", "Hz", 30.0, 18000.0, 600.0, 1.0, "Where the filter sits."),
            num("left_width", "Left filter width", "octaves", 0.5, 9.0, 3.0, 0.1, "How much around it gets through."),
            sw("left_sync", "Left Sync to tempo", true, "Times it in beats instead of milliseconds."),
            num("left_steps", "Left Beats", "sixteenths", 1.0, 16.0, 3.0, 1.0, "Length in sixteenth notes when synced."),
            num("left_time", "Left Time", "ms", 1.0, 2000.0, 300.0, 1.0, "Length when not synced."),
            num("left_feedback", "Left repeats", "%", 0.0, 95.0, 30.0, 1.0, "How much of the echo goes round again."),
            num("left_pan", "Left pan", "%", -100.0, 100.0, -100.0, 1.0, "Where the echo sits."),
            num("left_volume", "Left volume", "dB", -60.0, 12.0, -6.0, 0.1, "How loud the echo is."),
            sw("both_on", "Both echo on", true, "Turns this echo on."),
            sw("both_filter", "Both filter", true, "Thins the echo out to one part of the sound."),
            num("both_freq", "Both filter at", "Hz", 30.0, 18000.0, 1200.0, 1.0, "Where the filter sits."),
            num("both_width", "Both filter width", "octaves", 0.5, 9.0, 3.0, 0.1, "How much around it gets through."),
            sw("both_sync", "Both Sync to tempo", true, "Times it in beats instead of milliseconds."),
            num("both_steps", "Both Beats", "sixteenths", 1.0, 16.0, 4.0, 1.0, "Length in sixteenth notes when synced."),
            num("both_time", "Both Time", "ms", 1.0, 2000.0, 300.0, 1.0, "Length when not synced."),
            num("both_feedback", "Both repeats", "%", 0.0, 95.0, 30.0, 1.0, "How much of the echo goes round again."),
            num("both_pan", "Both pan", "%", -100.0, 100.0, 0.0, 1.0, "Where the echo sits."),
            num("both_volume", "Both volume", "dB", -60.0, 12.0, -6.0, 0.1, "How loud the echo is."),
            sw("right_on", "Right echo on", true, "Turns this echo on."),
            sw("right_filter", "Right filter", true, "Thins the echo out to one part of the sound."),
            num("right_freq", "Right filter at", "Hz", 30.0, 18000.0, 3000.0, 1.0, "Where the filter sits."),
            num("right_width", "Right filter width", "octaves", 0.5, 9.0, 3.0, 0.1, "How much around it gets through."),
            sw("right_sync", "Right Sync to tempo", true, "Times it in beats instead of milliseconds."),
            num("right_steps", "Right Beats", "sixteenths", 1.0, 16.0, 6.0, 1.0, "Length in sixteenth notes when synced."),
            num("right_time", "Right Time", "ms", 1.0, 2000.0, 300.0, 1.0, "Length when not synced."),
            num("right_feedback", "Right repeats", "%", 0.0, 95.0, 30.0, 1.0, "How much of the echo goes round again."),
            num("right_pan", "Right pan", "%", -100.0, 100.0, 100.0, 1.0, "Where the echo sits."),
            num("right_volume", "Right volume", "dB", -60.0, 12.0, -6.0, 0.1, "How loud the echo is."),
            num("dry", "Dry", "dB", -60.0, 6.0, 0.0, 0.1, "Your plain sound. -60 is off."),
        ],
    },
    Kind {
        id: "grain-delay",
        name: "Grain Delay",
        group: "Fun",
        about: "An echo chopped into tiny pieces that can be scattered and retuned.",
        params: &[
            sw("sync", "Sync to tempo", true, "Times it in beats instead of milliseconds."),
            num("steps", "Beats", "sixteenths", 1.0, 16.0, 3.0, 1.0, "Length in sixteenth notes when synced."),
            num("time", "Time", "ms", 1.0, 2000.0, 300.0, 1.0, "Length when not synced."),
            num("spray", "Spray", "ms", 0.0, 500.0, 0.0, 0.1, "Scatters the pieces in time."),
            num("freq", "Piece rate", "Hz", 1.0, 150.0, 60.0, 0.1, "How many pieces a second. Low is smoother."),
            num("pitch", "Pitch", "semitones", -36.0, 12.0, 0.0, 0.01, "Tunes the echo up or down."),
            num("random_pitch", "Random pitch", "semitones", 0.0, 24.0, 0.0, 0.01, "Tunes each piece differently."),
            num("feedback", "Repeats", "%", 0.0, 95.0, 30.0, 1.0, "How much of the echo goes round again."),
            num("mix", "Mix", "%", 0.0, 100.0, 35.0, 1.0, "How much of the effect you hear."),
        ],
    },
    Kind {
        id: "resonators",
        name: "Resonators",
        group: "Fun",
        about: "Five tuned strings that ring along with whatever plays.",
        params: &[
            sw("filter", "Filter", false, "Filters the sound before it hits the strings."),
            pick("filter_type", "Filter type", &["Low pass", "Band pass", "High pass", "Notch"], 0.0, "Which part gets through."),
            num("filter_freq", "Filter at", "Hz", 20.0, 20000.0, 1000.0, 1.0, "Where the filter sits."),
            pick("mode", "Mode", &["A", "B"], 0.0, "B rings an octave lower and hollower."),
            num("decay", "Decay", "ms", 10.0, 20000.0, 800.0, 1.0, "How long the strings ring."),
            sw("const", "Even decay", true, "Every string rings for the same time. Off lets high ones fade sooner."),
            num("color", "Brightness", "%", 0.0, 100.0, 80.0, 1.0, "How bright the ringing is."),
            num("width", "Width", "%", 0.0, 100.0, 100.0, 1.0, "Spreads the strings across both sides."),
            num("mix", "Mix", "%", 0.0, 100.0, 50.0, 1.0, "How much of the effect you hear."),
            sw("r1_on", "I on", true, "Turns this string on."),
            num("r1_note", "I note", "note", 12.0, 84.0, 48.0, 1.0, "The note it rings at. C3 (60) is middle C."),
            num("r1_fine", "I fine", "cents", -50.0, 50.0, 0.0, 1.0, "Small tuning changes."),
            num("r1_gain", "I volume", "dB", -36.0, 12.0, 0.0, 0.1, "How loud it rings."),
            sw("r2_on", "II on", true, "Turns this string on."),
            num("r2_note", "II from I", "semitones", -24.0, 24.0, 0.0, 1.0, "How far above or below string I it rings."),
            num("r2_fine", "II fine", "cents", -50.0, 50.0, 0.0, 1.0, "Small tuning changes."),
            num("r2_gain", "II volume", "dB", -36.0, 12.0, 0.0, 0.1, "How loud it rings."),
            sw("r3_on", "III on", true, "Turns this string on."),
            num("r3_note", "III from I", "semitones", -24.0, 24.0, 7.0, 1.0, "How far above or below string I it rings."),
            num("r3_fine", "III fine", "cents", -50.0, 50.0, 0.0, 1.0, "Small tuning changes."),
            num("r3_gain", "III volume", "dB", -36.0, 12.0, 0.0, 0.1, "How loud it rings."),
            sw("r4_on", "IV on", false, "Turns this string on."),
            num("r4_note", "IV from I", "semitones", -24.0, 24.0, 12.0, 1.0, "How far above or below string I it rings."),
            num("r4_fine", "IV fine", "cents", -50.0, 50.0, 0.0, 1.0, "Small tuning changes."),
            num("r4_gain", "IV volume", "dB", -36.0, 12.0, 0.0, 0.1, "How loud it rings."),
            sw("r5_on", "V on", false, "Turns this string on."),
            num("r5_note", "V from I", "semitones", -24.0, 24.0, 16.0, 1.0, "How far above or below string I it rings."),
            num("r5_fine", "V fine", "cents", -50.0, 50.0, 0.0, 1.0, "Small tuning changes."),
            num("r5_gain", "V volume", "dB", -36.0, 12.0, 0.0, 0.1, "How loud it rings."),
        ],
    },
    Kind {
        id: "corpus",
        name: "Corpus",
        group: "Fun",
        about: "Makes sound ring as if it hit a bar, drum, plate, string or pipe.",
        params: &[
            pick("type", "Object", &["Beam", "Marimba", "String", "Drum skin", "Plate", "Pipe", "Tube"], 0.0, "What the sound is hitting."),
            pick("quality", "Detail", &["Low", "Medium", "High"], 2.0, "More detail takes a little more work."),
            num("tune", "Tune", "Hz", 20.0, 2000.0, 220.0, 0.1, "The note the object rings at."),
            num("fine", "Fine", "cents", -50.0, 50.0, 0.0, 1.0, "Small tuning changes."),
            num("decay", "Decay", "ms", 10.0, 10000.0, 800.0, 1.0, "How long it rings."),
            num("material", "Material", "%", -100.0, 200.0, 60.0, 1.0, "High is wood, where high tones fade first. Low is glass."),
            num("bright", "Bright", "%", -100.0, 100.0, 0.0, 1.0, "Louder or quieter high tones."),
            num("inharm", "Stretch", "%", -30.0, 30.0, 0.0, 0.1, "Spreads its tones apart or squeezes them together."),
            num("opening", "Pipe opening", "%", 0.0, 100.0, 0.0, 1.0, "How open the far end of the pipe is."),
            num("ratio", "Plate shape", "x", 0.3, 3.0, 1.3, 0.01, "How long the plate is compared to its width."),
            num("hit", "Hit at", "%", 0.0, 100.0, 40.0, 1.0, "Where it gets hit. 100 is the middle."),
            num("pos_l", "Listen left", "%", 0.0, 100.0, 35.0, 1.0, "Where the left ear listens."),
            num("pos_r", "Listen right", "%", 0.0, 100.0, 60.0, 1.0, "Where the right ear listens."),
            num("spread", "Spread", "cents", 0.0, 50.0, 0.0, 0.1, "Tunes left and right slightly apart."),
            pick("lfo_wave", "Wobble shape", &WAVES, 0.0, "The path the wobble follows."),
            num("lfo_rate", "Wobble speed", "Hz", 0.02, 40.0, 1.0, 0.01, "How fast the tuning wobbles."),
            num("lfo_amount", "Wobble", "semitones", 0.0, 12.0, 0.0, 0.01, "How far the tuning wobbles."),
            num("gain", "Volume", "dB", -36.0, 36.0, 0.0, 0.1, "How loud the ringing is."),
            num("mix", "Mix", "%", 0.0, 100.0, 50.0, 1.0, "How much of the effect you hear."),
            num("low_cut", "Low cut", "Hz", 20.0, 5000.0, 20.0, 1.0, "Removes ringing below this."),
            num("high_cut", "High cut", "Hz", 200.0, 20000.0, 20000.0, 10.0, "Removes ringing above this."),
        ],
    },
    Kind {
        id: "shifter",
        name: "Shifter",
        group: "Fun",
        about: "Changes pitch, slides every tone by the same amount, or turns a voice robotic.",
        params: &[
            pick("mode", "Mode", &["Pitch", "Frequency", "Ring"], 0.0, "Pitch stays musical. Frequency and Ring sound metallic."),
            num("pitch", "Pitch", "semitones", -24.0, 24.0, 0.0, 1.0, "Pitch mode only."),
            num("fine", "Fine", "", -100.0, 100.0, 0.0, 1.0, "Cents in Pitch mode, hertz in the others."),
            num("window", "Smoothness", "ms", 10.0, 200.0, 60.0, 1.0, "Longer is smoother, shorter is tighter. Pitch mode only."),
            num("freq", "Frequency", "Hz", -5000.0, 5000.0, 100.0, 0.1, "How far tones slide. Frequency and Ring modes."),
            num("drive", "Ring drive", "dB", 0.0, 30.0, 0.0, 0.1, "Dirties Ring mode."),
            num("tone", "Tone", "Hz", 200.0, 20000.0, 20000.0, 10.0, "Removes top end above this."),
            sw("delay", "Echo", false, "Feeds the result round again, so it climbs or falls."),
            num("delay_time", "Echo time", "ms", 1.0, 980.0, 200.0, 1.0, "Time between repeats."),
            num("feedback", "Repeats", "%", 0.0, 95.0, 30.0, 1.0, "How much goes round again."),
            sw("wide", "Wide", false, "Moves the right side the opposite way."),
            pick("lfo_wave", "Wobble shape", &WAVES, 0.0, "The path the wobble follows."),
            num("lfo_rate", "Wobble speed", "Hz", 0.02, 40.0, 1.0, 0.01, "How fast it wobbles."),
            num("lfo_amount", "Wobble", "%", -100.0, 100.0, 0.0, 1.0, "How far it wobbles."),
            num("env_amount", "Follow level", "%", -100.0, 100.0, 0.0, 1.0, "Lets loud sound move the pitch."),
            num("attack", "Attack", "ms", 0.1, 500.0, 10.0, 0.1, "How fast it follows."),
            num("release", "Release", "ms", 1.0, 2000.0, 150.0, 1.0, "How fast it lets go."),
            MIX,
        ],
    },
    Kind {
        id: "vocoder",
        name: "Vocoder",
        group: "Fun",
        about: "Makes another sound talk with your voice.",
        params: &[
            pick("carrier", "Sound that talks", &["Noise", "Another track", "Your voice", "Tuned synth"], 3.0, "Tuned synth follows the pitch of your voice."),
            num("note", "Synth pitch", "semitones", -24.0, 24.0, 0.0, 1.0, "Tunes the synth away from your voice."),
            pick("filters", "Filters", &["Precise", "Retro"], 0.0, "Retro is looser and warmer."),
            num("bands", "Bands", "", 4.0, 40.0, 20.0, 1.0, "More bands is clearer speech."),
            num("low", "Lowest band", "Hz", 40.0, 1000.0, 90.0, 1.0, "Where the bands start."),
            num("high", "Highest band", "Hz", 1000.0, 16000.0, 9000.0, 1.0, "Where the bands end."),
            num("width", "Band width", "%", 10.0, 200.0, 100.0, 1.0, "Narrow whistles, wide blurs."),
            num("gate", "Gate", "dB", -90.0, 0.0, -80.0, 0.1, "Ignores sound quieter than this."),
            num("depth", "Depth", "%", 0.0, 200.0, 100.0, 1.0, "How strongly your voice shapes it."),
            sw("enhance", "Enhance", false, "Evens the other sound out so words come through."),
            num("unvoiced", "S and T sounds", "%", 0.0, 100.0, 30.0, 1.0, "Adds noise for sounds with no pitch."),
            num("sens", "S and T catch", "%", 0.0, 100.0, 60.0, 1.0, "How easily those sounds are noticed."),
            num("attack", "Attack", "ms", 0.1, 200.0, 3.0, 0.1, "How fast it follows your voice."),
            num("release", "Release", "ms", 1.0, 2000.0, 40.0, 1.0, "How long each sound hangs on."),
            num("formant", "Formant", "semitones", -24.0, 24.0, 0.0, 0.1, "Makes the talker sound bigger or smaller."),
            sw("stereo", "Stereo voice", false, "Follows left and right separately."),
            num("level", "Level", "dB", -24.0, 24.0, 0.0, 0.1, "How loud the result is."),
            MIX,
        ],
    },
    Kind {
        id: "amp",
        name: "Amp",
        group: "Fun",
        about: "Seven guitar and bass amps. Put Cabinet after it for the speaker.",
        params: &[
            pick("model", "Amp", &MODELS, 0.0, "Which amp you play through."),
            num("gain", "Gain", "", 0.0, 10.0, 5.0, 0.1, "How hard the amp is driven."),
            num("bass", "Bass", "", 0.0, 10.0, 5.0, 0.1, "Low end."),
            num("middle", "Middle", "", 0.0, 10.0, 5.0, 0.1, "Middle."),
            num("treble", "Treble", "", 0.0, 10.0, 5.0, 0.1, "Top end."),
            num("presence", "Presence", "", 0.0, 10.0, 5.0, 0.1, "Bite after the last stage."),
            num("volume", "Volume", "", 0.0, 10.0, 5.0, 0.1, "Pushes the last stage, so high settings add grit too."),
            sw("dual", "Stereo", false, "Gives left and right an amp each. Uses twice the work."),
            MIX,
        ],
    },
    Kind {
        id: "cabinet",
        name: "Cabinet",
        group: "Fun",
        about: "The speaker box and microphone that make an amp sound like a record.",
        params: &[
            pick("speaker", "Speakers", &SPEAKERS, 2.0, "How many speakers, and how big in inches."),
            pick("mic", "Microphone spot", &MICS, 0.0, "To the side is darker. Far adds some room."),
            pick("mic_type", "Microphone", &["Condenser", "Dynamic"], 1.0, "Condenser is open, dynamic is punchy."),
            sw("dual", "Stereo", false, "Gives left and right a box each."),
            num("output", "Level", "dB", -24.0, 24.0, 0.0, 0.1, "How loud the result is."),
            MIX,
        ],
    },
    Kind {
        id: "roar",
        name: "Roar",
        group: "Fun",
        about: "Three stages of distortion with filters, feedback and moving settings.",
        params: &[
            num("drive", "Drive", "dB", -24.0, 48.0, 0.0, 0.1, "Level going in."),
            num("tone", "Tone", "%", -100.0, 100.0, 0.0, 1.0, "Tips the balance towards the bottom or the top before the stages."),
            num("tone_freq", "Tone pivot", "Hz", 50.0, 10000.0, 800.0, 1.0, "The point it tips around."),
            sw("hq", "Smoother", false, "Cleaner top end for more work."),
            pick("route", "Path", &ROUTES, 0.0, "How the stages are joined."),
            num("blend", "Blend", "%", 0.0, 100.0, 50.0, 1.0, "Balance of the two stages on Parallel, and of the repeats on Delay."),
            num("split_low", "Low split", "Hz", 20.0, 2000.0, 200.0, 1.0, "Where stage 1 hands over to stage 2 on Three bands."),
            num("split_high", "High split", "Hz", 200.0, 18000.0, 2500.0, 1.0, "Where stage 2 hands over to stage 3 on Three bands."),
            num("fb_width", "Feedback width", "octaves", 0.2, 6.0, 2.0, 0.1, "How much of the sound goes round again."),
            pick("shape1", "Stage 1 sound", &SHAPES, 0.0, "How stage 1 bends the sound."),
            num("amount1", "Stage 1 amount", "%", 0.0, 100.0, 30.0, 1.0, "How hard stage 1 bends it. 0 leaves it alone."),
            num("bias1", "Stage 1 lean", "%", -100.0, 100.0, 0.0, 1.0, "Bends one side more than the other."),
            pick("filter1", "Stage 1 filter", &FILTERS, 0.0, "The filter that goes with stage 1."),
            num("freq1", "Stage 1 filter pitch", "Hz", 20.0, 20000.0, 1000.0, 1.0, "Where that filter works."),
            num("res1", "Stage 1 filter ring", "%", 0.0, 100.0, 20.0, 1.0, "How much it rings. On Morph it picks the filter's shape."),
            sw("pre1", "Stage 1 filter first", false, "Filters before bending instead of after."),
            num("level1", "Stage 1 level", "dB", -36.0, 12.0, 0.0, 0.1, "How loud stage 1 is."),
            pick("shape2", "Stage 2 sound", &SHAPES, 4.0, "How stage 2 bends the sound."),
            num("amount2", "Stage 2 amount", "%", 0.0, 100.0, 30.0, 1.0, "How hard stage 2 bends it. 0 leaves it alone."),
            num("bias2", "Stage 2 lean", "%", -100.0, 100.0, 0.0, 1.0, "Bends one side more than the other."),
            pick("filter2", "Stage 2 filter", &FILTERS, 0.0, "The filter that goes with stage 2."),
            num("freq2", "Stage 2 filter pitch", "Hz", 20.0, 20000.0, 1000.0, 1.0, "Where that filter works."),
            num("res2", "Stage 2 filter ring", "%", 0.0, 100.0, 20.0, 1.0, "How much it rings. On Morph it picks the filter's shape."),
            sw("pre2", "Stage 2 filter first", false, "Filters before bending instead of after."),
            num("level2", "Stage 2 level", "dB", -36.0, 12.0, 0.0, 0.1, "How loud stage 2 is."),
            pick("shape3", "Stage 3 sound", &SHAPES, 1.0, "How stage 3 bends the sound."),
            num("amount3", "Stage 3 amount", "%", 0.0, 100.0, 30.0, 1.0, "How hard stage 3 bends it. 0 leaves it alone."),
            num("bias3", "Stage 3 lean", "%", -100.0, 100.0, 0.0, 1.0, "Bends one side more than the other."),
            pick("filter3", "Stage 3 filter", &FILTERS, 0.0, "The filter that goes with stage 3."),
            num("freq3", "Stage 3 filter pitch", "Hz", 20.0, 20000.0, 4000.0, 1.0, "Where that filter works."),
            num("res3", "Stage 3 filter ring", "%", 0.0, 100.0, 20.0, 1.0, "How much it rings. On Morph it picks the filter's shape."),
            sw("pre3", "Stage 3 filter first", false, "Filters before bending instead of after."),
            num("level3", "Stage 3 level", "dB", -36.0, 12.0, 0.0, 0.1, "How loud stage 3 is."),
            num("feedback", "Feedback", "%", 0.0, 100.0, 0.0, 1.0, "Sends the result round again. High settings howl."),
            pick("fb_mode", "Feedback time by", &TIMES, 0.0, "Free time, in step with the tempo, or tuned to a note."),
            num("fb_time", "Feedback time", "ms", 0.5, 1000.0, 50.0, 0.1, "How long it takes to come round."),
            num("fb_sixteenths", "Feedback sixteenths", "", 1.0, 16.0, 2.0, 1.0, "The same, in sixteenth notes."),
            num("fb_note", "Feedback note", "note", 24.0, 96.0, 48.0, 1.0, "The note it rings at. C3 (60) is middle C."),
            num("fb_freq", "Feedback pitch", "Hz", 20.0, 16000.0, 800.0, 1.0, "The middle of the sound that goes round."),
            sw("fb_invert", "Flip feedback", false, "Turns it upside down, for a hollower ring."),
            num("squeeze", "Squeeze", "%", 0.0, 100.0, 0.0, 1.0, "Evens out loud and quiet at the end."),
            sw("squeeze_cut", "Squeeze ignores bass", false, "Stops low notes from pushing everything down."),
            pick("wave1", "Wave 1 shape", &WAVES, 0.0, "The path wave 1 follows."),
            num("wave1_rate", "Wave 1 speed", "Hz", 0.02, 40.0, 1.0, 0.01, "How fast it moves."),
            pick("wave1_to", "Wave 1 moves", &TARGETS, 0.0, "The setting it moves."),
            num("wave1_amount", "Wave 1 amount", "%", -100.0, 100.0, 0.0, 1.0, "How far it moves it."),
            pick("wave2", "Wave 2 shape", &WAVES, 0.0, "The path wave 2 follows."),
            num("wave2_rate", "Wave 2 speed", "Hz", 0.02, 40.0, 0.25, 0.01, "How fast it moves."),
            pick("wave2_to", "Wave 2 moves", &TARGETS, 0.0, "The setting it moves."),
            num("wave2_amount", "Wave 2 amount", "%", -100.0, 100.0, 0.0, 1.0, "How far it moves it."),
            num("follow_attack", "Follow attack", "ms", 0.1, 500.0, 10.0, 0.1, "How fast it follows how loud you are."),
            num("follow_release", "Follow release", "ms", 1.0, 2000.0, 150.0, 1.0, "How fast it lets go."),
            pick("follow_to", "Follow moves", &TARGETS, 0.0, "The setting that loud sound moves."),
            num("follow_amount", "Follow amount", "%", -100.0, 100.0, 0.0, 1.0, "How far it moves it."),
            num("random_rate", "Random speed", "Hz", 0.02, 100.0, 5.0, 0.01, "How fast the random movement is."),
            pick("random_to", "Random moves", &TARGETS, 0.0, "The setting it moves."),
            num("random_amount", "Random amount", "%", -100.0, 100.0, 0.0, 1.0, "How far it moves it."),
            num("output", "Level", "dB", -36.0, 24.0, 0.0, 0.1, "How loud the result is."),
            MIX,
        ],
    },
    Kind {
        id: "spectral-resonator",
        name: "Spectral Resonator",
        group: "Fun",
        about: "Makes any sound ring at the notes of a pitch you choose.",
        params: &[
            num("freq", "Pitch", "Hz", 20.0, 2000.0, 110.0, 0.1, "The lowest note that rings."),
            num("harmonics", "Overtones", "", 1.0, 128.0, 48.0, 1.0, "How many notes ring above it."),
            num("stretch", "Stretch", "%", -90.0, 100.0, 0.0, 1.0, "Pushes the overtones apart, like a bell, or together."),
            num("decay", "Ring time", "ms", 10.0, 10000.0, 800.0, 1.0, "How long it rings."),
            num("high_damp", "Dull the top", "%", 0.0, 100.0, 20.0, 1.0, "Makes high notes die sooner."),
            num("low_damp", "Thin the bottom", "%", 0.0, 100.0, 0.0, 1.0, "Makes low notes die sooner."),
            pick("voices", "Voices", &VOICES, 0.0, "Copies of every note, for a thicker sound."),
            num("detune", "Spread", "cents", 0.0, 50.0, 10.0, 0.1, "How far apart the copies are tuned."),
            pick("move", "Movement", &MODS, 0.0, "How the notes move while they ring."),
            num("move_amount", "Movement amount", "%", 0.0, 100.0, 50.0, 1.0, "How far they move."),
            num("move_rate", "Movement speed", "Hz", 0.05, 10.0, 1.0, 0.01, "How fast they move."),
            num("input", "Send", "dB", -60.0, 24.0, 0.0, 0.1, "How much sound sets it ringing. All the way down lets it ring out."),
            num("output", "Level", "dB", -24.0, 24.0, 0.0, 0.1, "How loud the ringing is."),
            num("mix", "Mix", "%", 0.0, 100.0, 50.0, 1.0, "How much of the effect you hear. 0 is your plain voice."),
        ],
    },
    Kind {
        id: "spectral-time",
        name: "Spectral Time",
        group: "Fun",
        about: "Holds a moment of sound for as long as you like, and echoes each part of it at its own time.",
        params: &[
            pick("freeze", "Hold", &FREEZES, 0.0, "Hold keeps one moment. Refresh takes a new one over and over."),
            num("every", "Refresh every", "ms", 20.0, 4000.0, 500.0, 1.0, "How often Refresh takes a new moment."),
            num("fade_in", "Fade in", "ms", 0.0, 4000.0, 50.0, 1.0, "How slowly a held moment comes in."),
            num("fade_out", "Fade out", "ms", 0.0, 8000.0, 200.0, 1.0, "How slowly it leaves."),
            sw("delay", "Echo", true, "Turns the echo on."),
            num("time", "Echo time", "ms", 10.0, 2000.0, 300.0, 1.0, "Time between repeats."),
            num("feedback", "Repeats", "%", 0.0, 95.0, 40.0, 1.0, "How much goes round again."),
            num("shift", "Shift", "Hz", -1000.0, 1000.0, 0.0, 1.0, "Moves every repeat up or down."),
            num("tilt", "Tilt", "%", -100.0, 100.0, 0.0, 1.0, "Makes high sound arrive later than low, or sooner."),
            num("spray", "Spray", "ms", 0.0, 500.0, 0.0, 1.0, "Scatters when each part of the sound arrives."),
            num("mask", "Mask", "%", 0.0, 100.0, 0.0, 1.0, "How much of the sound skips the echo."),
            num("blend", "Echo blend", "%", 0.0, 100.0, 50.0, 1.0, "Balance between the sound and its echo."),
            pick("size", "Detail", &SIZES, 2.0, "Finer holds pitch better but adds delay."),
            num("output", "Level", "dB", -24.0, 24.0, 0.0, 0.1, "How loud the result is."),
            MIX,
        ],
    },
    Kind {
        id: "hybrid-reverb",
        name: "Hybrid Reverb",
        group: "Fun",
        about: "A recorded space and a live one, blended. Use the built-in rooms or your own recording.",
        params: &[
            pick("routing", "Order", &ROUTINGS, 0.0, "How the recorded and live halves are joined."),
            num("send", "Send", "dB", -36.0, 12.0, 0.0, 0.1, "How much sound goes into the reverb."),
            num("predelay", "Wait", "ms", 0.0, 500.0, 10.0, 0.1, "Time before the reverb starts."),
            sw("predelay_sync", "Wait in time", false, "Set the wait in beats rather than milliseconds."),
            num("predelay_steps", "Wait steps", "", 1.0, 16.0, 1.0, 1.0, "The wait in sixteenth notes."),
            num("feedback", "Wait repeats", "%", 0.0, 95.0, 0.0, 1.0, "Feeds the wait back into itself, so the reverb repeats."),
            pick("room", "Room", &ROOMS, 3.0, "The recorded space. Your own recording replaces it."),
            num("room_attack", "Room fade in", "ms", 0.0, 1000.0, 0.0, 1.0, "How slowly the recorded space swells."),
            num("room_decay", "Room length", "s", 0.02, 20.0, 20.0, 0.01, "Shortens the recorded space. 20 leaves it as it is."),
            num("room_size", "Room size", "%", 20.0, 500.0, 100.0, 1.0, "Squeezes or stretches the recorded space."),
            pick("algorithm", "Live space", &ALGORITHMS, 0.0, "The character of the live half."),
            num("decay", "Decay", "s", 0.1, 60.0, 2.5, 0.01, "How long the live half rings."),
            num("size", "Size", "%", 10.0, 300.0, 100.0, 1.0, "How big the live space is."),
            num("damping", "Damping", "%", 0.0, 100.0, 30.0, 1.0, "How fast the highs die away."),
            num("diffusion", "Smear", "%", 0.0, 100.0, 85.0, 1.0, "Blurs separate echoes into a wash."),
            num("modulation", "Movement", "%", 0.0, 100.0, 25.0, 1.0, "A slow drift that stops the tail sounding metallic."),
            num("bass", "Bass length", "x", 0.1, 4.0, 1.0, 0.01, "How long the lows ring next to the rest."),
            num("bass_hz", "Bass below", "Hz", 50.0, 1000.0, 250.0, 1.0, "Where the lows start."),
            num("distance", "Distance", "%", 0.0, 100.0, 75.0, 1.0, "Low is close, with clear first bounces. High is all tail."),
            num("shimmer", "Shimmer", "%", 0.0, 100.0, 50.0, 1.0, "How much each repeat changes pitch. Shimmer only."),
            num("shimmer_pitch", "Shimmer pitch", "st", -12.0, 12.0, 12.0, 1.0, "How far each repeat moves. Shimmer only."),
            num("tide", "Tide", "%", 0.0, 100.0, 60.0, 1.0, "How far the tail's tone sweeps. Tides only."),
            num("tide_rate", "Tide speed", "Hz", 0.01, 10.0, 0.25, 0.01, "How fast it sweeps. Tides only."),
            pick("tide_wave", "Tide shape", &WAVES, 0.0, "The shape of the sweep. Tides only."),
            num("tide_phase", "Tide spread", "\u{b0}", 0.0, 360.0, 90.0, 1.0, "How far the right side trails the left. Tides only."),
            sw("freeze", "Freeze", false, "Holds the live tail for ever."),
            sw("freeze_in", "Add while frozen", false, "Lets new sound join the held tail."),
            num("blend", "Blend", "%", 0.0, 100.0, 50.0, 1.0, "Low is the recorded half, high is the live half."),
            sw("eq", "Tone", false, "Shapes the reverb's tone."),
            sw("eq_first", "Tone before live", false, "Shapes what goes into the live half instead of what comes out."),
            pick("low_type", "Low band", &EDGES, 0.0, "Cut removes the lows, shelf turns them up or down."),
            num("low_hz", "Low", "Hz", 20.0, 2000.0, 100.0, 1.0, "Where the low band ends."),
            num("low_db", "Low level", "dB", -18.0, 18.0, 0.0, 0.1, "Used when the low band is a shelf."),
            num("bell1_hz", "Bell 1", "Hz", 50.0, 18000.0, 500.0, 1.0, "The middle of the first bell."),
            num("bell1_db", "Bell 1 level", "dB", -18.0, 18.0, 0.0, 0.1, "Turns the first bell up or down."),
            num("bell1_q", "Bell 1 width", "Q", 0.1, 10.0, 0.7, 0.01, "Higher is narrower."),
            num("bell2_hz", "Bell 2", "Hz", 50.0, 18000.0, 3000.0, 1.0, "The middle of the second bell."),
            num("bell2_db", "Bell 2 level", "dB", -18.0, 18.0, 0.0, 0.1, "Turns the second bell up or down."),
            num("bell2_q", "Bell 2 width", "Q", 0.1, 10.0, 0.7, 0.01, "Higher is narrower."),
            pick("high_type", "High band", &EDGES, 0.0, "Cut removes the highs, shelf turns them up or down."),
            num("high_hz", "High", "Hz", 200.0, 20000.0, 10000.0, 1.0, "Where the high band starts."),
            num("high_db", "High level", "dB", -18.0, 18.0, 0.0, 0.1, "Used when the high band is a shelf."),
            pick("vintage", "Vintage", &VINTAGE, 0.0, "The grit of early digital reverbs."),
            sw("bass_mono", "Bass in the middle", false, "Keeps the reverb's lows centred."),
            num("width", "Width", "%", 0.0, 200.0, 100.0, 1.0, "0 is mono, 200 is extra wide."),
            num("mix", "Mix", "%", 0.0, 100.0, 35.0, 1.0, "How much reverb you hear. 100 is reverb alone."),
        ],
    },
    Kind {
        id: eq100::KIND,
        name: "EQ Hundred",
        group: "Voice",
        about: "An EQ with up to 100 bands, each any shape and on any side. Bands that are off cost nothing.",
        params: HUNDRED,
    },
    Kind {
        id: "voice-cleaner",
        name: "Voice Cleaner",
        group: "Voice",
        about: "Takes fans, hiss and hum out from behind a voice. It learns the noise by itself in a second or two.",
        params: &[
            num("amount", "Reduce by", "dB", 0.0, 40.0, 18.0, 0.5, "How far the noise is turned down. Lower sounds more natural."),
            num("strength", "Strength", "%", 0.0, 100.0, 50.0, 1.0, "Higher treats more of the sound as noise. Turn it down if words sound thin."),
            num("pauses", "Quieter pauses", "dB", 0.0, 40.0, 6.0, 0.5, "Turns the gaps between words down further."),
            sw("learn", "Keep learning", true, "Follows the noise as it changes. Off keeps what it has learned."),
            num("learn_s", "Learning time", "s", 0.5, 10.0, 2.0, 0.1, "How far back it looks. Use longer for singing, so held notes are safe."),
            num("rumble", "Rumble cut", "Hz", 20.0, 300.0, 70.0, 1.0, "Removes everything under this. 20 is off."),
            num("ess", "Soften S sounds", "dB", 0.0, 18.0, 0.0, 0.5, "The most a sharp S is turned down."),
            pick("detail", "Detail", &DETAIL, 1.0, "Finer cleans better but adds more delay."),
            sw("listen", "Hear the noise", false, "Plays only what is being removed. If you hear words, use less strength."),
            num("output", "Output", "dB", -24.0, 24.0, 0.0, 0.1, "Level after the cleaning."),
            MIX,
        ],
    },
    Kind {
        id: "spectrum",
        name: "Spectrum",
        group: "Tools",
        about: "Shows how loud every pitch is. The sound passes through untouched.",
        params: &[
            pick("block", "Detail", &BLOCKS, 2.0, "More tells low notes apart better but reacts slower."),
            pick("side", "Listen to", &SIDES, 0.0, "Which side of the sound is shown."),
            num("every", "Redraw", "ms", 20.0, 1000.0, 40.0, 1.0, "Time between pictures."),
            num("smooth", "Smooth", "", 1.0, 20.0, 2.0, 1.0, "How many pictures are blended together."),
            pick("scale", "Spacing", &SPACINGS, 0.0, "Musical gives every octave the same room. Notes marks each C."),
            pick("view", "Draw as", &VIEWS, 0.0, "A line or bars."),
            sw("hold", "Show peaks", false, "Also draws the loudest each pitch has been."),
            sw("auto", "Fit height", true, "Moves the picture up and down to follow the sound."),
            num("top", "Top", "dB", -60.0, 20.0, 0.0, 1.0, "The loudest level shown when Fit height is off."),
            num("bottom", "Bottom", "dB", -150.0, -70.0, -90.0, 1.0, "The quietest level shown when Fit height is off."),
        ],
    },
    Kind {
        id: "tuner",
        name: "Tuner",
        group: "Tools",
        about: "Shows which note is playing and how far out of tune it is.",
        params: &[
            sw("mute", "Silent", false, "Nobody hears you while you tune."),
            num("reference", "A is", "Hz", 410.0, 480.0, 440.0, 0.1, "The pitch of the A above middle C."),
            num("close", "In tune within", "cents", 0.5, 20.0, 3.0, 0.5, "How close counts as in tune."),
            pick("view", "Show as", &TUNER_VIEWS, 0.0, "A needle, moving stripes that stand still in tune, or the last few seconds."),
            pick("names", "Black notes", &SPELLINGS, 0.0, "Write them as sharps or flats."),
        ],
    },
    Kind {
        id: "lfo",
        name: "LFO",
        group: "Tools",
        about: "Moves other devices' settings up and down in a steady wave.",
        params: &[
            pick("shape", "Shape", &WAVES, 0.0, "The wave it follows."),
            sw("sync", "In time", false, "Keeps to the song's tempo."),
            num("rate", "Speed", "Hz", 0.01, 40.0, 1.0, 0.01, "Waves per second when In time is off."),
            pick("length", "Length", &LENGTHS, 5.0, "How long one wave takes when In time is on."),
            num("depth", "Depth", "%", 0.0, 100.0, 100.0, 1.0, "How far it moves."),
            num("offset", "Shift", "%", -50.0, 50.0, 0.0, 1.0, "Moves the whole wave up or down."),
            num("phase", "Start", "°", 0.0, 360.0, 0.0, 1.0, "Where in the wave it begins."),
            num("jitter", "Jitter", "%", 0.0, 100.0, 0.0, 1.0, "Adds a random shake."),
            num("smooth", "Smooth", "ms", 0.0, 1000.0, 5.0, 1.0, "Rounds off sudden jumps."),
        ],
    },
    Kind {
        id: "envelope-follower",
        name: "Envelope Follower",
        group: "Tools",
        about: "Moves other devices' settings with the loudness of this sound.",
        params: &[
            num("gain", "Boost", "dB", -24.0, 48.0, 0.0, 0.5, "Turns the sound up before it is measured. Nobody hears this."),
            num("rise", "Rise", "ms", 0.0, 1000.0, 10.0, 0.5, "How fast it goes up when the sound gets louder."),
            num("fall", "Fall", "ms", 0.0, 5000.0, 200.0, 1.0, "How fast it comes down when the sound gets quieter."),
            num("delay", "Delay", "ms", 0.0, 500.0, 0.0, 1.0, "How long it waits before it moves."),
        ],
    },
    Kind {
        id: "shaper",
        name: "Shaper",
        group: "Tools",
        about: "Moves other devices' settings along a line you draw.",
        params: &[
            sw("sync", "In time", true, "Keeps to the song's tempo."),
            num("rate", "Speed", "Hz", 0.01, 40.0, 1.0, 0.01, "Times round per second when In time is off."),
            pick("length", "Length", &LENGTHS, 5.0, "How long one time round takes when In time is on."),
            pick("join", "Lines", &JOINS, 0.0, "How the points are joined."),
            num("smooth", "Smooth", "ms", 0.0, 1000.0, 5.0, 1.0, "Rounds off sudden jumps."),
            num("p1", "Point 1", "%", 0.0, 100.0, 0.0, 1.0, "Height of this point."),
            num("p2", "Point 2", "%", 0.0, 100.0, 50.0, 1.0, "Height of this point."),
            num("p3", "Point 3", "%", 0.0, 100.0, 100.0, 1.0, "Height of this point."),
            num("p4", "Point 4", "%", 0.0, 100.0, 50.0, 1.0, "Height of this point."),
            num("p5", "Point 5", "%", 0.0, 100.0, 0.0, 1.0, "Height of this point."),
            num("p6", "Point 6", "%", 0.0, 100.0, 50.0, 1.0, "Height of this point."),
            num("p7", "Point 7", "%", 0.0, 100.0, 100.0, 1.0, "Height of this point."),
            num("p8", "Point 8", "%", 0.0, 100.0, 50.0, 1.0, "Height of this point."),
        ],
    },
];

macro_rules! hundred {
    ($($n:literal)*) => {
        &[
            $(
                sw(concat!("b", $n, "on"), concat!("Band ", $n, " on"), false, concat!("Puts band ", $n, " to work.")),
                pick(concat!("b", $n, "type"), concat!("Band ", $n, " shape"), &eq100::SHAPES, 3.0, concat!("The kind of cut or boost band ", $n, " makes.")),
                num(concat!("b", $n, "freq"), concat!("Band ", $n, " at"), "Hz", 20.0, 20000.0, 1000.0, 1.0, concat!("Where band ", $n, " sits.")),
                num(concat!("b", $n, "gain"), concat!("Band ", $n, " dB"), "dB", -15.0, 15.0, 0.0, 0.1, concat!("How much band ", $n, " turns it down or up.")),
                num(concat!("b", $n, "q"), concat!("Band ", $n, " sharpness"), "Q", 0.1, 20.0, 1.0, 0.01, concat!("How narrow band ", $n, " is. High is a pin, low is broad.")),
                pick(concat!("b", $n, "route"), concat!("Band ", $n, " channels"), &eq100::CHANNELS, 0.0, concat!("Which sound band ", $n, " changes: both sides, left only, right only, or the middle or the sides of the stereo sound.")),
            )*
            num("out", "Output", "dB", -12.0, 12.0, 0.0, 0.1, "The level coming out, to match before and after."),
        ]
    };
}

static HUNDRED: &[P] = hundred! {
    1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31 32 33 34 35 36 37 38 39 40
    41 42 43 44 45 46 47 48 49 50 51 52 53 54 55 56 57 58 59 60 61 62 63 64 65 66 67 68 69 70 71 72 73 74 75 76 77
    78 79 80 81 82 83 84 85 86 87 88 89 90 91 92 93 94 95 96 97 98 99 100
};

/// A ready-made sound: an effect with some settings changed.
#[derive(Serialize, Debug, Clone, Copy)]
pub struct Preset {
    pub kind: &'static str,
    pub name: &'static str,
    pub set: &'static [(&'static str, f32)],
}

pub static PRESETS: &[Preset] = &[Preset {
    kind: "multiband-dynamics",
    name: "Loud and dense (OTT style)",
    set: &[
        ("split_low", 90.0),
        ("low_in", 5.0), ("low_above", -34.0), ("low_above_ratio", 60.0), ("low_below", -41.0), ("low_below_ratio", 4.0), ("low_out", 10.0),
        ("mid_in", 5.0), ("mid_above", -30.0), ("mid_above_ratio", 60.0), ("mid_below", -42.0), ("mid_below_ratio", 4.0), ("mid_out", 6.0),
        ("high_in", 5.0), ("high_above", -35.0), ("high_above_ratio", 100.0), ("high_below", -41.0), ("high_below_ratio", 4.0), ("high_out", 10.0),
    ],
},
    Preset { kind: "voice-cleaner", name: "Just the fan", set: &[("amount", 12.0), ("strength", 40.0), ("pauses", 0.0)] },
    Preset { kind: "voice-cleaner", name: "Podcast", set: &[("amount", 18.0), ("pauses", 10.0), ("rumble", 80.0), ("ess", 4.0)] },
    Preset { kind: "voice-cleaner", name: "Noisy room", set: &[("amount", 28.0), ("strength", 65.0), ("pauses", 15.0), ("rumble", 100.0), ("detail", 2.0)] },
    Preset { kind: "voice-cleaner", name: "Singing", set: &[("amount", 12.0), ("pauses", 0.0), ("learn_s", 8.0), ("detail", 2.0)] },
    Preset { kind: "hybrid-reverb", name: "Small real room", set: &[("routing", 3.0), ("room", 0.0), ("predelay", 0.0), ("mix", 25.0)] },
    Preset { kind: "hybrid-reverb", name: "Vocal plate", set: &[("routing", 3.0), ("room", 5.0), ("predelay", 25.0), ("eq", 1.0), ("low_hz", 220.0), ("mix", 25.0)] },
    Preset { kind: "hybrid-reverb", name: "Cathedral", set: &[("routing", 1.0), ("room", 4.0), ("decay", 6.0), ("size", 180.0), ("predelay", 35.0), ("mix", 40.0)] },
    Preset { kind: "hybrid-reverb", name: "Shimmer cloud", set: &[("routing", 2.0), ("algorithm", 2.0), ("decay", 8.0), ("distance", 100.0), ("shimmer", 55.0), ("mix", 45.0)] },
    Preset { kind: "hybrid-reverb", name: "Slow tides", set: &[("algorithm", 3.0), ("decay", 7.0), ("blend", 80.0), ("tide", 80.0), ("tide_rate", 0.12), ("mix", 45.0)] },
    Preset { kind: "hybrid-reverb", name: "Gated drums", set: &[("routing", 3.0), ("room", 7.0), ("predelay", 0.0), ("mix", 35.0)] },
    Preset { kind: "hybrid-reverb", name: "Old sampler", set: &[("routing", 3.0), ("room", 2.0), ("vintage", 3.0), ("mix", 35.0)] },
];
