//! What the plugin knows about Etcher: tracks, returns, effects, and the small
//! pieces of maths (decibels, pan text) every key needs.

use serde_json::Value;
use std::collections::HashMap;

pub const MIN_DB: f32 = -60.0;
pub const MAX_DB: f32 = 6.0;

pub fn to_db(gain: f32) -> f32 {
    if gain <= 0.000_01 { -90.0 } else { 20.0 * gain.log10() }
}

pub fn to_gain(db: f32) -> f32 {
    if db <= MIN_DB { 0.0 } else { 10f32.powf(db.min(MAX_DB) / 20.0) }
}

/// "-6.2", "0.0", "+3.0" or "-inf".
pub fn db_text(gain: f32) -> String {
    let d = to_db(gain);
    if d <= MIN_DB {
        "-inf".into()
    } else if d >= 0.05 {
        format!("+{d:.1}")
    } else if d > -0.05 {
        "0.0".into()
    } else {
        format!("{d:.1}")
    }
}

/// How far up a fader is, 0 at the bottom and 1 at the top.
pub fn fader_frac(gain: f32) -> f32 {
    ((to_db(gain) - MIN_DB) / (MAX_DB - MIN_DB)).clamp(0.0, 1.0)
}

/// "L20", "C" or "R35": the pan on a 50 scale, the way Ableton shows it.
pub fn pan_text(p: f32) -> String {
    let n = (p * 50.0).round() as i32;
    match n {
        0 => "C".into(),
        n if n < 0 => format!("L{}", -n),
        n => format!("R{n}"),
    }
}

#[derive(Clone, Debug, Default)]
pub struct Send {
    pub level: f32,
    pub off: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Track {
    pub id: String,
    pub name: String,
    pub volume: f32,
    pub pan: f32,
    pub mute: bool,
    pub solo: bool,
    pub mic: bool,
    pub sends: HashMap<String, Send>,
    pub peak: f32,
    /// The name of the effect chain on this strip, if it has one.
    pub effects: String,
    /// Armed for recording.
    pub arm: bool,
    /// Hearing its input live. Etcher leaves it on unless told otherwise.
    pub monitor: bool,
    /// How late this strip plays, in milliseconds (0 to 1000).
    pub delay_ms: f32,
    /// Which clip slot is playing on this strip right now, counted from 0.
    pub playing: Option<usize>,
}

/// A return carries the same fields as a track (mute, solo, volume, level),
/// so one key can point at either.
pub type Ret = Track;

#[derive(Clone, Debug, Default)]
pub struct Session {
    pub tracks: Vec<Track>,
    pub returns: Vec<Ret>,
    pub recording: bool,
    /// Scene row names, top first. May be shorter than the clip rows.
    pub scenes: Vec<String>,
}

fn f(v: &Value, d: f32) -> f32 {
    v.as_f64().map(|x| x as f32).unwrap_or(d)
}

impl Session {
    pub fn parse(v: &Value) -> Option<Session> {
        let s = v.get("session")?;
        let mut peaks: HashMap<&str, f32> = HashMap::new();
        let mut playing: HashMap<&str, usize> = HashMap::new();
        if let Some(list) = v["live"]["strips"].as_array() {
            for st in list {
                if let Some(id) = st["id"].as_str() {
                    let m = st["peak"].as_array().map(|a| a.iter().map(|x| f(x, 0.0)).fold(0.0, f32::max)).unwrap_or(0.0);
                    peaks.insert(id, m);
                    if let Some(slot) = st["clip"]["slot"].as_u64() {
                        playing.insert(id, slot as usize);
                    }
                }
            }
        }
        let strip = |t: &Value| {
            let id = t["id"].as_str().unwrap_or("").to_string();
            let sends = t["sends"]
                .as_object()
                .map(|m| m.iter().map(|(k, v)| (k.clone(), Send { level: f(&v["level"], 0.0), off: v["off"].as_bool().unwrap_or(false) })).collect())
                .unwrap_or_default();
            Track {
                peak: peaks.get(id.as_str()).copied().unwrap_or(0.0),
                name: t["name"].as_str().unwrap_or("").to_string(),
                volume: f(&t["volume"], 1.0),
                pan: f(&t["pan"], 0.0),
                mute: t["mute"].as_bool().unwrap_or(false),
                solo: t["solo"].as_bool().unwrap_or(false),
                mic: t["mic"].as_bool().unwrap_or(false),
                effects: t["effects"].as_str().unwrap_or("").to_string(),
                arm: t["arm"].as_bool().unwrap_or(false),
                monitor: t["monitor"].as_bool().unwrap_or(true),
                delay_ms: f(&t["delay_ms"], 0.0),
                playing: playing.get(id.as_str()).copied(),
                sends,
                id,
            }
        };
        let tracks = s["tracks"].as_array()?.iter().map(&strip).collect();
        let returns = s["returns"].as_array().map(|a| a.iter().map(&strip).collect()).unwrap_or_default();
        let scenes = s["scenes"].as_array().map(|a| a.iter().map(|x| x["name"].as_str().unwrap_or("").to_string()).collect()).unwrap_or_default();
        Some(Session { tracks, returns, recording: v["recording"].as_bool().unwrap_or(false), scenes })
    }

    /// True when a clip in scene row `row` (from 0) is playing on any track.
    pub fn row_playing(&self, row: usize) -> bool {
        self.tracks.iter().any(|t| t.playing == Some(row))
    }

    /// True when any clip is playing anywhere.
    pub fn any_playing(&self) -> bool {
        self.tracks.iter().chain(&self.returns).any(|t| t.playing.is_some())
    }

    /// A track by id first, then by name.
    pub fn track(&self, who: &str) -> Option<&Track> {
        let w = who.trim();
        self.tracks.iter().find(|t| t.id.eq_ignore_ascii_case(w)).or_else(|| self.tracks.iter().find(|t| t.name.eq_ignore_ascii_case(w)))
    }

    pub fn ret(&self, who: &str) -> Option<&Ret> {
        let w = who.trim();
        self.returns.iter().find(|r| r.id.eq_ignore_ascii_case(w)).or_else(|| self.returns.iter().find(|r| r.name.eq_ignore_ascii_case(w)))
    }

    /// A track or a return, by id first and then by name.
    pub fn strip(&self, who: &str) -> Option<&Track> {
        self.track(who).or_else(|| self.ret(who))
    }

    /// Meters change ten times a second; the rest only when someone acts.
    pub fn same_but_meters(&self, o: &Session) -> bool {
        let same = |a: &[Track], b: &[Track]| {
            a.len() == b.len()
                && a.iter().zip(b).all(|(a, b)| {
                    a.id == b.id
                        && a.name == b.name
                        && a.volume == b.volume
                        && a.pan == b.pan
                        && a.mute == b.mute
                        && a.solo == b.solo
                        && a.arm == b.arm
                        && a.monitor == b.monitor
                        && a.delay_ms == b.delay_ms
                        && a.playing == b.playing
                        && a.sends.len() == b.sends.len()
                        && a.sends.iter().all(|(k, s)| b.sends.get(k).is_some_and(|t| t.off == s.off && t.level == s.level))
                })
        };
        self.recording == o.recording && self.scenes == o.scenes && same(&self.tracks, &o.tracks) && same(&self.returns, &o.returns)
    }
}

// ---------------------------------------------------------------- effects

#[derive(Clone, Debug, Default)]
pub struct KindParam {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub def: f32,
}

#[derive(Clone, Debug, Default)]
pub struct Kind {
    pub id: String,
    pub name: String,
    pub params: Vec<KindParam>,
}

#[derive(Clone, Debug, Default)]
pub struct Eff {
    pub uid: String,
    pub label: String,
    pub kind: String,
    pub name: String,
    pub on: bool,
    pub params: HashMap<String, f32>,
    pub kids: Vec<Eff>,
}

#[derive(Clone, Debug, Default)]
pub struct Chain {
    pub name: String,
    pub effects: Vec<Eff>,
}

#[derive(Clone, Debug, Default)]
pub struct Fx {
    pub chains: Vec<Chain>,
    pub kinds: HashMap<String, Kind>,
    pub muted: bool,
    pub bypass: bool,
}

impl Eff {
    pub fn tape_stop_play(&self, id: &str) -> bool {
        self.kind == "plugin"
            && (self.uid.eq_ignore_ascii_case("3625D13E0062499B0008041B00A15772")
                || self.name.eq_ignore_ascii_case("kHs Tape Stop"))
            && id.eq_ignore_ascii_case("Play")
    }
}

fn eff(v: &Value) -> Eff {
    Eff {
        uid: v["uid"].as_str().unwrap_or("").to_string(),
        label: v["label"].as_str().unwrap_or("").trim().to_string(),
        kind: v["kind"].as_str().unwrap_or("").to_string(),
        name: v["name"].as_str().unwrap_or("").to_string(),
        on: v["on"].as_bool().unwrap_or(false),
        params: v["params"].as_object().map(|m| m.iter().filter_map(|(k, x)| x.as_f64().map(|n| (k.clone(), n as f32))).collect()).unwrap_or_default(),
        kids: v["effects"].as_array().map(|a| a.iter().map(eff).collect()).unwrap_or_default(),
    }
}

impl Fx {
    pub fn parse(v: &Value) -> Fx {
        let kinds = v["kinds"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|k| {
                        let params = k["params"]
                            .as_array()
                            .map(|ps| ps.iter().map(|p| KindParam { id: p["id"].as_str().unwrap_or("").into(), label: p["label"].as_str().unwrap_or("").into(), kind: p["kind"].as_str().unwrap_or("number").into(), def: f(&p["def"], 0.0) }).collect())
                            .unwrap_or_default();
                        let id = k["id"].as_str().unwrap_or("").to_string();
                        (id.clone(), Kind { id, name: k["name"].as_str().unwrap_or("").into(), params })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Fx {
            chains: v["chains"].as_array().map(|a| a.iter().map(|c| Chain { name: c["name"].as_str().unwrap_or("").into(), effects: c["effects"].as_array().map(|e| e.iter().map(eff).collect()).unwrap_or_default() }).collect()).unwrap_or_default(),
            kinds,
            muted: v["muted"].as_bool().unwrap_or(false),
            bypass: v["bypass"].as_bool().unwrap_or(false),
        }
    }

    pub fn chain(&self, name: &str) -> Option<&Chain> {
        self.chains.iter().find(|c| c.name.eq_ignore_ascii_case(name.trim()))
    }

    /// What Etcher calls the effect on screen.
    pub fn title(&self, e: &Eff) -> String {
        if !e.label.is_empty() {
            e.label.clone()
        } else if e.kind == "plugin" || e.kind.starts_with("vst") {
            e.name.clone()
        } else if e.kind == "group" {
            "Group".into()
        } else {
            self.kinds.get(&e.kind).map(|k| k.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| e.kind.clone())
        }
    }

    /// The first effect called `want` in a chain, groups opened up. Mirrors
    /// the way Etcher itself looks an effect up, " #2" and all.
    pub fn find(&self, chain: &str, want: &str) -> Option<&Eff> {
        self.find_with_rack(chain, want).map(|(effect, _)| effect)
    }

    /// Return the effect and whether all its enclosing racks are on.
    pub fn find_with_rack(&self, chain: &str, want: &str) -> Option<(&Eff, bool)> {
        let c = self.chain(chain)?;
        let w = want.trim();
        let (w, nth) = match w.rsplit_once('#') {
            Some((n, k)) if !n.trim().is_empty() && k.trim().parse::<usize>().is_ok_and(|k| k > 0) => (n.trim(), k.trim().parse().unwrap()),
            _ => (w, 1usize),
        };
        let mut left = nth;
        let first = walk(&c.effects, &|e| e.label.eq_ignore_ascii_case(w), &mut left, true);
        if first.is_some() {
            return first;
        }
        let mut left = nth;
        walk(&c.effects, &|e| e.label.is_empty() && (self.title(e).eq_ignore_ascii_case(w) || e.kind.eq_ignore_ascii_case(w)), &mut left, true)
    }

    /// A setting's value now: what the effect holds, or the default.
    pub fn param(&self, e: &Eff, id: &str) -> Option<f32> {
        if e.tape_stop_play(id) {
            return Some(e.params.get("Play").copied().or_else(|| {
                e.params.iter().find(|(key, _)| key.eq_ignore_ascii_case("Play")).map(|(_, value)| *value)
            }).unwrap_or(1.0));
        }
        e.params.get(id).copied().or_else(|| self.kinds.get(&e.kind)?.params.iter().find(|p| p.id == id).map(|p| p.def))
    }

    /// Every effect in a chain with the name that picks it, in order.
    pub fn refs(&self, chain: &str) -> Vec<(usize, String, String, &Eff)> {
        let mut out = Vec::new();
        let Some(c) = self.chain(chain) else { return out };
        let mut seen_label: HashMap<String, usize> = HashMap::new();
        let mut seen_title: HashMap<String, usize> = HashMap::new();
        fn go<'a>(fx: &Fx, es: &'a [Eff], depth: usize, sl: &mut HashMap<String, usize>, st: &mut HashMap<String, usize>, out: &mut Vec<(usize, String, String, &'a Eff)>) {
            for e in es {
                let title = fx.title(e);
                let (map, key) = if e.label.is_empty() { (&mut *st, title.to_lowercase()) } else { (&mut *sl, e.label.to_lowercase()) };
                let n = map.entry(key).or_insert(0);
                *n += 1;
                let r = if *n > 1 { format!("{title} #{n}") } else { title.clone() };
                out.push((depth, r, title, e));
                go(fx, &e.kids, depth + 1, sl, st, out);
            }
        }
        go(self, &c.effects, 0, &mut seen_label, &mut seen_title, &mut out);
        out
    }
}

fn walk<'a>(es: &'a [Eff], hit: &dyn Fn(&Eff) -> bool, left: &mut usize, racks_on: bool) -> Option<(&'a Eff, bool)> {
    for e in es {
        if hit(e) {
            if *left <= 1 {
                return Some((e, racks_on));
            }
            *left -= 1;
        }
        if let Some(k) = walk(&e.kids, hit, left, racks_on && e.on) {
            return Some(k);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn db_round_trip() {
        assert_eq!(db_text(1.0), "0.0");
        assert_eq!(db_text(0.0), "-inf");
        assert!((to_db(to_gain(-6.0)) + 6.0).abs() < 0.01);
        assert_eq!(pan_text(-0.4), "L20");
        assert_eq!(pan_text(0.0), "C");
        assert_eq!(pan_text(1.0), "R50");
    }

    #[test]
    fn reads_arm_monitor_delay_and_the_playing_clip() {
        let v = serde_json::json!({
            "session": {
                "tracks": [
                    {"id": "t1", "name": "Mic", "arm": true, "monitor": false, "delay_ms": 12.0},
                    {"id": "t2", "name": "Game"}
                ],
                "scenes": [{"name": "Intro"}, {"name": "Drop"}]
            },
            "live": {"strips": [{"id": "t2", "peak": [0.1], "clip": {"slot": 1, "pos": 0.5, "len": 4.0}}]}
        });
        let s = Session::parse(&v).unwrap();
        let mic = s.track("t1").unwrap();
        assert!(mic.arm && !mic.monitor && mic.delay_ms == 12.0 && mic.playing.is_none());
        let game = s.track("t2").unwrap();
        assert!(!game.arm && game.monitor && game.delay_ms == 0.0);
        assert_eq!(game.playing, Some(1));
        assert_eq!(s.scenes, vec!["Intro", "Drop"]);
        assert!(s.row_playing(1) && !s.row_playing(0) && s.any_playing());
        let mut b = s.clone();
        b.tracks[1].playing = None;
        assert!(!s.same_but_meters(&b), "a clip stopping must redraw");
    }
}
