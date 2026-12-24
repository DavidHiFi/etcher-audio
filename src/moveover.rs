//! Moving a set off VB-Matrix: each track and return that went through Matrix gets its own device, or goes
//! straight to the audio interface. Only a new file is ever written, and only `from`, `input` and `to` change.

use crate::asio;
use crate::matrixmap::{Named, Paths};
use crate::router::SourceSpec;
use crate::session::{Session, Track};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

const OWN: &str = "own";

/// Where Matrix's ends really go, written by the owner. Keys are Matrix channels as the set counts them
/// ("1", "3/4"), or a Matrix Windows device's full name.
#[derive(Deserialize, Default, Debug)]
#[serde(deny_unknown_fields)]
pub struct Map {
    #[serde(default)]
    pub inputs: BTreeMap<String, Input>,
    /// "own" for a return that programs record, else the real device's name.
    #[serde(default)]
    pub outputs: BTreeMap<String, String>,
}

/// "own", or the real input this Matrix channel is fed by.
#[derive(Deserialize, Debug, Clone)]
#[serde(untagged)]
pub enum Input {
    Word(String),
    Device {
        device: String,
        #[serde(default)]
        input: String,
    },
}

impl Map {
    pub fn read(text: &str) -> Result<Map, String> {
        let map: Map = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| format!("the map file is not right: {e}"))?;
        for (key, to) in &map.inputs {
            match to {
                Input::Word(w) if w != OWN => return Err(format!("map input \"{key}\" must be \"own\" or {{\"device\", \"input\"}}, not \"{w}\"")),
                Input::Device { device, .. } if device.trim().is_empty() || is_matrix(device) => {
                    return Err(format!("map input \"{key}\" must name a real device, not Matrix"))
                }
                _ => {}
            }
        }
        if let Some((key, _)) = map.outputs.iter().find(|(_, d)| d.trim().is_empty() || is_matrix(d)) {
            return Err(format!("map output \"{key}\" must be \"own\" or a real device, not Matrix"));
        }
        let inputs = map.inputs.values().filter_map(|i| match i {
            Input::Device { device, .. } => Some(device),
            Input::Word(_) => None,
        });
        let mut drivers: Vec<String> = inputs
            .chain(map.outputs.values())
            .filter_map(|d| asio::strip(d.trim()).map(|a| asio::split_channels(a).0.to_ascii_lowercase()))
            .collect();
        drivers.sort();
        drivers.dedup();
        if drivers.len() > 1 {
            return Err(format!("the map names two ASIO drivers ({}), and Etcher can only use one at a time", drivers.join(", ")));
        }
        Ok(map)
    }
}

#[derive(Serialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    OwnDevice,
    Direct,
    Stays,
    NeedsChoice,
}

/// What happens to a track's `input`. `Clear` is only for a new virtual device, where the old Matrix channel
/// ("3/4") would point past the end of a stereo device. A direct move that names no input leaves it alone.
#[derive(Debug, Clone)]
enum InputWrite {
    Set(String),
    Clear,
    Keep,
}

#[derive(Debug, Clone)]
enum Edit {
    From { device: String, input: InputWrite },
    To(String),
}

#[derive(Serialize, Debug, Clone)]
pub struct Change {
    pub role: &'static str,
    pub id: String,
    pub name: String,
    pub action: Action,
    pub from: String,
    pub to: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub why: String,
    /// What Matrix calls the old end: `Desktop Output`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub was: Option<String>,
    #[serde(skip)]
    index: usize,
    #[serde(skip)]
    key: String,
    #[serde(skip)]
    edit: Option<Edit>,
}

impl Change {
    fn new(role: &'static str, index: usize, id: &str, name: &str, now: String) -> Change {
        Change {
            role,
            id: id.into(),
            name: name.into(),
            action: Action::Stays,
            from: now.clone(),
            to: now,
            why: String::new(),
            was: None,
            index,
            key: String::new(),
            edit: None,
        }
    }

    fn set(&mut self, action: Action, to: String, edit: Edit) {
        (self.action, self.to, self.edit) = (action, to, Some(edit));
    }

    fn choose(&mut self, why: String) {
        (self.action, self.to, self.why, self.edit) = (Action::NeedsChoice, "needs a choice".into(), why, None);
    }
}

/// A device to make before the new set is used, in the shape the device host takes.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub kind: &'static str,
}

#[derive(Serialize, Debug)]
pub struct Plan {
    pub changes: Vec<Change>,
    pub devices: Vec<Device>,
    #[serde(skip)]
    before: Value,
}

impl Plan {
    pub fn count(&self, action: Action) -> usize {
        self.changes.iter().filter(|c| c.action == action).count()
    }
}

fn is_matrix(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.contains("vb-matrix") || n.contains("vb-audio matrix")
}

/// The Matrix ASIO driver the set runs on, to read its channel names from Matrix's settings.
pub fn matrix_driver(set: &Value) -> Option<String> {
    let s = read_set(set).ok()?;
    let heard = s.tracks.iter().filter_map(|t| t.from.as_ref().map(SourceSpec::name));
    let played = s.tracks.iter().map(|t| t.to.as_str()).chain(s.returns.iter().map(|r| r.to.as_str())).chain([s.master.to.as_str()]);
    let found = heard.chain(played).map(bare).filter(|d| is_matrix(d)).find_map(|d| asio::strip(d).map(|a| asio::split_channels(a).0.to_string()));
    found
}

fn read_set(set: &Value) -> Result<Session, String> {
    if set.get("tracks").is_none() {
        return Err("that is not a set file: it has no tracks".into());
    }
    let s: Session = serde_json::from_value(set.clone()).map_err(|e| format!("that is not a set file: {e}"))?;
    s.check()?;
    Ok(s)
}

fn bare(to: &str) -> &str {
    let t = to.trim();
    t.strip_prefix("device:").map(str::trim).unwrap_or(t)
}

/// The first channel counted from 0 and how many, when the key is channels.
fn channels(key: &str) -> Option<(usize, usize)> {
    asio::split_channels(&format!("at {key}")).1
}

fn overlaps(a: &str, b: &str) -> bool {
    match (channels(a), channels(b)) {
        (Some((a, m)), Some((b, n))) => a < b + n && b < a + m,
        _ => a.eq_ignore_ascii_case(b),
    }
}

/// An ASIO source takes its channels from the strip's `input`, not from the device name.
fn input_key(device: &str, input: &str) -> String {
    if !asio::is_asio(device) {
        return device.trim().into();
    }
    match input.trim() {
        "" | "all" => "1/2".into(),
        "left" => "1".into(),
        "right" => "2".into(),
        other => other.replace(' ', ""),
    }
}

fn output_key(device: &str) -> String {
    let Some(named) = asio::strip(device) else { return device.trim().into() };
    match asio::split_channels(named).1.unwrap_or((0, 2)) {
        (first, 1) => format!("{}", first + 1),
        (first, _) => format!("{}/{}", first + 1, first + 2),
    }
}

fn old_end(device: &str, key: &str, names: &[Named]) -> (String, Option<String>) {
    if !asio::is_asio(device) {
        return (device.into(), Some(device.into()));
    }
    let was = channels(key)
        .and_then(|(first, n)| names.iter().find(|e| first + 1 < e.first + e.count && e.first < first + 1 + n))
        .map(|e| e.name.clone());
    let text = match &was {
        Some(w) => format!("Matrix channels {key} ({w})"),
        None => format!("Matrix channels {key}"),
    };
    (text, was)
}

/// The name the mixer gives a strip's device: "A-Chat" becomes "Etcher Chat".
fn device_name(strip: &str) -> String {
    let mut c = strip.chars();
    let short = match (c.next(), c.next()) {
        (Some(a), Some('-' | ' ')) if a.is_ascii_uppercase() && strip.len() > 2 => strip[2..].trim(),
        _ => strip,
    };
    format!("Etcher {short}")
}

/// Matrix's names for hardware inputs end "in 3" or "in 3/4".
fn hardware(was: &str) -> bool {
    let mut words = was.rsplit(' ');
    words.next().is_some_and(|c| channels(c).is_some()) && words.next() == Some("in")
}

fn track(i: usize, t: &Track, map: &Map, paths: &Paths) -> Change {
    let now = match &t.from {
        Some(f) => f.name().to_string(),
        None => "nothing".into(),
    };
    let mut c = Change::new("track", i, &t.id, &t.name, now);
    let Some(SourceSpec::Device { device }) = &t.from else { return c };
    if t.is_midi() || !is_matrix(device) {
        return c;
    }
    c.key = input_key(device, &t.input);
    (c.from, c.was) = old_end(device, &c.key, &paths.inputs);
    let real = t.mic == Some(true) || c.was.as_deref().is_some_and(hardware);
    match map.inputs.get(&c.key) {
        Some(Input::Device { device, input }) => {
            let to = format!("{device} {input}").trim().to_string();
            // No input in the map means "keep the channel the track already names", not "delete it".
            let write = if input.trim().is_empty() { InputWrite::Keep } else { InputWrite::Set(input.clone()) };
            c.set(Action::Direct, to, Edit::From { device: device.clone(), input: write });
        }
        // "own", or no row at all: a mic or a real interface input never becomes a virtual device.
        // The interface it goes to has to be written in the map. The name is not a guess.
        Some(Input::Word(_)) | None if real => {
            let why = format!("This is a microphone or other real input. Add \"{}\" to the map's inputs with the real device and input it comes from.", c.key);
            c.choose(why);
        }
        _ => {
            let side = match channels(&c.key).filter(|_| asio::is_asio(device)) {
                Some((first, 2)) if first % 2 == 1 => {
                    let why = format!("Channels {} straddle two Matrix devices.", c.key);
                    c.choose(why);
                    return c;
                }
                Some((first, 1)) if first % 2 == 0 => "left",
                Some((_, 1)) => "right",
                Some(_) => "",
                None => t.input.as_str(),
            };
            let to = format!("its own playback device \"{}\"", device_name(&t.name));
            let write = if side.is_empty() { InputWrite::Clear } else { InputWrite::Set(side.into()) };
            c.set(Action::OwnDevice, to, Edit::From { device: format!("etcher:{}:from", t.id), input: write });
        }
    }
    c
}

fn output(role: &'static str, i: usize, id: &str, name: &str, to: &str, map: &Map, paths: &Paths) -> Change {
    let mut c = Change::new(role, i, id, name, to.into());
    let device = bare(to);
    if !is_matrix(device) {
        return c;
    }
    c.key = output_key(device);
    (c.from, c.was) = old_end(device, &c.key, &paths.outputs);
    match map.outputs.get(&c.key).map(|d| d.trim()) {
        Some(OWN) if role == "return" => {
            let words = format!("its own recording device \"{}\"", device_name(name));
            c.set(Action::OwnDevice, words, Edit::To(format!("device:etcher:{id}:to")));
        }
        Some(OWN) => c.choose(format!("Only a return can have a recording device. Name a real device for \"{}\" in the map's outputs.", c.key)),
        Some(real) => {
            let written = if role == "main" { real.to_string() } else { format!("device:{real}") };
            c.set(Action::Direct, real.into(), Edit::To(written));
        }
        None => {
            let why = format!("Add \"{}\" to the map's outputs: \"own\" if programs record it, else the speaker or headphone device.", c.key);
            c.choose(why);
        }
    }
    c
}

/// Two strips on one Matrix device would each get a device, and only one would be given the sound.
fn split_clashes(changes: &mut [Change]) {
    let own: Vec<(usize, &'static str, String, String)> = changes
        .iter()
        .enumerate()
        .filter(|(_, c)| c.action == Action::OwnDevice)
        .map(|(i, c)| (i, c.role, c.key.clone(), c.name.clone()))
        .collect();
    for (i, role, key, _) in &own {
        if let Some((_, _, _, other)) = own.iter().find(|o| o.0 != *i && o.1 == *role && overlaps(&o.2, key)) {
            changes[*i].choose(format!("\"{other}\" uses Matrix channels {key} too, and a device cannot be shared."));
        }
    }
}

pub fn plan(set: &Value, map: &Map, paths: Option<&Paths>) -> Result<Plan, String> {
    let s = read_set(set)?;
    let none = Paths::default();
    let paths = paths.unwrap_or(&none);
    let mut changes: Vec<Change> = s.tracks.iter().enumerate().map(|(i, t)| track(i, t, map, paths)).collect();
    for (i, t) in s.tracks.iter().enumerate().filter(|(_, t)| is_matrix(&t.to)) {
        changes.push(output("track output", i, &t.id, &t.name, &t.to, map, paths));
    }
    changes.extend(s.returns.iter().enumerate().map(|(i, r)| output("return", i, &r.id, &r.name, &r.to, map, paths)));
    changes.extend(s.groups.iter().enumerate().map(|(i, g)| output("group", i, &g.id, &g.name, &g.to, map, paths)));
    changes.push(output("main", 0, "master", "Main", &s.master.to, map, paths));
    if s.routing.inputs.iter().chain(&s.routing.outputs).any(|p| [&p.name, &p.device].iter().any(|n| n.to_ascii_lowercase().contains("matrix"))) {
        let mut c = Change::new("routing", 0, "routing", "Channel routing", "Matrix ports".into());
        c.choose("The set's channel routing still names Matrix ports. Remove them in the routing view first.".into());
        changes.push(c);
    }
    split_clashes(&mut changes);
    let devices = changes
        .iter()
        .filter(|c| c.action == Action::OwnDevice)
        .map(|c| Device { id: c.id.clone(), name: device_name(&c.name), kind: if c.role == "return" { "recording" } else { "playback" } })
        .collect();
    Ok(Plan { changes, devices, before: set.clone() })
}

/// The new set. Refused while anything still needs a choice, so a set is never left half moved.
pub fn apply(plan: &Plan) -> Result<Value, String> {
    let open: Vec<&str> = plan.changes.iter().filter(|c| c.action == Action::NeedsChoice).map(|c| c.name.as_str()).collect();
    if !open.is_empty() {
        return Err(format!("Nothing written. These still need a choice: {}", open.join(", ")));
    }
    let mut set = plan.before.clone();
    for c in &plan.changes {
        match &c.edit {
            Some(Edit::From { device, input }) => {
                let strip = &mut set["tracks"][c.index];
                // One key only. Anything else on `from` (a field this version doesn't know) stays.
                strip["from"]["device"] = json!(device);
                match input {
                    InputWrite::Set(v) => strip["input"] = json!(v),
                    InputWrite::Clear => {
                        if let Some(o) = strip.as_object_mut() {
                            o.remove("input");
                        }
                    }
                    InputWrite::Keep => {}
                }
            }
            Some(Edit::To(to)) => match c.role {
                "main" => set["master"]["to"] = json!(to),
                "return" => set["returns"][c.index]["to"] = json!(to),
                "group" => set["groups"][c.index]["to"] = json!(to),
                _ => set["tracks"][c.index]["to"] = json!(to),
            },
            None => {}
        }
    }
    read_set(&set)?;
    Ok(set)
}

/// Writes a file that was not there before, so the old set can never be written over.
pub fn write_new(path: &Path, set: &Value) -> Result<(), String> {
    let body = serde_json::to_string_pretty(set).map_err(|e| e.to_string())? + "\n";
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            format!("{} is already there, and this never writes over a file. Pick a new name.", path.display())
        } else {
            format!("cannot write {}: {e}", path.display())
        }
    })?;
    file.write_all(body.as_bytes()).and_then(|_| file.sync_all()).map_err(|e| {
        let _ = std::fs::remove_file(path);
        format!("cannot write {}: {e}", path.display())
    })
}

/// A sound device Windows shows now.
pub struct Seen {
    pub id: String,
    pub name: String,
    pub render: bool,
    pub default: bool,
}

/// A program's own device picks, as the device host lists them.
#[derive(Deserialize, Default)]
pub struct Program {
    pub exe: String,
    #[serde(default)]
    pub output_device: Option<String>,
    #[serde(default)]
    pub input_device: Option<String>,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct Pick {
    /// The program, or empty for Windows' own default and for the list of names.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub exe: String,
    pub direction: &'static str,
    pub old: String,
    /// None when nothing in the plan takes this device's place.
    pub new: Option<String>,
}

#[derive(Serialize, Debug, Default)]
pub struct Picks {
    pub names: Vec<Pick>,
    pub defaults: Vec<Pick>,
    pub programs: Vec<Pick>,
}

fn direction(render: bool) -> &'static str {
    if render { "output" } else { "input" }
}

/// "Desktop Output (VAIO 1) (VB-Audio Matrix VAIO)" is Matrix's "Desktop Output".
fn base(name: &str) -> &str {
    name.split(" (VAIO").next().unwrap_or(name).trim()
}

/// Old device to new, for whoever changes Windows later. Nothing here changes it.
pub fn picks(plan: &Plan, devices: &[Seen], programs: &[Program]) -> Picks {
    let names: Vec<Pick> = plan
        .changes
        .iter()
        .filter(|c| c.action == Action::OwnDevice)
        .filter_map(|c| {
            let new = Some(device_name(&c.name));
            c.was.as_ref().map(|was| Pick { exe: String::new(), direction: direction(c.role == "track"), old: base(was).into(), new })
        })
        .collect();
    let swap = |exe: &str, d: &Seen| {
        let direction = direction(d.render);
        let new = names.iter().find(|n| n.direction == direction && n.old == base(&d.name)).and_then(|n| n.new.clone());
        Pick { exe: exe.into(), direction, old: d.name.clone(), new }
    };
    let defaults = devices.iter().filter(|d| d.default && is_matrix(&d.name)).map(|d| swap("", d)).collect();
    let mut given = Vec::new();
    for p in programs {
        for id in [&p.output_device, &p.input_device].into_iter().flatten() {
            if let Some(d) = devices.iter().find(|d| d.id.eq_ignore_ascii_case(id) && is_matrix(&d.name)) {
                given.push(swap(&p.exe, d));
            }
        }
    }
    Picks { names, defaults, programs: given }
}

pub fn words(plan: &Plan, picks: &Picks) -> String {
    let mut out = format!(
        "{} get their own device, {} go straight to a real device, {} stay, {} need a choice.\n",
        plan.count(Action::OwnDevice),
        plan.count(Action::Direct),
        plan.count(Action::Stays),
        plan.count(Action::NeedsChoice)
    );
    for c in &plan.changes {
        let line = match c.action {
            Action::Stays => format!("{} {}: stays on {}", c.role, c.name, c.from),
            Action::NeedsChoice => format!("{} {}: NEEDS A CHOICE, now {}. {}", c.role, c.name, c.from, c.why),
            _ => format!("{} {}: {} -> {}", c.role, c.name, c.from, c.to),
        };
        out += &format!("  {line}\n");
    }
    for (title, list) in [("Device names to re-pick inside programs", &picks.names), ("Windows defaults", &picks.defaults), ("Programs with their own pick", &picks.programs)] {
        if list.is_empty() {
            continue;
        }
        out += &format!("{title} (not changed by this):\n");
        for p in list {
            let who = if p.exe.is_empty() { String::new() } else { format!("{} ", p.exe) };
            let new = p.new.as_deref().unwrap_or("needs a choice");
            out += &format!("  {who}{}: {} -> {new}\n", p.direction, p.old);
        }
    }
    out += "Etcher's own ASIO and solo-listen settings are not part of a set; check them after the move.\n";
    out += "Undo: open the old set file again. It is never changed.\n";
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASIO: &str = "asio:VB-Matrix VASIO-32";

    fn set() -> Value {
        json!({
            "version": 2,
            "someday": {"kept": true},
            "tracks": [
                {"id": "voice", "name": "Voice", "from": {"device": ASIO}, "input": "1", "mic": true, "to": "none", "mute": true,
                 "sends": {"chat": {"level": 0.5, "pre": true}}, "extra": 7},
                {"id": "browser", "name": "Browser", "from": {"device": ASIO, "note": "x"}, "input": "3/4", "to": "none", "volume": 0.25},
                {"id": "game", "name": "Game", "from": {"process": "game.exe"}, "to": "master"},
                {"id": "empty", "name": "Empty", "to": "none"}
            ],
            "returns": [
                {"id": "chat", "name": "A-Chat", "to": format!("device:{ASIO} 3/4"), "effects": "Polish"},
                {"id": "phones", "name": "Phones", "to": "master"},
                {"id": "room", "name": "Room", "to": format!("device:{ASIO} 9/10")}
            ],
            "master": {"to": format!("{ASIO} 1/2"), "volume": 0.5}
        })
    }

    fn map() -> Map {
        Map::read(
            r#"{"inputs": {"1": {"device": "asio:StageBox ASIO", "input": "3"}},
                "outputs": {"1/2": "asio:StageBox ASIO 3/4", "3/4": "own", "9/10": "Room Speakers"}}"#,
        )
        .unwrap()
    }

    fn paths() -> Paths {
        let n = |first, name: &str| Named { first, count: 2, name: name.into() };
        Paths { inputs: vec![n(3, "Desk Output")], outputs: vec![n(3, "Desk Input")] }
    }

    fn actions(p: &Plan) -> Vec<(&str, Action)> {
        p.changes.iter().map(|c| (c.id.as_str(), c.action)).collect()
    }

    #[test]
    fn every_strip_is_listed_and_placed() {
        use Action::*;
        let p = plan(&set(), &map(), Some(&paths())).unwrap();
        assert_eq!(
            actions(&p),
            vec![("voice", Direct), ("browser", OwnDevice), ("game", Stays), ("empty", Stays), ("chat", OwnDevice), ("phones", Stays), ("room", Direct), ("master", Direct)]
        );
        assert_eq!(
            p.devices,
            vec![
                Device { id: "browser".into(), name: "Etcher Browser".into(), kind: "playback" },
                Device { id: "chat".into(), name: "Etcher Chat".into(), kind: "recording" },
            ]
        );
    }

    #[test]
    fn apply_changes_routing_and_nothing_else() {
        let new = apply(&plan(&set(), &map(), None).unwrap()).unwrap();
        let mut want = set();
        want["tracks"][0]["from"]["device"] = json!("asio:StageBox ASIO");
        want["tracks"][0]["input"] = json!("3");
        want["tracks"][1]["from"]["device"] = json!("etcher:browser:from");
        want["tracks"][1].as_object_mut().unwrap().remove("input");
        want["returns"][0]["to"] = json!("device:etcher:chat:to");
        want["returns"][2]["to"] = json!("device:Room Speakers");
        want["master"]["to"] = json!("asio:StageBox ASIO 3/4");
        assert_eq!(new, want);
    }

    #[test]
    fn without_a_map_nothing_physical_is_guessed() {
        use Action::*;
        let p = plan(&set(), &Map::default(), None).unwrap();
        assert_eq!(
            actions(&p),
            vec![("voice", NeedsChoice), ("browser", OwnDevice), ("game", Stays), ("empty", Stays), ("chat", NeedsChoice), ("phones", Stays), ("room", NeedsChoice), ("master", NeedsChoice)]
        );
        assert!(apply(&p).unwrap_err().contains("Voice"));
    }

    #[test]
    fn a_hardware_input_is_never_given_a_device() {
        let paths = Paths { inputs: vec![Named { first: 3, count: 2, name: "StageBox in 5/6".into() }], outputs: Vec::new() };
        let p = plan(&set(), &Map::default(), Some(&paths)).unwrap();
        assert_eq!(p.changes[1].action, Action::NeedsChoice);
    }

    #[test]
    fn a_microphone_mapped_to_own_is_not_given_a_device() {
        let m = Map::read(r#"{"inputs": {"1": "own"}}"#).unwrap();
        let p = plan(&set(), &m, None).unwrap();
        assert_eq!(p.changes[0].action, Action::NeedsChoice);
        assert!(p.devices.iter().all(|d| d.id != "voice"));
    }

    #[test]
    fn a_direct_move_without_a_new_input_keeps_the_old_one() {
        let m = Map::read(
            r#"{"inputs": {"1": {"device": "asio:StageBox ASIO"}},
                "outputs": {"1/2": "asio:StageBox ASIO 3/4", "3/4": "own", "9/10": "Room Speakers"}}"#,
        )
        .unwrap();
        let new = apply(&plan(&set(), &m, None).unwrap()).unwrap();
        assert_eq!(new["tracks"][0]["from"]["device"], json!("asio:StageBox ASIO"));
        assert_eq!(new["tracks"][0]["input"], json!("1"));
        assert_eq!(new["tracks"][0]["extra"], json!(7));
    }

    #[test]
    fn a_matrix_windows_device_keeps_its_input_pick() {
        let mut s = set();
        s["tracks"][1]["from"] = json!({ "device": "Desk Output (VAIO 1) (VB-Audio Matrix VAIO)" });
        s["tracks"][1]["input"] = json!("left");
        let new = apply(&plan(&s, &map(), None).unwrap()).unwrap();
        assert_eq!(new["tracks"][1]["from"]["device"], json!("etcher:browser:from"));
        assert_eq!(new["tracks"][1]["input"], json!("left"));
    }

    #[test]
    fn a_shared_matrix_channel_is_not_split() {
        let mut s = set();
        s["tracks"][3]["from"] = json!({ "device": ASIO });
        s["tracks"][3]["input"] = json!("4");
        let p = plan(&s, &map(), None).unwrap();
        assert_eq!(p.changes[1].action, Action::NeedsChoice);
        assert_eq!(p.changes[3].action, Action::NeedsChoice);
        assert_eq!(p.devices.len(), 1);
    }

    #[test]
    fn one_channel_keeps_its_side() {
        let mut s = set();
        s["tracks"][1]["input"] = json!("4");
        let new = apply(&plan(&s, &map(), None).unwrap()).unwrap();
        assert_eq!(new["tracks"][1]["input"], json!("right"));
    }

    #[test]
    fn a_moved_set_has_nothing_left_to_move() {
        let new = apply(&plan(&set(), &map(), None).unwrap()).unwrap();
        let again = plan(&new, &Map::default(), None).unwrap();
        assert_eq!(again.count(Action::Stays), again.changes.len());
        assert_eq!(apply(&again).unwrap(), new);
    }

    #[test]
    fn a_map_cannot_point_back_at_matrix() {
        assert!(Map::read(r#"{"outputs": {"1/2": "asio:VB-Matrix VASIO-32 3/4"}}"#).is_err());
        assert!(Map::read(r#"{"inputs": {"1": "mine"}}"#).is_err());
        assert!(Map::read(r#"{"input": {}}"#).is_err());
        assert!(Map::read(r#"{"outputs": {"1/2": "asio:One", "3/4": "asio:Two 3/4"}}"#).is_err());
    }

    #[test]
    fn windows_picks_follow_the_names() {
        let p = plan(&set(), &map(), Some(&paths())).unwrap();
        let seen = |id: &str, name: &str, render, default| Seen { id: id.into(), name: name.into(), render, default };
        let devices = [
            seen("{a}", "Desk Output (VAIO 1) (VB-Audio Matrix VAIO)", true, true),
            seen("{b}", "Desk Input (VAIO 1) (VB-Audio Matrix VAIO)", false, false),
            seen("{c}", "Room Speakers", true, false),
        ];
        let programs = [Program { exe: "talk.exe".into(), output_device: Some("{c}".into()), input_device: Some("{B}".into()) }];
        let got = picks(&p, &devices, &programs);
        assert_eq!(got.defaults.len(), 1);
        assert_eq!(got.defaults[0].new.as_deref(), Some("Etcher Browser"));
        assert_eq!(got.programs.len(), 1);
        assert_eq!((got.programs[0].direction, got.programs[0].new.as_deref()), ("input", Some("Etcher Chat")));
    }

    #[test]
    fn a_file_is_never_written_over() {
        let dir = std::env::temp_dir().join(format!("etcher-moveover-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let old = dir.join("old.json");
        std::fs::write(&old, "keep me").unwrap();
        assert!(write_new(&old, &set()).is_err());
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "keep me");
        let new = dir.join("new.json");
        let _ = std::fs::remove_file(&new);
        write_new(&new, &set()).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&std::fs::read_to_string(&new).unwrap()).unwrap(), set());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
