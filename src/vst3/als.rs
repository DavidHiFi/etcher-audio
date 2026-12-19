//! Reading an Ableton Live set (.als) and bringing its plugin racks over: every
//! rack, the plugins inside it in order with their saved settings, and the
//! Ableton gate and limiter turned into Etcher's own.

use std::io::Read;
use std::path::Path;

use roxmltree::Node;
use serde::Serialize;

use crate::fx::{ChainCfg, EffectCfg};

#[derive(Serialize, Clone, Debug)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Device {
    /// An Audio Effect Rack. Each branch runs in parallel in Ableton.
    Rack { name: String, on: bool, branches: Vec<Branch> },
    Plugin(PluginEntry),
    /// An Ableton device Etcher has its own version of.
    Native { kind: String, name: String, on: bool, params: Vec<(String, f32)> },
    /// An Ableton device Etcher cannot bring over.
    Skipped { name: String, on: bool },
}

#[derive(Serialize, Clone, Debug)]
pub struct Branch {
    pub name: String,
    pub devices: Vec<Device>,
}

#[derive(Serialize, Clone, Debug)]
pub struct PluginEntry {
    pub uid: String,
    pub name: String,
    pub on: bool,
    /// The racks it sits in, outermost first.
    pub rack: Vec<String>,
    #[serde(skip)]
    pub state: Vec<u8>,
    #[serde(skip)]
    pub ctrl: Vec<u8>,
    pub state_bytes: usize,
    pub ctrl_bytes: usize,
    /// "vst3" or "vst2".
    pub format: String,
    /// Where Live found an old (VST2) plugin's file.
    pub path: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct Track {
    pub name: String,
    pub devices: Vec<Device>,
}

/// Read a .als file (gzip XML) and list each track's devices.
pub fn read(path: &Path) -> Result<Vec<Track>, String> {
    let raw = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut xml = String::new();
    if raw.starts_with(&[0x1f, 0x8b]) {
        flate2::read::GzDecoder::new(&raw[..]).read_to_string(&mut xml).map_err(|e| format!("{} is not a readable Live set: {e}", path.display()))?;
    } else {
        xml = String::from_utf8(raw).map_err(|_| format!("{} is not a Live set", path.display()))?;
    }
    parse(&xml)
}

pub fn parse(xml: &str) -> Result<Vec<Track>, String> {
    let doc = roxmltree::Document::parse_with_options(xml, roxmltree::ParsingOptions { allow_dtd: true, nodes_limit: u32::MAX })
        .map_err(|e| format!("the Live set's XML is damaged: {e}"))?;
    let tracks = doc.descendants().find(|n| n.has_tag_name("Tracks")).ok_or("the Live set has no tracks")?;
    let mut out = Vec::new();
    for t in tracks.children().filter(|n| n.is_element()) {
        let name = child(t, "Name").and_then(|n| value(n, "EffectiveName")).unwrap_or_default();
        let devices = child(t, "DeviceChain")
            .and_then(|dc| child(dc, "DeviceChain"))
            .and_then(|dc| child(dc, "Devices"))
            .map(|d| devices(d, &[]))
            .unwrap_or_default();
        out.push(Track { name, devices });
    }
    // Return and main tracks carry effects too.
    for tag in ["MainTrack", "MasterTrack"] {
        if let Some(t) = doc.descendants().find(|n| n.has_tag_name(tag)) {
            if let Some(d) = child(t, "DeviceChain").and_then(|dc| child(dc, "DeviceChain")).and_then(|dc| child(dc, "Devices")) {
                out.push(Track { name: "Main".into(), devices: devices(d, &[]) });
            }
            break;
        }
    }
    Ok(out)
}

fn child<'a, 'i>(n: Node<'a, 'i>, tag: &str) -> Option<Node<'a, 'i>> {
    n.children().find(|c| c.has_tag_name(tag))
}

fn value(n: Node, tag: &str) -> Option<String> {
    child(n, tag).and_then(|c| c.attribute("Value")).map(str::to_string)
}

/// A device setting's own value: <Tag><Manual Value="..."/></Tag>.
fn manual(n: Node, tag: &str) -> Option<String> {
    child(n, tag).and_then(|c| value(c, "Manual"))
}

fn manual_f(n: Node, tag: &str) -> Option<f32> {
    manual(n, tag)?.parse().ok()
}

fn is_on(n: Node) -> bool {
    manual(n, "On").map(|v| v == "true").unwrap_or(true)
}

fn unhex(s: &str) -> Vec<u8> {
    let digits: Vec<u8> = s.bytes().filter(|b| b.is_ascii_hexdigit()).collect();
    digits
        .chunks_exact(2)
        .map(|p| {
            let h = |c: u8| (c as char).to_digit(16).unwrap_or(0) as u8;
            (h(p[0]) << 4) | h(p[1])
        })
        .collect()
}

fn devices(list: Node, rack: &[String]) -> Vec<Device> {
    list.children().filter(|n| n.is_element()).filter_map(|d| device(d, rack)).collect()
}

fn device(d: Node, rack: &[String]) -> Option<Device> {
    let on = is_on(d);
    let user = value(d, "UserName").unwrap_or_default();
    match d.tag_name().name() {
        // Ableton's Stereo Widener rack (mid and side branches with an echo
        // on the side) is one effect in Etcher.
        "AudioEffectGroupDevice" if user.to_lowercase().starts_with("stereo widener") => {
            Some(Device::Native { kind: "width".into(), name: "Stereo Widener".into(), on, params: vec![("width".into(), 160.0), ("spread".into(), 12.0)] })
        }
        "AudioEffectGroupDevice" => {
            let name = if user.is_empty() { "Audio Effect Rack".to_string() } else { user };
            let mut inner = rack.to_vec();
            inner.push(name.clone());
            let branches = child(d, "Branches")
                .map(|b| {
                    b.children()
                        .filter(|n| n.has_tag_name("AudioEffectBranch"))
                        .map(|br| {
                            let bname = child(br, "Name").and_then(|n| value(n, "UserName")).filter(|s| !s.is_empty()).unwrap_or_default();
                            let devs = child(br, "DeviceChain")
                                .and_then(|dc| dc.children().find(|c| c.is_element()))
                                .and_then(|dc| child(dc, "Devices"))
                                .map(|l| devices(l, &inner))
                                .unwrap_or_default();
                            Branch { name: bname, devices: devs }
                        })
                        .collect()
                })
                .unwrap_or_default();
            Some(Device::Rack { name, on, branches })
        }
        "PluginDevice" => {
            let desc = child(d, "PluginDesc")?;
            if let Some(info) = child(desc, "Vst3PluginInfo") {
                let preset = child(info, "Preset").and_then(|p| child(p, "Vst3Preset"));
                let uid_node = child(info, "Uid").or_else(|| preset.and_then(|p| child(p, "Uid")))?;
                let field = |i: usize| value(uid_node, &format!("Fields.{i}")).and_then(|v| v.parse::<i64>().ok()).map(|v| v as i32 as u32);
                let uid = format!("{:08X}{:08X}{:08X}{:08X}", field(0)?, field(1)?, field(2)?, field(3)?);
                let name = value(info, "Name").unwrap_or_default();
                let state = preset.and_then(|p| child(p, "ProcessorState")).and_then(|n| n.text()).map(unhex).unwrap_or_default();
                let ctrl = preset.and_then(|p| child(p, "ControllerState")).and_then(|n| n.text()).map(unhex).unwrap_or_default();
                Some(Device::Plugin(PluginEntry {
                    uid,
                    name: if user.is_empty() { name } else { user },
                    on,
                    rack: rack.to_vec(),
                    state_bytes: state.len(),
                    ctrl_bytes: ctrl.len(),
                    state,
                    ctrl,
                    format: "vst3".into(),
                    path: String::new(),
                }))
            } else {
                let info = child(desc, "VstPluginInfo")?;
                let name = value(info, "PlugName").unwrap_or_default();
                let preset = child(info, "Preset").and_then(|p| child(p, "VstPreset"));
                // The plugin's own number is also kept inside the preset.
                let uid = value(info, "UniqueId")
                    .or_else(|| preset.and_then(|p| value(p, "UniqueId")))
                    .and_then(|v| crate::vst2::parse_uid(&v))
                    .map(crate::vst2::uid_string)
                    .unwrap_or_default();
                let path = value(info, "Path").unwrap_or_default();
                // Live stores the plugin's own saved block as hex.
                let state = preset.and_then(|p| child(p, "Buffer")).and_then(|n| n.text()).map(unhex).unwrap_or_default();
                Some(Device::Plugin(PluginEntry {
                    uid,
                    name: if user.is_empty() { name } else { user },
                    on,
                    rack: rack.to_vec(),
                    state_bytes: state.len(),
                    ctrl_bytes: 0,
                    state,
                    ctrl: Vec::new(),
                    format: "vst2".into(),
                    path,
                }))
            }
        }
        "Gate" => {
            let db = |lin: f32| if lin > 0.0 { 20.0 * lin.log10() } else { -90.0 };
            let mut p = vec![];
            if let Some(v) = manual_f(d, "Threshold") {
                p.push(("open".to_string(), db(v).clamp(-90.0, 0.0)));
            }
            if let Some(v) = manual_f(d, "Return") {
                p.push(("close_gap".into(), v.clamp(0.0, 20.0)));
            }
            if let Some(v) = manual_f(d, "Attack") {
                p.push(("attack".into(), v.clamp(0.1, 50.0)));
            }
            if let Some(v) = manual_f(d, "Hold") {
                p.push(("hold".into(), v.clamp(0.0, 1000.0)));
            }
            if let Some(v) = manual_f(d, "Release") {
                p.push(("release".into(), v.clamp(5.0, 2000.0)));
            }
            if let Some(v) = manual_f(d, "Gain") {
                p.push(("floor".into(), v.clamp(-90.0, 0.0)));
            }
            Some(Device::Native { kind: "gate".into(), name: if user.is_empty() { "Gate".into() } else { user }, on, params: p })
        }
        "Limiter" => {
            let mut p = vec![];
            if let Some(v) = manual_f(d, "Gain") {
                p.push(("push".to_string(), v.clamp(0.0, 24.0)));
            }
            if let Some(v) = manual_f(d, "Ceiling") {
                p.push(("ceiling".into(), v.clamp(-24.0, 0.0)));
            }
            // Live keeps the release in seconds.
            if let Some(v) = manual_f(d, "Release") {
                p.push(("release".into(), (v * 1000.0).clamp(5.0, 1000.0)));
            }
            // Live's look-ahead is a choice of 1.5, 3 or 6 ms.
            if let Some(v) = manual_f(d, "Lookahead") {
                p.push(("lookahead".into(), [1.5, 3.0, 6.0][(v.max(0.0) as usize).min(2)]));
            }
            Some(Device::Native { kind: "limiter".into(), name: if user.is_empty() { "Limiter".into() } else { user }, on, params: p })
        }
        "Eq8" => {
            // Live's EQ Eight: Bands.0 to Bands.7, each holding ParameterA
            // (the main one; ParameterB is the stereo-split partner). The shape
            // numbers are Live's Mode and mean the same in Etcher's eq8.
            let mut p = vec![];
            for i in 0..8usize {
                let Some(b) = child(d, &format!("Bands.{i}")) else { continue };
                let Some(par) = child(b, "ParameterA") else { continue };
                let n = i + 1;
                // Only the switched-on flag is left to defaults when off, so a
                // band copied while off still holds its shape for later.
                if manual(par, "IsOn").map(|v| v == "true").unwrap_or(false) {
                    p.push((format!("b{n}on"), 1.0));
                }
                p.push((format!("b{n}type"), manual_f(par, "Mode").unwrap_or(3.0).clamp(0.0, 7.0)));
                p.push((format!("b{n}freq"), manual_f(par, "Freq").unwrap_or(1000.0).clamp(20.0, 20000.0)));
                p.push((format!("b{n}gain"), manual_f(par, "Gain").unwrap_or(0.0).clamp(-15.0, 15.0)));
                p.push((format!("b{n}q"), manual_f(par, "Q").unwrap_or(1.0).clamp(0.1, 12.0)));
            }
            Some(Device::Native { kind: "eq8".into(), name: if user.is_empty() { "EQ Eight".into() } else { user }, on, params: p })
        }
        "Looper" => {
            let mut p = vec![];
            if let Some(v) = manual_f(d, "Feedback") {
                p.push(("feedback".to_string(), (v * 100.0).clamp(0.0, 100.0)));
            }
            if manual(d, "Reverse").as_deref() == Some("true") {
                p.push(("reverse".into(), 1.0));
            }
            if let Some(v) = manual_f(d, "Pitch").filter(|v| *v != 0.0) {
                p.push(("speed".into(), v.clamp(-24.0, 24.0)));
            }
            Some(Device::Native { kind: "looper".into(), name: named(&user, "Looper"), on, params: p })
        }
        // Live keeps Channel EQ's gains as plain multipliers (1 is no change).
        "ChannelEq" => {
            let db = |lin: f32| if lin > 0.0 { 20.0 * lin.log10() } else { -15.0 };
            let mut p = vec![];
            if manual(d, "HighpassOn").as_deref() == Some("true") {
                p.push(("hp".to_string(), 1.0));
            }
            if let Some(v) = manual_f(d, "LowShelfGain") {
                p.push(("low".into(), db(v).clamp(-15.0, 15.0)));
            }
            if let Some(v) = manual_f(d, "MidFrequency") {
                p.push(("mid_freq".into(), v.clamp(120.0, 7500.0)));
            }
            if let Some(v) = manual_f(d, "MidGain") {
                p.push(("mid".into(), db(v).clamp(-12.0, 12.0)));
            }
            if let Some(v) = manual_f(d, "HighShelfGain") {
                p.push(("high".into(), db(v).clamp(-15.0, 15.0)));
            }
            if let Some(v) = manual_f(d, "Gain") {
                p.push(("out".into(), db(v).clamp(-12.0, 12.0)));
            }
            Some(Device::Native { kind: "channel-eq".into(), name: named(&user, "Channel EQ"), on, params: p })
        }
        "BeatRepeat" => Some(Device::Native { kind: "repeat".into(), name: named(&user, "Beat Repeat"), on, params: vec![("mix".into(), 100.0)] }),
        "Hybrid" => {
            let wet = manual_f(d, "DryWet").map(|v| (v * 100.0).clamp(0.0, 100.0));
            if user.to_lowercase().contains("phone") {
                Some(Device::Native { kind: "phone".into(), name: user, on, params: vec![("mix".into(), 100.0)] })
            } else {
                Some(Device::Native { kind: "reverb".into(), name: named(&user, "Hybrid Reverb"), on, params: wet.map(|w| vec![("mix".into(), w)]).unwrap_or_default() })
            }
        }
        "Saturator" => {
            let mut p = vec![];
            if let Some(v) = manual_f(d, "PreDrive") {
                p.push(("drive".to_string(), v.clamp(0.0, 40.0)));
            }
            if let Some(v) = manual_f(d, "PostDrive") {
                p.push(("output".into(), v.clamp(-24.0, 6.0)));
            }
            if let Some(v) = manual_f(d, "DryWet") {
                p.push(("mix".into(), (v * 100.0).clamp(0.0, 100.0)));
            }
            Some(Device::Native { kind: "distortion".into(), name: named(&user, "Saturator"), on, params: p })
        }
        "Shifter" => {
            // Live's Shifter: only the plain pitch mode (0) maps onto Etcher's
            // pitch effect. The ring and noise modes are different animals.
            if manual_f(d, "Global_ShifterMode").unwrap_or(0.0) == 0.0 {
                let mut p = vec![];
                let coarse = manual_f(d, "Pitch_Coarse").unwrap_or(0.0);
                if let Some(fine) = manual_f(d, "Pitch_Fine") {
                    p.push(("semitones".to_string(), (coarse + fine / 100.0).clamp(-48.0, 48.0)));
                } else {
                    p.push(("semitones".to_string(), coarse.clamp(-48.0, 48.0)));
                }
                if let Some(v) = manual_f(d, "Pitch_WindowSize") {
                    p.push(("smooth".into(), (v * 1000.0).clamp(20.0, 500.0)));
                }
                if let Some(v) = manual_f(d, "Global_DryWet") {
                    p.push(("mix".into(), (v * 100.0).clamp(0.0, 100.0)));
                }
                Some(Device::Native { kind: "pitch".into(), name: named(&user, "Shifter"), on, params: p })
            } else {
                Some(Device::Skipped { name: named(&user, "Shifter"), on })
            }
        }
        "Transmute" => {
            // Live's Transmute: a bank of ringing harmonics. Dial mode 0 keeps
            // the base in Hz; mode 1 keeps a MIDI note instead.
            let mut p = vec![];
            let mode = child(d, "PartialFrequencies_FrequencyDialMode")
                .and_then(|m| m.attribute("Value"))
                .and_then(|v| v.parse::<f32>().ok())
                .unwrap_or(0.0);
            let freq = if mode == 0.0 {
                manual_f(d, "PartialFrequencies_FrequencyHz")
            } else {
                manual_f(d, "PartialFrequencies_FrequencyNote").map(|n| 440.0 * 2f32.powf((n - 69.0) / 12.0))
            };
            if let Some(v) = freq {
                p.push(("freq".to_string(), v.clamp(30.0, 8000.0)));
            }
            if let Some(v) = manual_f(d, "PartialFrequencies_Shift") {
                p.push(("shift".into(), v.clamp(-48.0, 48.0)));
            }
            if let Some(v) = manual_f(d, "PartialFrequencies_PartialStretch") {
                p.push(("stretch".into(), (v * 100.0).clamp(-100.0, 100.0)));
            }
            if let Some(v) = manual_f(d, "Global_NumHarmonics") {
                p.push(("harmonics".into(), v.round().clamp(1.0, 256.0)));
            }
            if let Some(v) = manual_f(d, "DecayDamping_DecayTime") {
                p.push(("decay".into(), (v * 1000.0).clamp(5.0, 10000.0)));
            }
            if let Some(v) = manual_f(d, "DecayDamping_HighFreqDamp") {
                p.push(("hdamp".into(), (v * 100.0).clamp(0.0, 100.0)));
            }
            if let Some(v) = manual_f(d, "DecayDamping_LowFreqDamp") {
                p.push(("ldamp".into(), (v * 100.0).clamp(0.0, 100.0)));
            }
            if let Some(v) = manual_f(d, "Global_Unison") {
                p.push(("voices".into(), v.round().clamp(1.0, 4.0)));
            }
            if let Some(v) = manual_f(d, "Global_UnisonAmount") {
                p.push(("detune".into(), (v * 50.0).clamp(0.0, 50.0)));
            }
            if let Some(v) = manual_f(d, "Modulation_ModRate") {
                p.push(("wobble_rate".into(), v.clamp(0.05, 20.0)));
            }
            if let Some(v) = manual_f(d, "Modulation_PitchModAmount") {
                p.push(("wobble".into(), v.clamp(0.0, 1200.0)));
            }
            if let Some(v) = manual_f(d, "Global_InputSend") {
                p.push(("input".into(), v.clamp(-24.0, 36.0)));
            }
            if let Some(v) = manual_f(d, "Global_DryWet") {
                p.push(("mix".into(), (v * 100.0).clamp(0.0, 100.0)));
            }
            Some(Device::Native { kind: "resonator".into(), name: named(&user, "Transmute"), on, params: p })
        }
        "Echo" => {
            let ms = |t: &str| manual_f(d, t).map(|v| (v * 1000.0).clamp(0.0, 2000.0));
            let mut p = vec![];
            if let Some(v) = ms("Delay_TimeL") {
                p.push(("left".to_string(), v));
            }
            if let Some(v) = ms("Delay_TimeR") {
                p.push(("right".into(), v));
            }
            p.push(("feedback".into(), manual_f(d, "Feedback").map(|v| (v * 100.0).clamp(0.0, 95.0)).unwrap_or(0.0)));
            if let Some(v) = manual_f(d, "DryWet") {
                p.push(("mix".into(), (v * 100.0).clamp(0.0, 100.0)));
            }
            Some(Device::Native { kind: "delay".into(), name: named(&user, "Echo"), on, params: p })
        }
        "MxDeviceAudioEffect" => {
            let path = d.descendants().filter(|n| n.has_tag_name("RelativePath")).filter_map(|n| n.attribute("Value")).find(|v| v.contains("Devices/"));
            let title = path.map(|p| p.trim_end_matches('/').rsplit('/').next().unwrap_or(p).trim_end_matches(".amxd").to_string()).unwrap_or_else(|| "Max device".into());
            if title.eq_ignore_ascii_case("Align Delay") {
                let ms = |n: &str| max_param(d, n).map(|v| v.clamp(0.0, 2000.0)).unwrap_or(0.0);
                let p = vec![("left".to_string(), ms("Left ms")), ("right".into(), ms("Right ms")), ("feedback".into(), 0.0), ("mix".into(), 100.0)];
                Some(Device::Native { kind: "delay".into(), name: named(&user, "Align Delay"), on, params: p })
            } else {
                Some(Device::Skipped { name: named(&user, &title), on })
            }
        }
        other => Some(Device::Skipped { name: if user.is_empty() { other.to_string() } else { user }, on }),
    }
}

fn named(user: &str, fallback: &str) -> String {
    if user.is_empty() { fallback.to_string() } else { user.to_string() }
}

/// A Max for Live device's setting by its on-screen name.
fn max_param(d: Node, name: &str) -> Option<f32> {
    d.descendants()
        .find(|n| n.is_element() && value(*n, "Name").as_deref() == Some(name))
        .and_then(|n| n.descendants().find(|c| c.has_tag_name("Manual")))
        .and_then(|m| m.attribute("Value"))
        .and_then(|v| v.parse().ok())
}

/// Every plugin in a list of devices, racks opened up, in order.
pub fn plugins(devs: &[Device]) -> Vec<&PluginEntry> {
    let mut out = Vec::new();
    for d in devs {
        match d {
            Device::Plugin(p) => out.push(p),
            Device::Rack { branches, .. } => {
                for b in branches {
                    out.extend(plugins(&b.devices));
                }
            }
            _ => {}
        }
    }
    out
}

/// Find a rack by name anywhere in the set.
pub fn find_rack<'a>(tracks: &'a [Track], name: &str) -> Option<&'a Device> {
    fn walk<'a>(devs: &'a [Device], name: &str) -> Option<&'a Device> {
        for d in devs {
            if let Device::Rack { name: n, branches, .. } = d {
                if n.eq_ignore_ascii_case(name) {
                    return Some(d);
                }
                for b in branches {
                    if let Some(f) = walk(&b.devices, name) {
                        return Some(f);
                    }
                }
            }
        }
        None
    }
    tracks.iter().find_map(|t| walk(&t.devices, name))
}

/// Turn devices into Etcher effects. Racks become named groups. A rack with
/// several branches runs them one after another, since Etcher chains are
/// serial; `notes` says where that happened and what was left out.
pub fn to_effects(devs: &[Device], notes: &mut Vec<String>) -> Vec<EffectCfg> {
    let mut out = Vec::new();
    for d in devs {
        match d {
            Device::Rack { name, on, branches } => {
                let mut kids = Vec::new();
                let live: Vec<&Branch> = branches.iter().filter(|b| !b.devices.is_empty()).collect();
                if live.len() > 1 {
                    notes.push(format!("rack \"{name}\" has {} parallel branches; Etcher runs them one after another", live.len()));
                    for (i, b) in live.iter().enumerate() {
                        let label = if b.name.is_empty() { format!("Branch {}", i + 1) } else { b.name.clone() };
                        kids.push(group(&label, true, to_effects(&b.devices, notes)));
                    }
                } else if let Some(b) = live.first() {
                    kids = to_effects(&b.devices, notes);
                }
                out.push(group(name, *on, kids));
            }
            Device::Plugin(p) if p.format == "vst3" => out.push(plugin_cfg(p)),
            Device::Plugin(p) => out.push(vst2_cfg(p)),
            Device::Native { kind, name, on, params } => {
                let label = if name.eq_ignore_ascii_case(kind) { String::new() } else { name.clone() };
                let p: Vec<(&str, f32)> = params.iter().map(|(k, v)| (k.as_str(), *v)).collect();
                out.push(EffectCfg::new(kind, *on, &label, &p));
            }
            Device::Skipped { name, .. } => notes.push(format!("Ableton's {name} has no Etcher version and was left out")),
        }
    }
    out
}

pub fn group(label: &str, on: bool, effects: Vec<EffectCfg>) -> EffectCfg {
    EffectCfg { kind: "group".into(), on, label: label.into(), effects, ..Default::default() }
}

pub fn plugin_cfg(p: &PluginEntry) -> EffectCfg {
    EffectCfg {
        kind: "plugin".into(),
        on: p.on,
        uid: p.uid.clone(),
        name: p.name.clone(),
        state: if p.state.is_empty() { String::new() } else { super::b64(&p.state) },
        ctrl: if p.ctrl.is_empty() { String::new() } else { super::b64(&p.ctrl) },
        ..Default::default()
    }
}

/// An old (VST2) plugin as a real Etcher step with the settings Live saved.
pub fn vst2_cfg(p: &PluginEntry) -> EffectCfg {
    EffectCfg {
        kind: "vst2".into(),
        on: p.on,
        uid: p.uid.clone(),
        name: p.name.clone(),
        path: p.path.clone(),
        state: if p.state.is_empty() { String::new() } else { super::b64(&p.state) },
        ..Default::default()
    }
}

/// A chain built from one rack (or a whole track when no rack matches).
pub fn chain_from(tracks: &[Track], what: &str, chain_name: &str, notes: &mut Vec<String>) -> Option<ChainCfg> {
    let effects = if let Some(r) = find_rack(tracks, what) {
        to_effects(std::slice::from_ref(r), notes)
    } else {
        let t = tracks.iter().find(|t| t.name.eq_ignore_ascii_case(what))?;
        to_effects(&t.devices, notes)
    };
    Some(ChainCfg { name: chain_name.into(), about: format!("Brought over from Ableton: {what}"), effects })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SET: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Ableton><LiveSet><Tracks><AudioTrack Id="1"><Name><EffectiveName Value="Mic"/></Name>
<DeviceChain><DeviceChain><Devices>
 <AudioEffectGroupDevice Id="2"><On><Manual Value="true"/></On><UserName Value="Outer"/>
  <Branches><AudioEffectBranch Id="0"><Name><UserName Value=""/></Name><DeviceChain><AudioToAudioDeviceChain Id="0"><Devices>
   <AudioEffectGroupDevice Id="3"><On><Manual Value="false"/></On><UserName Value="Inner"/>
    <Branches><AudioEffectBranch Id="0"><DeviceChain><AudioToAudioDeviceChain Id="0"><Devices>
     <PluginDevice Id="4"><On><Manual Value="true"/></On><UserName Value=""/><PluginDesc><Vst3PluginInfo Id="0">
      <Preset><Vst3Preset Id="1"><ProcessorState>0A0B
      0C</ProcessorState><ControllerState /></Vst3Preset></Preset>
      <Name Value="Pro-Q 4"/><Uid><Fields.0 Value="-313016974"/><Fields.1 Value="1549813374"/><Fields.2 Value="-1504849164"/><Fields.3 Value="7703407"/></Uid>
     </Vst3PluginInfo></PluginDesc></PluginDevice>
    </Devices></AudioToAudioDeviceChain></DeviceChain></AudioEffectBranch></Branches>
   </AudioEffectGroupDevice>
   <Gate Id="5"><On><Manual Value="true"/></On><Threshold><Manual Value="0.0003349653271"/></Threshold><Return><Manual Value="0"/></Return><Gain><Manual Value="-75"/></Gain>
    <SideChain><Gain><Manual Value="3"/></Gain></SideChain></Gate>
   <Limiter Id="6"><On><Manual Value="true"/></On><Ceiling><Manual Value="-2.5"/></Ceiling><Release><Manual Value="0.01"/></Release><Lookahead><Manual Value="0"/></Lookahead></Limiter>
   <Eq8 Id="7"><On><Manual Value="true"/></On></Eq8>
  </Devices></AudioToAudioDeviceChain></DeviceChain></AudioEffectBranch></Branches>
 </AudioEffectGroupDevice>
</Devices></DeviceChain></DeviceChain></AudioTrack></Tracks></LiveSet></Ableton>"#;

    #[test]
    fn reads_nested_racks_plugins_and_native_devices() {
        let t = parse(SET).unwrap();
        assert_eq!(t[0].name, "Mic");
        let ps = plugins(&t[0].devices);
        assert_eq!(ps.len(), 1);
        assert_eq!(ps[0].uid, "ED57BD725C60467EA64DD2F400758B6F");
        assert_eq!(ps[0].state, vec![0x0A, 0x0B, 0x0C]);
        assert_eq!(ps[0].rack, vec!["Outer".to_string(), "Inner".to_string()]);
        let mut notes = Vec::new();
        let c = chain_from(&t, "Outer", "Voice", &mut notes).unwrap();
        assert_eq!(c.effects.len(), 1);
        let outer = &c.effects[0];
        assert_eq!((outer.kind.as_str(), outer.label.as_str()), ("group", "Outer"));
        assert_eq!(outer.effects.len(), 4, "inner rack, gate, limiter, EQ Eight");
        assert!(!outer.effects[0].on, "inner rack was switched off");
        assert_eq!(outer.effects[0].effects[0].kind, "plugin");
        let gate = &outer.effects[1];
        assert!((gate.params["open"] + 69.5).abs() < 0.1);
        assert_eq!(gate.params["floor"], -75.0, "side-chain gain is not the floor");
        let lim = &outer.effects[2];
        assert_eq!(lim.params["release"], 10.0);
        assert_eq!(lim.params["lookahead"], 1.5);
        let eq = &outer.effects[3];
        assert_eq!(eq.kind, "eq8");
        assert!(eq.params.is_empty(), "a bare Eq8 keeps catalogue defaults");
        assert!(notes.is_empty(), "nothing was left out, got {notes:?}");
        let f = crate::fx::FxFile { chains: vec![c], ..Default::default() };
        f.check().unwrap();
    }

    #[test]
    fn brings_over_looper_echo_widener_and_align_delay() {
        const FX: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Ableton><LiveSet><Tracks><AudioTrack Id="1"><Name><EffectiveName Value="TLM 103"/></Name>
<DeviceChain><DeviceChain><Devices>
 <Looper Id="1"><On><Manual Value="true"/></On><Feedback><Manual Value="0.5"/></Feedback><Reverse><Manual Value="true"/></Reverse><Pitch><Manual Value="0"/></Pitch></Looper>
 <BeatRepeat Id="2"><On><Manual Value="false"/></On></BeatRepeat>
 <Hybrid Id="3"><On><Manual Value="false"/></On><UserName Value="Phone Call"/></Hybrid>
 <Saturator Id="4"><On><Manual Value="true"/></On><PreDrive><Manual Value="36"/></PreDrive><DryWet><Manual Value="1"/></DryWet></Saturator>
 <Echo Id="5"><On><Manual Value="true"/></On><Delay_TimeL><Manual Value="0.375"/></Delay_TimeL><Delay_TimeR><Manual Value="0.375"/></Delay_TimeR><Feedback><Manual Value="0"/></Feedback><DryWet><Manual Value="0.7"/></DryWet></Echo>
 <AudioEffectGroupDevice Id="6"><On><Manual Value="true"/></On><UserName Value="Stereo Widener Mod"/><Branches/></AudioEffectGroupDevice>
 <MxDeviceAudioEffect Id="7"><On><Manual Value="false"/></On><UserName Value=""/>
  <FileRef><RelativePath Value="Devices/Audio Effects/Align Delay"/></FileRef>
  <MxDFloatParameter><Name Value="Left ms"/><Timeable><Manual Value="0"/></Timeable></MxDFloatParameter>
  <MxDFloatParameter><Name Value="Right ms"/><Timeable><Manual Value="100"/></Timeable></MxDFloatParameter>
 </MxDeviceAudioEffect>
 <PluginDevice Id="8"><On><Manual Value="true"/></On><PluginDesc><VstPluginInfo Id="0"><Path Value="C:/Program Files/VSTPlugins/pitchproof-x64.dll"/><PlugName Value="pitchproof-x64"/><UniqueId Value="1886417519"/>
  <Preset><VstPreset Id="9"><Buffer>
   312E3030
   302C0A00
  </Buffer><UniqueId Value="1886417519"/></VstPreset></Preset></VstPluginInfo></PluginDesc></PluginDevice>
</Devices></DeviceChain></DeviceChain></AudioTrack></Tracks></LiveSet></Ableton>"#;
        let t = parse(FX).unwrap();
        let mut notes = Vec::new();
        let c = chain_from(&t, "TLM 103", "Voice", &mut notes).unwrap();
        let kinds: Vec<&str> = c.effects.iter().map(|e| e.kind.as_str()).collect();
        assert_eq!(kinds, ["looper", "repeat", "phone", "distortion", "delay", "width", "delay", "vst2"]);
        let e = &c.effects;
        assert_eq!(e[0].params["feedback"], 50.0);
        assert_eq!(e[0].params["reverse"], 1.0);
        assert!(!e[1].on, "beat repeat was off");
        assert_eq!(e[2].label, "Phone Call");
        assert_eq!(e[3].params["drive"], 36.0);
        assert_eq!(e[4].params["left"], 375.0);
        assert!((e[4].params["mix"] - 70.0).abs() < 0.01);
        assert_eq!(e[5].label, "Stereo Widener");
        assert_eq!((e[6].label.as_str(), e[6].params["right"], e[6].on), ("Align Delay", 100.0, false));
        assert!(notes.is_empty(), "Pitchproof runs for real now, no stand-in note, got {notes:?}");
        let p = &e[7];
        assert_eq!((p.kind.as_str(), p.name.as_str(), p.uid.as_str(), p.on), ("vst2", "pitchproof-x64", "1886417519", true));
        assert_eq!(p.path, "C:/Program Files/VSTPlugins/pitchproof-x64.dll");
        assert_eq!(super::super::unb64(&p.state).unwrap(), b"1.000,\n\0");
        let f = crate::fx::FxFile { chains: vec![c], ..Default::default() };
        f.check().unwrap();
    }

    #[test]
    fn old_plugin_keeps_its_saved_block_and_its_off_switch() {
        const OFF: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Ableton><LiveSet><Tracks><AudioTrack Id="1"><Name><EffectiveName Value="Mic"/></Name>
<DeviceChain><DeviceChain><Devices>
 <PluginDevice Id="8"><On><Manual Value="false"/></On><PluginDesc><VstPluginInfo Id="0"><PlugName Value="Old Thing"/>
  <Preset><VstPreset Id="9"><Buffer>0102FF</Buffer><UniqueId Value="1886417519"/></VstPreset></Preset></VstPluginInfo></PluginDesc></PluginDevice>
</Devices></DeviceChain></DeviceChain></AudioTrack></Tracks></LiveSet></Ableton>"#;
        let t = parse(OFF).unwrap();
        let ps = plugins(&t[0].devices);
        assert_eq!((ps[0].format.as_str(), ps[0].uid.as_str(), ps[0].state.clone(), ps[0].on), ("vst2", "1886417519", vec![1, 2, 255], false));
        let mut notes = Vec::new();
        let e = to_effects(&t[0].devices, &mut notes);
        assert!(notes.is_empty());
        assert_eq!((e[0].kind.as_str(), e[0].on), ("vst2", false));
        assert_eq!(super::super::unb64(&e[0].state).unwrap(), vec![1, 2, 255]);
    }

    #[test]
    fn maps_eq8_bands_with_live_shape_numbers() {
        const EQ: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Ableton><LiveSet><Tracks><ReturnTrack Id="9"><Name><EffectiveName Value="B-HD 650"/><UserName Value="HD 650"/></Name>
<DeviceChain><DeviceChain><Devices>
 <Eq8 Id="7"><On><Manual Value="true"/></On>
  <Bands.0><ParameterA><IsOn><Manual Value="true"/></IsOn><Mode><Manual Value="2"/></Mode><Freq><Manual Value="65"/></Freq><Gain><Manual Value="1"/></Gain><Q><Manual Value="1"/></Q></ParameterA></Bands.0>
  <Bands.7><ParameterA><IsOn><Manual Value="true"/></IsOn><Mode><Manual Value="5"/></Mode><Freq><Manual Value="18000.0039"/></Freq><Gain><Manual Value="-8"/></Gain><Q><Manual Value="0.7230219245"/></Q></ParameterA></Bands.7>
 </Eq8>
</Devices></DeviceChain></DeviceChain></ReturnTrack></Tracks></LiveSet></Ableton>"#;
        let t = parse(EQ).unwrap();
        let mut notes = Vec::new();
        let c = chain_from(&t, "B-HD 650", "HD 650", &mut notes).unwrap();
        assert!(notes.is_empty(), "got {notes:?}");
        let eq = &c.effects[0];
        assert_eq!(eq.kind, "eq8");
        assert_eq!(eq.label, "EQ Eight");
        assert_eq!(eq.params["b1on"], 1.0, "band 1 is on");
        assert_eq!(eq.params["b1type"], 2.0, "band 1 is a low shelf");
        assert_eq!(eq.params["b1freq"], 65.0);
        assert_eq!(eq.params["b8type"], 5.0, "band 8 is a high shelf");
        assert!((eq.params["b8freq"] - 18000.0).abs() < 0.01);
        assert_eq!(eq.params["b8gain"], -8.0);
        assert!((eq.params["b8q"] - 0.723).abs() < 0.001);
        assert!(!eq.params.contains_key("b2on"), "band 2 was off in the set");
        let f = crate::fx::FxFile { chains: vec![c], ..Default::default() };
        f.check().unwrap();
    }

    #[test]
    fn brings_over_shifter_and_transmute() {
        const FX: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Ableton><LiveSet><Tracks><AudioTrack Id="1"><Name><EffectiveName Value="Lasers"/></Name>
<DeviceChain><DeviceChain><Devices>
 <Shifter Id="1"><On><Manual Value="true"/></On>
  <Pitch_Coarse><Manual Value="13"/></Pitch_Coarse>
  <Pitch_Fine><Manual Value="1"/></Pitch_Fine>
  <Pitch_WindowSize><Manual Value="0.08"/></Pitch_WindowSize>
  <Global_ShifterMode><Manual Value="0"/></Global_ShifterMode>
  <Global_DryWet><Manual Value="1"/></Global_DryWet>
 </Shifter>
 <Shifter Id="2"><On><Manual Value="true"/></On>
  <Pitch_Coarse><Manual Value="-24"/></Pitch_Coarse>
  <Pitch_WindowSize><Manual Value="0.35"/></Pitch_WindowSize>
  <Global_ShifterMode><Manual Value="1"/></Global_ShifterMode>
 </Shifter>
 <Transmute Id="3"><On><Manual Value="true"/></On>
  <PartialFrequencies_FrequencyDialMode Value="0" />
  <PartialFrequencies_FrequencyHz><Manual Value="2000"/></PartialFrequencies_FrequencyHz>
  <PartialFrequencies_FrequencyNote><Manual Value="45"/></PartialFrequencies_FrequencyNote>
  <PartialFrequencies_Shift><Manual Value="-24"/></PartialFrequencies_Shift>
  <PartialFrequencies_PartialStretch><Manual Value="1"/></PartialFrequencies_PartialStretch>
  <DecayDamping_DecayTime><Manual Value="0.012"/></DecayDamping_DecayTime>
  <Global_NumHarmonics><Manual Value="256"/></Global_NumHarmonics>
  <Global_Unison><Manual Value="3"/></Global_Unison>
  <Global_UnisonAmount><Manual Value="0.1"/></Global_UnisonAmount>
  <Global_InputSend><Manual Value="24"/></Global_InputSend>
  <Modulation_ModRate><Manual Value="1"/></Modulation_ModRate>
  <Modulation_PitchModAmount><Manual Value="4"/></Modulation_PitchModAmount>
  <Global_DryWet><Manual Value="1"/></Global_DryWet>
 </Transmute>
 <Transmute Id="4"><On><Manual Value="true"/></On>
  <PartialFrequencies_FrequencyDialMode Value="1" />
  <PartialFrequencies_FrequencyNote><Manual Value="45"/></PartialFrequencies_FrequencyNote>
 </Transmute>
</Devices></DeviceChain></DeviceChain></AudioTrack></Tracks></LiveSet></Ableton>"#;
        let t = parse(FX).unwrap();
        let mut notes = Vec::new();
        let c = chain_from(&t, "Lasers", "Lasers", &mut notes).unwrap();
        assert_eq!(notes.len(), 1, "only the ring-mode Shifter stays out: {notes:?}");
        assert!(notes[0].contains("Shifter"));
        let e = &c.effects;
        assert_eq!(e.len(), 3, "pitch, transmute, transmute-by-note");
        assert_eq!((e[0].kind.as_str(), e[0].label.as_str()), ("pitch", "Shifter"));
        assert!((e[0].params["semitones"] - 13.01).abs() < 1e-4, "coarse plus fine: {}", e[0].params["semitones"]);
        assert!((e[0].params["smooth"] - 80.0).abs() < 0.01);
        assert!((e[0].params["mix"] - 100.0).abs() < 0.01);
        assert_eq!((e[1].kind.as_str(), e[1].label.as_str()), ("resonator", "Transmute"));
        assert!((e[1].params["freq"] - 2000.0).abs() < 0.01);
        assert_eq!(e[1].params["shift"], -24.0);
        assert_eq!(e[1].params["stretch"], 100.0);
        assert_eq!(e[1].params["harmonics"], 256.0);
        assert!((e[1].params["decay"] - 12.0).abs() < 0.01);
        assert_eq!(e[1].params["voices"], 3.0);
        assert!((e[1].params["detune"] - 5.0).abs() < 0.01, "UnisonAmount is half cents: {}", e[1].params["detune"]);
        assert!((e[1].params["wobble_rate"] - 1.0).abs() < 0.01);
        assert_eq!(e[1].params["wobble"], 4.0);
        assert_eq!(e[1].params["input"], 24.0);
        assert!((e[1].params["mix"] - 100.0).abs() < 0.01);
        assert!((e[2].params["freq"] - 110.0).abs() < 0.1, "note 45 is A2, 110 Hz: {}", e[2].params["freq"]);
        assert!(!e[2].params.contains_key("shift"), "only the settings the device kept");
        let f = crate::fx::FxFile { chains: vec![c], ..Default::default() };
        f.check().unwrap();
    }
}
