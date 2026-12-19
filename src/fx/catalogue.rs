//! Every effect Etcher has, with plain names, units, ranges and a short line of
//! help for each setting. The app's Effects page is drawn straight from this.

use serde::Serialize;

#[derive(Serialize, Debug)]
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

#[derive(Serialize, Debug)]
pub struct Kind {
    pub id: &'static str,
    pub name: &'static str,
    /// "Voice", "Fun" or "Tools".
    pub group: &'static str,
    pub about: &'static str,
    pub params: &'static [P],
}

impl Kind {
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

pub static KINDS: &[Kind] = &[
    // ------------------------------------------------------------ voice
    Kind {
        id: "equaliser",
        name: "Equaliser",
        group: "Voice",
        about: "Shapes the tone of your voice: trims rumble, adds body, presence and air.",
        params: &[
            num("low_cut", "Low cut", "Hz", 20.0, 500.0, 80.0, 1.0, "Removes rumble and desk thumps below this. 20 is off."),
            num("low_freq", "Low shelf at", "Hz", 40.0, 400.0, 120.0, 1.0, "Where the low shelf starts."),
            num("low_gain", "Low shelf", "dB", -12.0, 12.0, 0.0, 0.1, "Turns the low end up or down."),
            num("body_freq", "Body at", "Hz", 100.0, 1000.0, 250.0, 1.0, "The warm, boxy middle of a voice."),
            num("body_gain", "Body", "dB", -12.0, 12.0, 0.0, 0.1, "Cut a little to clear mud, boost for a fuller voice."),
            num("body_width", "Body width", "octaves", 0.2, 4.0, 1.0, 0.1, "How wide the body change is."),
            num("presence_freq", "Presence at", "Hz", 1000.0, 8000.0, 3500.0, 10.0, "Where speech clarity lives."),
            num("presence_gain", "Presence", "dB", -12.0, 12.0, 0.0, 0.1, "Boost to cut through game sound and music."),
            num("presence_width", "Presence width", "octaves", 0.2, 4.0, 1.0, 0.1, "How wide the presence change is."),
            num("air_freq", "Air at", "Hz", 6000.0, 16000.0, 10000.0, 100.0, "Where the airy top end starts."),
            num("air_gain", "Air", "dB", -12.0, 12.0, 0.0, 0.1, "Adds sparkle on top. Go easy if you hiss."),
            num("high_cut", "High cut", "Hz", 2000.0, 20000.0, 20000.0, 10.0, "Removes harsh top end above this. 20,000 is off."),
        ],
    },
    Kind {
        id: "channel-eq",
        name: "Channel EQ",
        group: "Voice",
        about: "Live's Channel EQ: a quick three-band tone control with a rumble cut, like a mixing desk.",
        params: &[
            sw("hp", "Cut below 80 Hz", false, "Removes rumble, desk thumps and breath pops."),
            num("low", "Low", "dB", -15.0, 15.0, 0.0, 0.1, "Turns everything under about 100 Hz up or down."),
            num("mid_freq", "Middle at", "Hz", 120.0, 7500.0, 1000.0, 1.0, "Where the middle band sits."),
            num("mid", "Middle", "dB", -12.0, 12.0, 0.0, 0.1, "Turns the middle band up or down."),
            num("high", "High", "dB", -15.0, 15.0, 0.0, 0.1, "Turns everything over about 10 kHz up or down."),
            num("out", "Output", "dB", -12.0, 12.0, 0.0, 0.1, "The level coming out, to match before and after."),
        ],
    },
    Kind {
        id: "eq8",
        name: "EQ Eight",
        group: "Voice",
        about: "Ableton's EQ Eight, band for band: eight shapes placed anywhere you like.",
        params: &[
            sw("b1on", "Band 1 on", false, "Puts band 1 to work."),
            pick("b1type", "Band 1 shape", &["High pass 12", "High pass 24", "Low shelf", "Bell", "Notch", "High shelf", "Low pass 12", "Low pass 24", "High pass 48", "Low pass 48"], 3.0, "The kind of cut or boost band 1 makes."),
            num("b1freq", "Band 1 at", "Hz", 20.0, 20000.0, 1000.0, 1.0, "Where band 1 sits."),
            num("b1gain", "Band 1 dB", "dB", -15.0, 15.0, 0.0, 0.1, "How much band 1 turns it down or up."),
            num("b1q", "Band 1 sharpness", "Q", 0.1, 20.0, 1.0, 0.01, "How narrow band 1 is. High is a pin, low is broad."),
            sw("b2on", "Band 2 on", false, "Puts band 2 to work."),
            pick("b2type", "Band 2 shape", &["High pass 12", "High pass 24", "Low shelf", "Bell", "Notch", "High shelf", "Low pass 12", "Low pass 24", "High pass 48", "Low pass 48"], 3.0, "The kind of cut or boost band 2 makes."),
            num("b2freq", "Band 2 at", "Hz", 20.0, 20000.0, 1000.0, 1.0, "Where band 2 sits."),
            num("b2gain", "Band 2 dB", "dB", -15.0, 15.0, 0.0, 0.1, "How much band 2 turns it down or up."),
            num("b2q", "Band 2 sharpness", "Q", 0.1, 20.0, 1.0, 0.01, "How narrow band 2 is. High is a pin, low is broad."),
            sw("b3on", "Band 3 on", false, "Puts band 3 to work."),
            pick("b3type", "Band 3 shape", &["High pass 12", "High pass 24", "Low shelf", "Bell", "Notch", "High shelf", "Low pass 12", "Low pass 24", "High pass 48", "Low pass 48"], 3.0, "The kind of cut or boost band 3 makes."),
            num("b3freq", "Band 3 at", "Hz", 20.0, 20000.0, 1000.0, 1.0, "Where band 3 sits."),
            num("b3gain", "Band 3 dB", "dB", -15.0, 15.0, 0.0, 0.1, "How much band 3 turns it down or up."),
            num("b3q", "Band 3 sharpness", "Q", 0.1, 20.0, 1.0, 0.01, "How narrow band 3 is. High is a pin, low is broad."),
            sw("b4on", "Band 4 on", false, "Puts band 4 to work."),
            pick("b4type", "Band 4 shape", &["High pass 12", "High pass 24", "Low shelf", "Bell", "Notch", "High shelf", "Low pass 12", "Low pass 24", "High pass 48", "Low pass 48"], 3.0, "The kind of cut or boost band 4 makes."),
            num("b4freq", "Band 4 at", "Hz", 20.0, 20000.0, 1000.0, 1.0, "Where band 4 sits."),
            num("b4gain", "Band 4 dB", "dB", -15.0, 15.0, 0.0, 0.1, "How much band 4 turns it down or up."),
            num("b4q", "Band 4 sharpness", "Q", 0.1, 20.0, 1.0, 0.01, "How narrow band 4 is. High is a pin, low is broad."),
            sw("b5on", "Band 5 on", false, "Puts band 5 to work."),
            pick("b5type", "Band 5 shape", &["High pass 12", "High pass 24", "Low shelf", "Bell", "Notch", "High shelf", "Low pass 12", "Low pass 24", "High pass 48", "Low pass 48"], 3.0, "The kind of cut or boost band 5 makes."),
            num("b5freq", "Band 5 at", "Hz", 20.0, 20000.0, 1000.0, 1.0, "Where band 5 sits."),
            num("b5gain", "Band 5 dB", "dB", -15.0, 15.0, 0.0, 0.1, "How much band 5 turns it down or up."),
            num("b5q", "Band 5 sharpness", "Q", 0.1, 20.0, 1.0, 0.01, "How narrow band 5 is. High is a pin, low is broad."),
            sw("b6on", "Band 6 on", false, "Puts band 6 to work."),
            pick("b6type", "Band 6 shape", &["High pass 12", "High pass 24", "Low shelf", "Bell", "Notch", "High shelf", "Low pass 12", "Low pass 24", "High pass 48", "Low pass 48"], 3.0, "The kind of cut or boost band 6 makes."),
            num("b6freq", "Band 6 at", "Hz", 20.0, 20000.0, 1000.0, 1.0, "Where band 6 sits."),
            num("b6gain", "Band 6 dB", "dB", -15.0, 15.0, 0.0, 0.1, "How much band 6 turns it down or up."),
            num("b6q", "Band 6 sharpness", "Q", 0.1, 20.0, 1.0, 0.01, "How narrow band 6 is. High is a pin, low is broad."),
            sw("b7on", "Band 7 on", false, "Puts band 7 to work."),
            pick("b7type", "Band 7 shape", &["High pass 12", "High pass 24", "Low shelf", "Bell", "Notch", "High shelf", "Low pass 12", "Low pass 24", "High pass 48", "Low pass 48"], 3.0, "The kind of cut or boost band 7 makes."),
            num("b7freq", "Band 7 at", "Hz", 20.0, 20000.0, 1000.0, 1.0, "Where band 7 sits."),
            num("b7gain", "Band 7 dB", "dB", -15.0, 15.0, 0.0, 0.1, "How much band 7 turns it down or up."),
            num("b7q", "Band 7 sharpness", "Q", 0.1, 20.0, 1.0, 0.01, "How narrow band 7 is. High is a pin, low is broad."),
            sw("b8on", "Band 8 on", false, "Puts band 8 to work."),
            pick("b8type", "Band 8 shape", &["High pass 12", "High pass 24", "Low shelf", "Bell", "Notch", "High shelf", "Low pass 12", "Low pass 24", "High pass 48", "Low pass 48"], 3.0, "The kind of cut or boost band 8 makes."),
            num("b8freq", "Band 8 at", "Hz", 20.0, 20000.0, 1000.0, 1.0, "Where band 8 sits."),
            num("b8gain", "Band 8 dB", "dB", -15.0, 15.0, 0.0, 0.1, "How much band 8 turns it down or up."),
            num("b8q", "Band 8 sharpness", "Q", 0.1, 20.0, 1.0, 0.01, "How narrow band 8 is. High is a pin, low is broad."),
            num("out", "Output", "dB", -12.0, 12.0, 0.0, 0.1, "The level coming out, to match before and after."),
            pick("b1route", "Band 1 channels", &["Stereo", "Left", "Right", "Mid", "Side"], 0.0, "Which sound band 1 changes: both sides, left only, right only, or the middle or the sides of the stereo sound."),
            pick("b2route", "Band 2 channels", &["Stereo", "Left", "Right", "Mid", "Side"], 0.0, "Which sound band 2 changes: both sides, left only, right only, or the middle or the sides of the stereo sound."),
            pick("b3route", "Band 3 channels", &["Stereo", "Left", "Right", "Mid", "Side"], 0.0, "Which sound band 3 changes: both sides, left only, right only, or the middle or the sides of the stereo sound."),
            pick("b4route", "Band 4 channels", &["Stereo", "Left", "Right", "Mid", "Side"], 0.0, "Which sound band 4 changes: both sides, left only, right only, or the middle or the sides of the stereo sound."),
            pick("b5route", "Band 5 channels", &["Stereo", "Left", "Right", "Mid", "Side"], 0.0, "Which sound band 5 changes: both sides, left only, right only, or the middle or the sides of the stereo sound."),
            pick("b6route", "Band 6 channels", &["Stereo", "Left", "Right", "Mid", "Side"], 0.0, "Which sound band 6 changes: both sides, left only, right only, or the middle or the sides of the stereo sound."),
            pick("b7route", "Band 7 channels", &["Stereo", "Left", "Right", "Mid", "Side"], 0.0, "Which sound band 7 changes: both sides, left only, right only, or the middle or the sides of the stereo sound."),
            pick("b8route", "Band 8 channels", &["Stereo", "Left", "Right", "Mid", "Side"], 0.0, "Which sound band 8 changes: both sides, left only, right only, or the middle or the sides of the stereo sound."),
        ],
    },
    Kind {
        id: "tube-compressor",
        name: "Tube compressor",
        group: "Voice",
        about: "Evens out loud and quiet moments, with a warm valve colour.",
        params: &[
            num("threshold", "Threshold", "dB", -60.0, 0.0, -20.0, 0.5, "Sound louder than this gets turned down."),
            num("ratio", "Ratio", "x", 1.0, 20.0, 3.0, 0.1, "How hard it squeezes. 3 is gentle, 10 is heavy."),
            num("attack", "Attack", "ms", 0.1, 100.0, 8.0, 0.1, "How fast it grabs a loud word."),
            num("release", "Release", "ms", 10.0, 1000.0, 150.0, 1.0, "How fast it lets go afterwards."),
            num("warmth", "Warmth", "%", 0.0, 100.0, 30.0, 1.0, "The valve colour. More sounds thicker and older."),
            num("makeup", "Make-up", "dB", 0.0, 24.0, 4.0, 0.1, "Brings the level back up after squeezing."),
            MIX,
        ],
    },
    Kind {
        id: "de-esser",
        name: "De-esser",
        group: "Voice",
        about: "Softens sharp s and sh sounds without dulling the rest of your voice.",
        params: &[
            num("frequency", "Listens above", "Hz", 2000.0, 12000.0, 6500.0, 10.0, "Where your s sounds sit. Most voices: 5,000 to 8,000."),
            num("threshold", "Threshold", "dB", -60.0, 0.0, -32.0, 0.5, "Lower catches more s sounds."),
            num("amount", "Most cut", "dB", 0.0, 24.0, 8.0, 0.1, "The most it will turn an s down."),
        ],
    },
    Kind {
        id: "gate",
        name: "Noise gate",
        group: "Voice",
        about: "Mutes the mic between words so fans, keys and room noise stay out.",
        params: &[
            num("open", "Opens at", "dB", -90.0, 0.0, -52.0, 0.5, "The mic opens when you are louder than this."),
            num("close_gap", "Closes lower by", "dB", 0.0, 20.0, 6.0, 0.5, "Stops it flickering on the edge of a word."),
            num("attack", "Opens in", "ms", 0.1, 50.0, 1.0, 0.1, "How fast it opens. Keep short so first words land."),
            num("hold", "Stays open", "ms", 0.0, 1000.0, 120.0, 1.0, "How long it waits before closing."),
            num("release", "Closes over", "ms", 5.0, 2000.0, 180.0, 1.0, "How gently it closes."),
            num("floor", "Closed level", "dB", -90.0, 0.0, -90.0, 0.5, "How quiet it gets when closed. -90 is silent."),
            num("lookahead", "Looks ahead", "ms", 0.0, 10.0, 0.0, 0.1, "Starts opening this much before the loud bit lands, so the first word is not clipped. Holds the sound back by the same much."),
            sw("flip", "Opens when quiet", false, "Turns the gate round: it opens while things are quiet and closes when they get loud. With a sidechain, this mutes the track while the other track plays."),
        ],
    },
    Kind {
        id: "limiter",
        name: "Limiter",
        group: "Voice",
        about: "A hard ceiling. Nothing gets louder than this, so shouts never clip.",
        params: &[
            num("push", "Push", "dB", 0.0, 36.0, 0.0, 0.1, "Turns everything up into the ceiling for a louder sound."),
            num("ceiling", "Ceiling", "dB", -24.0, 0.0, -1.0, 0.1, "The loudest any peak can be."),
            num("lookahead", "Look ahead", "ms", 0.0, 10.0, 2.0, 0.1, "Sees peaks coming. Adds this much delay."),
            num("release", "Release", "ms", 1.0, 1000.0, 80.0, 1.0, "How fast the level comes back after a peak."),
            sw("auto", "Auto release", false, "Lets go slower after a deep cut and quicker after a shallow one, so a hard hit settles instead of bouncing. The Release knob sets the starting speed."),
        ],
    },
    // ------------------------------------------------------------ fun
    Kind {
        id: "pitch",
        name: "Pitch shift",
        group: "Fun",
        about: "Moves your voice up or down. Chipmunk, giant, or a subtle change.",
        params: &[
            num("semitones", "Pitch", "semitones", -48.0, 48.0, 0.0, 0.1, "Up or down. 12 is a full octave."),
            num("smooth", "Smoothness", "ms", 20.0, 500.0, 50.0, 1.0, "Longer is smoother but blurs fast speech."),
            MIX,
        ],
    },
    Kind {
        id: "lofi",
        name: "Lo-fi codec",
        group: "Fun",
        about: "A cheap, crunchy voice line, like a bad call or an old game chat.",
        params: &[
            num("rate", "Sample rate", "Hz", 2000.0, 16000.0, 8000.0, 100.0, "Lower sounds more muffled and crunchy."),
            num("bits", "Bits", "", 2.0, 16.0, 8.0, 1.0, "Fewer bits add grit."),
            num("dropouts", "Dropouts", "%", 0.0, 50.0, 0.0, 1.0, "Chance of short gaps, like a dropping signal."),
            MIX,
        ],
    },
    Kind {
        id: "bitcrush",
        name: "Bitcrusher",
        group: "Fun",
        about: "Digital grit and robot crunch.",
        params: &[
            num("bits", "Bits", "", 1.0, 16.0, 6.0, 1.0, "Fewer bits, more crunch."),
            num("downsample", "Downsample", "x", 1.0, 32.0, 4.0, 1.0, "Holds each sample this many times. Higher is harsher."),
            MIX,
        ],
    },
    Kind {
        id: "reverb",
        name: "Reverb",
        group: "Fun",
        about: "Puts your voice in a room, a hall or a cave. Freeze holds the tail.",
        params: &[
            num("size", "Room size", "%", 0.0, 100.0, 60.0, 1.0, "Small room to huge hall."),
            num("damping", "Damping", "%", 0.0, 100.0, 50.0, 1.0, "Softens the echoes. Higher sounds darker."),
            num("predelay", "Pre-delay", "ms", 0.0, 250.0, 20.0, 1.0, "A gap before the room answers."),
            num("width", "Width", "%", 0.0, 100.0, 100.0, 1.0, "How wide the room spreads."),
            num("mix", "Mix", "%", 0.0, 100.0, 25.0, 1.0, "How much room you hear."),
            sw("freeze", "Freeze", false, "Holds the current tail forever until switched off."),
            num("in_low", "Input low cut", "Hz", 20.0, 2000.0, 20.0, 1.0, "Removes low sound before the room hears it. 20 is off, so a boomy voice stops booming in the tail."),
            num("in_high", "Input high cut", "Hz", 500.0, 20000.0, 20000.0, 10.0, "Removes hiss and harsh top end before the room hears it. 20,000 is off."),
            num("decay", "Decay", "s", 0.2, 10.0, 1.5, 0.1, "How long the tail rings, in seconds, at the middle room size. Longer rings on, shorter stops sooner. Room size still sets the room."),
        ],
    },
    Kind {
        id: "phone",
        name: "Phone call",
        group: "Fun",
        about: "Sounds like you are on a phone line.",
        params: &[
            num("low", "Lowest", "Hz", 100.0, 1000.0, 400.0, 10.0, "Everything below this is gone."),
            num("high", "Highest", "Hz", 1500.0, 6000.0, 3200.0, 10.0, "Everything above this is gone."),
            num("drive", "Crackle", "%", 0.0, 100.0, 30.0, 1.0, "A little line distortion."),
            num("noise", "Line noise", "%", 0.0, 100.0, 10.0, 1.0, "Background hiss."),
            MIX,
        ],
    },
    Kind {
        id: "tape-stop",
        name: "Tape stop",
        group: "Fun",
        about: "Slows your voice to a halt like a tape losing power, then spins back up.",
        params: &[
            sw("stop", "Stop", false, "Switch on to stop the tape, off to start it again."),
            num("slow_down", "Slow down over", "ms", 100.0, 3000.0, 800.0, 10.0, "How long it takes to grind to a halt."),
            num("speed_up", "Start up over", "ms", 50.0, 2000.0, 300.0, 10.0, "How long it takes to get back to speed."),
        ],
    },
    Kind {
        id: "censor",
        name: "Censor",
        group: "Fun",
        about: "Bleeps over your voice with a steady tone, like a TV censor. Switch it on with a held key for each word.",
        params: &[
            num("freq", "Tone", "Hz", 200.0, 4000.0, 1000.0, 1.0, "The pitch of the bleep. 1000 is the classic TV bleep."),
            num("level", "Tone level", "dB", -40.0, 0.0, -6.0, 0.5, "How loud the bleep is."),
            num("mix", "Mix", "%", 0.0, 100.0, 42.0, 1.0, "How much bleep against your voice. 100 hides the word completely."),
        ],
    },
    Kind {
        id: "repeat",
        name: "Beat repeat",
        group: "Fun",
        about: "Catches the last moment of sound and stutters it while Repeat is on, like Live's Beat Repeat. It keeps listening while switched off, so a held key repeats the instant you press it. Each press catches a fresh slice.",
        params: &[
            sw("repeat", "Repeat", false, "Switch on to loop the last slice. Put it on a held key for a stutter that stops when you let go."),
            num("slice", "Slice length", "ms", 30.0, 1000.0, 250.0, 1.0, "How long each repeated piece is."),
            num("fade", "Fade each repeat", "dB", 0.0, 12.0, 1.5, 0.1, "Each repeat gets this much quieter."),
            MIX,
            num("pitch", "Pitch", "st", -36.0, 0.0, 0.0, 1.0, "Plays the repeats lower. 0 keeps the pitch."),
            num("pitchdecay", "Pitch decay", "st", 0.0, 12.0, 0.0, 0.1, "Each repeat drops this much further, for a winding-down stutter."),
            num("filter", "Filter", "Hz", 200.0, 20000.0, 20000.0, 10.0, "Darkens the repeats. 20000 leaves them untouched."),
            num("variation", "Variation", "%", 0.0, 100.0, 0.0, 1.0, "How often a repeat is cut to a half, quarter or eighth of the slice."),
            num("chance", "Chance", "%", 0.0, 100.0, 100.0, 1.0, "How likely a press is to repeat at all."),
            num("gate", "Stop after", "ms", 0.0, 8000.0, 0.0, 10.0, "Repeats stop by themselves after this long. 0 repeats for as long as Repeat is on."),
            sw("sync", "In time with the tempo", false, "Slice length comes from the Tempo setting and Interval below, instead of Slice length above."),
            pick("interval", "Interval", &["1/16", "1/8", "3/16", "1/4", "3/8", "1/2", "3/4", "1 bar", "2 bars", "4 bars"], 3.0, "How long each slice is, in beats, when In time with the tempo is on."),
        ],
    },
    Kind {
        id: "looper",
        name: "Looper",
        group: "Fun",
        about: "Records a take and loops it back under your live voice, like Ableton's Looper. Record, then press it again to play; layer takes with overdub, undo the last layer, play it backwards, faster or slower.",
        params: &[
            sw("capture", "Record", false, "Press to record. Press again to close the loop and play it. On a loop that is already there, it records a new layer on top."),
            sw("overdub", "Overdub", false, "Records a new layer over the loop. Pressed while recording, it closes the loop and carries straight on layering."),
            sw("clear", "Clear", false, "Switch on once to wipe the loop and start fresh."),
            num("feedback", "Keep of the old pass", "%", 0.0, 100.0, 100.0, 1.0, "How much of the loop survives under each new layer."),
            num("mix", "Loop level", "%", 0.0, 100.0, 100.0, 1.0, "How loud the loop plays under your live voice."),
            sw("play", "Play", true, "Plays the loop and stops any recording. Switch off to stop; it starts from the top next time."),
            sw("reverse", "Reverse", false, "Plays the loop backwards."),
            num("speed", "Speed", "semitones", -24.0, 24.0, 0.0, 1.0, "Plays the loop faster and higher (+) or slower and lower (-). 12 is double speed."),
            sw("undo", "Undo", false, "Switch on once to take back the last layer you added."),
        ],
    },
    Kind {
        id: "speaker",
        name: "Speaker",
        group: "Fun",
        about: "Your voice through a small speaker: laptop, phone, radio, megaphone.",
        params: &[
            pick("type", "Speaker", &["Laptop", "Phone", "Radio", "TV", "Megaphone", "Guitar amp"], 4.0, "Which speaker to sound like."),
            num("drive", "Push", "%", 0.0, 100.0, 20.0, 1.0, "Drives the speaker harder."),
            MIX,
        ],
    },
    Kind {
        id: "distortion",
        name: "Distortion",
        group: "Fun",
        about: "From warm grit to full shredding.",
        params: &[
            num("drive", "Drive", "dB", 0.0, 40.0, 18.0, 0.5, "How hard it is pushed."),
            num("tone", "Tone", "Hz", 1000.0, 20000.0, 6000.0, 10.0, "Lower is darker, higher is fizzier. All the way up lets every high through."),
            pick("style", "Style", &["Warm", "Hard", "Fuzz", "Digital clip"], 0.0, "The kind of distortion. Digital clip cuts flat at full level, like Ableton's Saturator set to Digital Clip."),
            num("output", "Output", "dB", -24.0, 6.0, -6.0, 0.1, "Level after the distortion."),
            MIX,
            sw("soft_clip", "Soft clip", false, "Rounds off the peaks after Output, like the Soft Clip switch on Ableton's Saturator."),
        ],
    },
    Kind {
        id: "resonator",
        name: "Harmonic resonator",
        group: "Fun",
        about: "Ableton's Transmute: a bank of ringing harmonics that turns any sound into a tuned, glowing chord.",
        params: &[
            num("freq", "Base", "Hz", 30.0, 8000.0, 220.0, 1.0, "The first harmonic everything builds on."),
            num("shift", "Shift", "semitones", -48.0, 48.0, 0.0, 1.0, "Moves every harmonic up or down."),
            num("stretch", "Stretch", "%", -100.0, 100.0, 0.0, 1.0, "Spreads the harmonics wider than a normal scale (+) or tighter (-)."),
            num("harmonics", "Harmonics", "", 1.0, 256.0, 64.0, 1.0, "How many harmonics ring. More is brighter and busier."),
            num("decay", "Decay", "ms", 5.0, 10000.0, 1000.0, 10.0, "How long each harmonic rings after the sound stops."),
            num("hdamp", "High damp", "%", 0.0, 100.0, 0.0, 1.0, "The high harmonics fade sooner."),
            num("ldamp", "Low damp", "%", 0.0, 100.0, 0.0, 1.0, "The low harmonics fade sooner."),
            num("voices", "Voices", "", 1.0, 4.0, 1.0, 1.0, "Layers each harmonic a few cents apart for a thicker ring."),
            num("detune", "Detune", "cents", 0.0, 50.0, 10.0, 0.5, "How far apart the voice layers sit."),
            num("wobble_rate", "Wobble speed", "Hz", 0.05, 20.0, 1.0, 0.05, "How fast the wobble sweeps the tuning."),
            num("wobble", "Wobble", "cents", 0.0, 1200.0, 0.0, 1.0, "How far the wobble sweeps. 0 is still."),
            num("input", "Input", "dB", -24.0, 36.0, 0.0, 0.5, "How hard the sound hits the harmonics."),
            MIX,
        ],
    },
    Kind {
        id: "chorus-ensemble",
        name: "Chorus-Ensemble",
        group: "Fun",
        about: "Thickens your voice with a few slightly wobbling copies, like a small choir singing along a moment late.",
        params: &[
            num("rate", "Wobble speed", "Hz", 0.01, 10.0, 0.8, 0.01, "How fast the copies wobble. Slow is gentle, fast is seasick."),
            num("depth", "Wobble depth", "ms", 0.0, 20.0, 6.0, 0.1, "How far the copies drift from the beat. 0 is just steady repeats."),
            pick("voices", "Copies", &["2", "3", "4"], 1.0, "How many wobbling copies sit under your voice."),
            num("feedback", "Feedback", "%", 0.0, 80.0, 10.0, 1.0, "Feeds the copies back round for a thicker, more metallic shimmer."),
            num("mix", "Mix", "%", 0.0, 100.0, 50.0, 1.0, "How much of the copies you hear under your plain voice."),
        ],
    },
    Kind {
        id: "phaser-flanger",
        name: "Phaser-Flanger",
        group: "Fun",
        about: "A sweeping swoosh. Phaser runs the sound through ringing all-pass stages; Flanger uses a very short wobbling echo. Both share the same knobs.",
        params: &[
            pick("mode", "Mode", &["Phaser", "Flanger"], 1.0, "Phaser is a smooth sweeping swoosh. Flanger is a thinner, jet-like wobble."),
            num("rate", "Sweep speed", "Hz", 0.01, 10.0, 0.3, 0.01, "How fast the sweep goes round. Slow is a gentle waft."),
            num("depth", "Sweep depth", "%", 0.0, 100.0, 70.0, 1.0, "How far the sweep travels. 0 holds still."),
            num("feedback", "Feedback", "%", 0.0, 95.0, 30.0, 1.0, "Feeds the output back round. More is sharper and more ringing."),
            num("mix", "Mix", "%", 0.0, 100.0, 50.0, 1.0, "How much of the swoosh you hear against your plain voice."),
        ],
    },
    // ------------------------------------------------------------ tools
    Kind {
        id: "volume",
        name: "Utility",
        group: "Tools",
        about: "Like Live's Utility: level, balance, mute, flip the phase, swap or pick a side, width, mono and Bass Mono.",
        params: &[
            num("gain", "Level", "dB", -60.0, 35.0, 0.0, 0.1, "Up or down. -60 is silent."),
            num("balance", "Balance", "%", -100.0, 100.0, 0.0, 1.0, "Left (-) or right (+). Stereo only."),
            sw("mute", "Mute", false, "Silences it, smoothly."),
            sw("phase_l", "Flip left", false, "Turns the left side's wave upside down. Fixes a mic that cancels another."),
            sw("phase_r", "Flip right", false, "Turns the right side's wave upside down."),
            pick("channel", "Channels", &["Both", "Left only", "Right only", "Swap"], 0.0, "Play both sides, one side on both speakers, or swap them."),
            num("width", "Width", "%", 0.0, 200.0, 100.0, 1.0, "100 leaves it as it is. 0 is mono. Over 100 is wider."),
            sw("mono", "Mono", false, "Folds both sides into one."),
            sw("bass_mono", "Bass Mono", false, "Folds the low end into one, so bass stays centred and solid."),
            num("bass_freq", "Bass Mono below", "Hz", 50.0, 500.0, 120.0, 1.0, "Sound below this is made mono when Bass Mono is on."),
            sw("dc", "DC filter", false, "Removes a slow offset that wastes headroom."),
        ],
    },
    Kind {
        id: "width",
        name: "Stereo widener",
        group: "Tools",
        about: "Makes the sound wider than your speakers, like the Stereo Widener rack: the sides get louder and a short delay spreads them.",
        params: &[
            num("width", "Width", "%", 0.0, 200.0, 160.0, 1.0, "100 leaves it as it is. 0 is mono. Over 100 is wider."),
            num("spread", "Spread", "ms", 0.0, 40.0, 12.0, 0.5, "A short delay on the sides that makes even a mono voice sound wide."),
            num("offset", "Offset", "%", -33.0, 33.0, 0.0, 1.0, "Makes the right side's delay longer (+) or shorter (-) than the left's, like the Echo's offset knob."),
            MIX,
        ],
    },
    Kind {
        id: "delay",
        name: "Delay",
        group: "Tools",
        about: "Holds the sound back a moment, each side on its own. Use it to line up a late source, or with feedback for an echo.",
        params: &[
            num("left", "Left", "ms", 0.0, 2000.0, 0.0, 0.1, "How long the left side waits."),
            num("right", "Right", "ms", 0.0, 2000.0, 0.0, 0.1, "How long the right side waits."),
            num("feedback", "Repeats", "%", 0.0, 95.0, 0.0, 1.0, "How much of each echo comes back again. 0 is a single delay."),
            MIX,
        ],
    },
    Kind {
        id: "auto-filter",
        name: "Auto Filter",
        group: "Tools",
        about: "A resonant low-pass filter that sweeps on its own: the wah/wow knob that opens and closes by itself, pushed by loudness too.",
        params: &[
            num("freq", "Cut-off", "Hz", 20.0, 20000.0, 800.0, 10.0, "Where the filter sits before the sweep moves it. Lower is darker and mufflier."),
            num("resonance", "Resonance", "%", 0.0, 100.0, 30.0, 1.0, "The peak at the cut-off. High whistles and sings when the sweep passes."),
            num("lfo_rate", "Sweep speed", "Hz", 0.01, 20.0, 0.5, 0.01, "How fast the filter opens and closes on its own."),
            num("lfo_amount", "Sweep amount", "%", 0.0, 100.0, 0.0, 1.0, "How far the automatic sweep travels. 0 leaves it still."),
            num("env_amount", "Loudness push", "%", 0.0, 100.0, 0.0, 1.0, "How much a loud sound pushes the filter open. 0 ignores loudness."),
            MIX,
        ],
    },
    Kind {
        id: "echo",
        name: "Echo",
        group: "Tools",
        about: "Live's Echo: repeats that bounce side to side and get darker each time round. Freeze holds the repeats ringing.",
        params: &[
            num("time", "Time", "ms", 1.0, 2000.0, 375.0, 1.0, "The gap before each repeat answers. Longer is a farther-off echo."),
            num("feedback", "Repeats", "%", 0.0, 95.0, 35.0, 1.0, "How much of each echo comes back again. High rings for a long time."),
            num("filter", "Darkness", "Hz", 100.0, 16000.0, 4000.0, 10.0, "Each repeat goes through this low-pass, so echoes get darker as they fade."),
            sw("freeze", "Freeze", false, "Holds the ringing repeats and stops taking new sound in, until switched off."),
            sw("pingpong", "Ping-pong", true, "Bounces each repeat to the other side. Off repeats straight on the same side."),
            MIX,
            sw("sync", "In time with the tempo", false, "Time comes from the Tempo setting and Division below, instead of the Time knob above."),
            pick("division", "Division", &["1/2", "1/4", "1/4.", "1/8", "1/8.", "1/16"], 1.0, "Gap before each repeat answers, in beats, when In time with the tempo is on."),
        ],
    },
];

pub fn find(id: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|k| k.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogue_is_sane() {
        let mut ids = std::collections::HashSet::new();
        for k in KINDS {
            assert!(ids.insert(k.id), "{} twice", k.id);
            assert!(!k.about.is_empty() && !k.name.is_empty());
            let mut pids = std::collections::HashSet::new();
            for p in k.params {
                assert!(pids.insert(p.id), "{}.{} twice", k.id, p.id);
                assert!(p.min < p.max, "{}.{} range", k.id, p.id);
                assert!(p.def >= p.min && p.def <= p.max, "{}.{} default", k.id, p.id);
                assert!(p.min.is_finite() && p.max.is_finite() && p.def.is_finite(), "{}.{} finite", k.id, p.id);
                assert!(p.step.is_finite() && p.step > 0.0, "{}.{} step {} must be finite and positive", k.id, p.id, p.step);
                match p.kind {
                    "switch" => assert!(p.def == 0.0 || p.def == 1.0, "{}.{} switch default", k.id, p.id),
                    "pick" => {
                        assert!(!p.choices.is_empty(), "{}.{} pick choices", k.id, p.id);
                        assert!(p.def.fract() == 0.0 && p.def >= 0.0 && (p.def as usize) < p.choices.len(), "{}.{} pick default {} names no choice", k.id, p.id, p.def);
                    }
                    "number" => assert!(p.choices.is_empty(), "{}.{} number choices", k.id, p.id),
                    other => panic!("{}.{} kind {other:?}", k.id, p.id),
                }
                assert!(!p.help.is_empty() && !p.label.is_empty());
            }
        }
        assert_eq!(find("equaliser").unwrap().params.len(), 12);
        // New looper settings go on the end, so older saves keep their meaning.
        assert_eq!(find("looper").unwrap().index("undo"), Some(8));
        // Synced settings go on the end too: index 10/11 on Beat Repeat
        // (1/4 by default) and 6/7 on Echo (1/4 by default).
        let repeat = find("repeat").unwrap();
        assert_eq!(repeat.index("sync"), Some(10));
        assert_eq!(repeat.index("interval"), Some(11));
        assert_eq!(repeat.params[11].def, 3.0);
        let echo = find("echo").unwrap();
        assert_eq!(echo.index("sync"), Some(6));
        assert_eq!(echo.index("division"), Some(7));
        assert_eq!(echo.params[7].def, 1.0);
    }

    #[test]
    fn appended_fx_params_keep_old_positions() {
        // Limiter: the four old settings stay at 0..3; wider ranges only.
        let lim = find("limiter").unwrap();
        assert_eq!(lim.params.len(), 5);
        assert_eq!(lim.index("push"), Some(0));
        assert_eq!(lim.index("ceiling"), Some(1));
        assert_eq!(lim.index("lookahead"), Some(2));
        assert_eq!(lim.index("release"), Some(3));
        assert_eq!(lim.index("auto"), Some(4));
        assert_eq!(lim.params[0].max, 36.0);
        assert_eq!(lim.params[3].min, 1.0);
        assert_eq!(lim.params[4].def, 0.0);
        // Reverb: the six old settings stay at 0..5; filters and decay append.
        let rev = find("reverb").unwrap();
        assert_eq!(rev.params.len(), 9);
        for (i, id) in ["size", "damping", "predelay", "width", "mix", "freeze", "in_low", "in_high", "decay"].iter().enumerate() {
            assert_eq!(rev.index(id), Some(i), "reverb {id}");
        }
        assert_eq!(rev.params[6].def, 20.0);
        assert_eq!(rev.params[7].def, 20000.0);
        assert_eq!(rev.params[8].def, 1.5);
        // EQ Eight: 8 bands x 5 settings stay at 0..40; out and the per-band
        // channel picks append. The 48 dB shapes append to each shape pick,
        // so choices 0..8 keep their old meanings.
        let eq = find("eq8").unwrap();
        assert_eq!(eq.params.len(), 49);
        assert_eq!(eq.index("b1on"), Some(0));
        assert_eq!(eq.index("b1type"), Some(1));
        assert_eq!(eq.index("b8q"), Some(39));
        assert_eq!(eq.index("out"), Some(40));
        assert_eq!(eq.params[40].def, 0.0);
        for n in 0..8 {
            let t = &eq.params[n * 5 + 1];
            assert_eq!(t.choices.len(), 10, "band {} shape choices", n + 1);
            assert_eq!(t.choices[0], "High pass 12");
            assert_eq!(t.choices[1], "High pass 24");
            assert_eq!(t.choices[7], "Low pass 24");
            assert_eq!(t.choices[8], "High pass 48");
            assert_eq!(t.choices[9], "Low pass 48");
            assert_eq!(t.def, 3.0, "band {} shape default", n + 1);
            assert_eq!(eq.params[n * 5 + 4].max, 20.0, "band {} Q max", n + 1);
            assert_eq!(eq.index(&format!("b{}route", n + 1)), Some(41 + n), "band {} route", n + 1);
            assert_eq!(eq.params[41 + n].def, 0.0, "band {} route default is Stereo", n + 1);
            assert_eq!(eq.params[41 + n].choices, &["Stereo", "Left", "Right", "Mid", "Side"]);
        }
    }
}
