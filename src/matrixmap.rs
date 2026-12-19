//! Where each channel of Etcher's sound card really goes.
//!
//! While Matrix is in the path, Etcher plays and records through Matrix's
//! 32-channel ASIO port, and Matrix's grid is a fixed patch behind it:
//! Etcher's outputs 3/4 land on Desktop Input, whatever apps play into
//! Desktop Output lands on Etcher's inputs 3/4, and so on. `current` reads
//! that patch from Matrix's saved settings (it never writes them), so every
//! picker can name a channel by where its sound goes instead of by the VB
//! driver's name. `from_graph` is the native replacement: once the set has
//! Etcher's own routing graph, the names come from it and Matrix's XML is
//! not read at all.

use crate::routing_graph::RoutingGraph;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::SystemTime;

/// One run of Etcher channels with one name: a stereo pair or a single channel.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Named {
    /// First Etcher channel, counted from 1.
    pub first: usize,
    /// 2 for a stereo pair, 1 for a single channel.
    pub count: usize,
    /// What the owner calls the other end: `Desktop Output`, `Quantum ES out 3/4`.
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Paths {
    /// Etcher's inputs: where the sound on each one comes from.
    pub inputs: Vec<Named>,
    /// Etcher's outputs: where the sound on each one ends up.
    pub outputs: Vec<Named>,
}

/// One Windows endpoint, as the device scan sees it.
pub struct Endpoint<'a> {
    pub name: &'a str,
    pub render: bool,
}

/// Matrix's slot id for the ASIO driver Etcher runs on: `VB-Matrix VASIO-32` is `VASIO32`.
pub fn slot_of(driver: &str) -> Option<String> {
    let rest = &driver[driver.to_ascii_uppercase().find("VASIO-")? + 6..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    (!digits.is_empty()).then(|| format!("VASIO{digits}"))
}

/// The paths for the running driver, read from Matrix's settings file. Kept
/// until the file changes, so the device list stays cheap to build.
pub fn current(driver: &str, endpoints: &[Endpoint]) -> Option<Paths> {
    static CACHE: Mutex<Option<(PathBuf, SystemTime, String, usize, Paths)>> = Mutex::new(None);
    let slot = slot_of(driver)?;
    let path = PathBuf::from(std::env::var_os("APPDATA")?).join("VBAudioMatrixCoconut_Default.xml");
    let at = std::fs::metadata(&path).and_then(|m| m.modified()).ok()?;
    let sig = endpoints.iter().map(|e| e.name.len() + e.render as usize).sum::<usize>() + endpoints.len() * 1000;
    let mut cache = CACHE.lock().ok()?;
    if let Some((p, t, s, n, paths)) = cache.as_ref() {
        if *p == path && *t == at && *s == slot && *n == sig {
            return Some(paths.clone());
        }
    }
    let raw = std::fs::read(&path).ok()?;
    let paths = parse(&String::from_utf8_lossy(&raw), &slot, endpoints)?;
    *cache = Some((path, at, slot, sig, paths.clone()));
    Some(paths)
}

/// Read Matrix's grid for one ASIO slot. `None` when the slot is missing or offline.
pub fn parse(xml: &str, slot: &str, endpoints: &[Endpoint]) -> Option<Paths> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    let slot_online = doc
        .descendants()
        .find(|n| n.has_tag_name("VASIOSlot") && n.attribute("uniq") == Some(slot))
        .map(|n| n.attribute("online") == Some("1"))?;
    if !slot_online {
        return None;
    }
    // Every other end the grid can reach: Matrix's own cables and the real devices it opened.
    let mut ends: Vec<(String, String, bool)> = Vec::new(); // (uniq, display name, is ASIO hardware)
    for n in doc.descendants() {
        let Some(uniq) = n.attribute("uniq") else { continue };
        if n.has_tag_name("VAIOSlot") && n.attribute("online") == Some("1") {
            ends.push((uniq.to_string(), String::new(), false));
        } else if n.has_tag_name("AMDevice") {
            let name = n.attribute("name").unwrap_or(uniq).trim().to_string();
            ends.push((uniq.to_string(), name, uniq.starts_with("ASIO")));
        }
    }
    let end = |uniq: &str| ends.iter().find(|e| e.0 == uniq);
    // (etcher channel, other end, its channel); the first live point per Etcher channel wins.
    let mut ins: Vec<(usize, String, usize)> = Vec::new();
    let mut outs: Vec<(usize, String, usize)> = Vec::new();
    for p in doc.descendants().filter(|n| n.has_tag_name("Point")) {
        if p.attribute("mute") == Some("1") {
            continue;
        }
        let (Some(si), Some(so)) = (p.attribute("slotin"), p.attribute("slotout")) else { continue };
        let num = |a: &str| p.attribute(a).and_then(|v| v.parse::<usize>().ok()).filter(|v| *v > 0);
        let (Some(ci), Some(co)) = (num("in"), num("out")) else { continue };
        if so == slot && si != slot && end(si).is_some() && !ins.iter().any(|x| x.0 == co) {
            ins.push((co, si.to_string(), ci));
        } else if si == slot && so != slot && end(so).is_some() && !outs.iter().any(|x| x.0 == ci) {
            outs.push((ci, so.to_string(), co));
        }
    }
    let name_of = |uniq: &str, render: bool, chans: &[usize]| -> Option<String> {
        let (_, dev, asio) = end(uniq)?;
        if let Some(n) = uniq.strip_prefix("VAIO").and_then(|n| n.parse::<usize>().ok()) {
            // Matrix cable n shows in Windows as `<name> (VAIO n) (VB-Audio Matrix VAIO)`.
            let tag = format!("(VAIO {n})");
            let ep = endpoints.iter().find(|e| e.render == render && e.name.contains(&tag))?;
            return Some(ep.name[..ep.name.find(&tag)?].trim().to_string());
        }
        let ch = match chans {
            [a, b] => format!("{a}/{b}"),
            [a] => a.to_string(),
            _ => return None,
        };
        if *asio {
            let base = dev.trim_end_matches(" ASIO").trim();
            Some(format!("{base} {} {ch}", if render { "in" } else { "out" }))
        } else if chans == [1, 2] {
            Some(dev.clone())
        } else {
            Some(format!("{dev} {ch}"))
        }
    };
    // Etcher's inputs come from something apps play into (a render end); its outputs land where apps record (a capture end).
    let group = |v: Vec<(usize, String, usize)>, render: bool| {
        grouped(v, |_, k, next| next == k + 1, |u, k, count| {
            if count == 2 {
                name_of(u, render, &[k, k + 1])
            } else {
                name_of(u, render, &[k])
            }
        })
    };
    Some(Paths { inputs: group(ins, true), outputs: group(outs, false) })
}

/// The paths for the running driver, read from Etcher's own routing graph
/// instead of Matrix's settings file, so a saved Etcher set names its channels
/// with Matrix stopped and its XML gone. `None` when the driver is not a Matrix
/// VASIO one or the set has no such slot. An owned but muted slot stays empty.
pub fn from_graph(driver: &str, g: &RoutingGraph) -> Option<Paths> {
    let slot = slot_of(driver)?;
    let (at_in, at_out) = (format!("in:{slot}"), format!("out:{slot}"));
    if !g.inputs.iter().any(|p| p.id == at_in) && !g.outputs.iter().any(|p| p.id == at_out) {
        return None;
    }
    // (Etcher channel, other end, its channel); the first live point per Etcher channel wins.
    let mut ins: Vec<(usize, String, usize)> = Vec::new();
    let mut outs: Vec<(usize, String, usize)> = Vec::new();
    for x in g.crosspoints.iter().filter(|x| !x.muted && x.gain > 0.0) {
        if x.to == at_out && x.from != at_in {
            if let Some(p) = g.inputs.iter().find(|p| p.id == x.from) {
                if !ins.iter().any(|e| e.0 == x.to_channel as usize) {
                    ins.push((x.to_channel as usize, p.id.clone(), x.from_channel as usize));
                }
            }
        } else if x.from == at_in && x.to != at_out {
            if let Some(p) = g.outputs.iter().find(|p| p.id == x.to) {
                if !outs.iter().any(|e| e.0 == x.from_channel as usize) {
                    outs.push((x.from_channel as usize, p.id.clone(), x.to_channel as usize));
                }
            }
        }
    }
    // A virtual cable is named by the endpoint alone; a real device keeps its channel numbers.
    let label = |id: &str| g.inputs.iter().chain(&g.outputs).find(|p| p.id == id).map(|p| p.name.as_str());
    let name = |id: &str, k: usize, count: usize| {
        let u = label(id)?;
        Some(if u.starts_with("Etcher ") {
            u.to_string()
        } else if count == 2 {
            format!("{u} {k}/{}", k + 1)
        } else {
            format!("{u} {k}")
        })
    };
    // A virtual cable is two channels wide whatever its source channel says, so two
    // consecutive Etcher channels from one Etcher end are one stereo entry even when
    // the same source channel feeds both. A real device still needs its 1/2 pair.
    let pair_ok = |id: &str, k: usize, next: usize| next == k + 1 || (next == k && label(id).is_some_and(|u| u.starts_with("Etcher ")));
    Some(Paths { inputs: grouped(ins, pair_ok, name), outputs: grouped(outs, pair_ok, name) })
}

/// Group (Etcher channel, other end, its channel) runs into named entries: a
/// consecutive odd/even pair from the same end at consecutive channels is one
/// stereo entry. `name` gets the other end, its first channel and how many.
fn grouped(mut v: Vec<(usize, String, usize)>, mut pair_ok: impl FnMut(&str, usize, usize) -> bool, mut name: impl FnMut(&str, usize, usize) -> Option<String>) -> Vec<Named> {
    v.sort_by_key(|x| x.0);
    let mut out = Vec::new();
    let mut i = 0;
    while i < v.len() {
        let (c, ref u, k) = v[i];
        let pair = c % 2 == 1 && v.get(i + 1).is_some_and(|n| n.0 == c + 1 && n.1 == *u && pair_ok(u, k, n.2));
        if let Some(name) = name(u, k, if pair { 2 } else { 1 }) {
            out.push(Named { first: c, count: if pair { 2 } else { 1 }, name });
        }
        i += if pair { 2 } else { 1 };
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // Trimmed from the owner's own Matrix settings.
    const XML: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<VBAudioMatrixSettings>
<VBAudioMatrixDeviceConfiguration>
	<AMDevice uniq='ASIO64A' master='1' type='256' name="Quantum ES ASIO" ></AMDevice>
	<AMDevice uniq='WIN1.OUT' master='0' type='4' name="Speakers (High Definition Audio Device)" ></AMDevice>
	<VAIOSlot uniq='VAIO1' online='1' name="Matrix VAIO 1" ></VAIOSlot>
	<VAIOSlot uniq='VAIO2' online='1' name="Matrix VAIO 2" ></VAIOSlot>
	<VAIOSlot uniq='VAIO4' online='1' name="Matrix VAIO 4" ></VAIOSlot>
	<VAIOSlot uniq='VAIO7' online='0' name="Matrix VAIO 7" ></VAIOSlot>
	<VASIOSlot uniq='VASIO8' online='0' name="Virtual ASIO 8 I/O" ></VASIOSlot>
	<VASIOSlot uniq='VASIO32' online='1' name="Virtual ASIO 32 I/O" ></VASIOSlot>
</VBAudioMatrixDeviceConfiguration>
<VBAudioMatrixGridConfiguration>
	<Point slotin='ASIO64A' in='3' slotout='VASIO32' out='1' dBGain='0.00' mute='0' phase='0' />
	<Point slotin='ASIO64A' in='4' slotout='VASIO32' out='2' dBGain='0.00' mute='0' phase='0' />
	<Point slotin='WIN1.IN' in='1' slotout='VASIO32' out='13' dBGain='0.00' mute='0' phase='0' />
	<Point slotin='VAIO1' in='1' slotout='VASIO32' out='3' dBGain='0.00' mute='0' phase='0' />
	<Point slotin='VAIO1' in='2' slotout='VASIO32' out='4' dBGain='0.00' mute='0' phase='0' />
	<Point slotin='VAIO7' in='1' slotout='VASIO32' out='15' dBGain='0.00' mute='0' phase='0' />
	<Point slotin='VASIO8' in='1' slotout='ASIO64A' out='1' dBGain='0.00' mute='0' phase='0' />
	<Point slotin='VASIO32' in='1' slotout='ASIO64A' out='3' dBGain='0.00' mute='0' phase='0' />
	<Point slotin='VASIO32' in='2' slotout='ASIO64A' out='4' dBGain='0.00' mute='0' phase='0' />
	<Point slotin='VASIO32' in='3' slotout='VAIO1' out='1' dBGain='0.00' mute='0' phase='0' />
	<Point slotin='VASIO32' in='4' slotout='VAIO1' out='2' dBGain='0.00' mute='0' phase='0' />
	<Point slotin='VASIO32' in='5' slotout='VAIO2' out='1' dBGain='0.00' mute='1' phase='0' />
	<Point slotin='VASIO32' in='9' slotout='WIN1.OUT' out='1' dBGain='0.00' mute='0' phase='0' />
	<Point slotin='VASIO32' in='10' slotout='WIN1.OUT' out='2' dBGain='0.00' mute='0' phase='0' />
	<Point slotin='VASIO32' in='10' slotout='WIN1.OUT' out='3' dBGain='0.00' mute='0' phase='0' />
	<Point slotin='VASIO32' in='11' slotout='VAIO4' out='1' dBGain='0.00' mute='0' phase='0' />
	<Point slotin='VASIO32' in='12' slotout='VAIO4' out='2' dBGain='0.00' mute='0' phase='0' />
	<Point slotin='VASIO32' in='13' slotout='WIN2.OUT' out='1' dBGain='0.00' mute='0' phase='0' />
</VBAudioMatrixGridConfiguration>
</VBAudioMatrixSettings>"#;

    fn eps() -> Vec<Endpoint<'static>> {
        vec![
            Endpoint { name: "Desktop Output (VAIO 1) (VB-Audio Matrix VAIO)", render: true },
            Endpoint { name: "Desktop Input (VAIO 1) (VB-Audio Matrix VAIO)", render: false },
            Endpoint { name: "Discord Input (VAIO 2) (VB-Audio Matrix VAIO)", render: false },
            Endpoint { name: "Audio Visualizer (VAIO 4) (VB-Audio Matrix VAIO)", render: false },
            Endpoint { name: "Soundboard Output (VAIO 4) (VB-Audio Matrix VAIO)", render: true },
        ]
    }

    fn n(first: usize, count: usize, name: &str) -> Named {
        Named { first, count, name: name.into() }
    }

    #[test]
    fn slot_follows_the_driver_name() {
        assert_eq!(slot_of("VB-Matrix VASIO-32").as_deref(), Some("VASIO32"));
        assert_eq!(slot_of("VB-Matrix VASIO-8").as_deref(), Some("VASIO8"));
        assert_eq!(slot_of("Quantum ES ASIO"), None);
    }

    #[test]
    fn names_every_live_path_by_its_other_end() {
        let p = parse(XML, "VASIO32", &eps()).unwrap();
        assert_eq!(p.inputs, vec![n(1, 2, "Quantum ES in 3/4"), n(3, 2, "Desktop Output")], "unknown and offline ends are left out");
        assert_eq!(
            p.outputs,
            vec![n(1, 2, "Quantum ES out 3/4"), n(3, 2, "Desktop Input"), n(9, 2, "Speakers (High Definition Audio Device)"), n(11, 2, "Audio Visualizer")],
            "a muted point and a missing device name nothing; a doubled channel keeps its first end"
        );
    }

    #[test]
    fn an_offline_or_missing_slot_gives_nothing() {
        assert_eq!(parse(XML, "VASIO8", &eps()), None);
        assert_eq!(parse(XML, "VASIO64A", &eps()), None);
        assert_eq!(parse("not xml", "VASIO32", &eps()), None);
    }

    #[test]
    fn the_native_graph_names_paths_without_matrix() {
        use crate::routing_graph::{Crosspoint, Port, RoutingGraph};
        let port = |id: &str, name: &str, channels: u16| Port { id: id.into(), name: name.into(), device: name.into(), channels };
        let x = |from: &str, fc: u16, to: &str, tc: u16, muted: bool| Crosspoint {
            id: format!("{from}.{fc}>{to}.{tc}"),
            from: from.into(),
            from_channel: fc,
            to: to.into(),
            to_channel: tc,
            gain: 1.0,
            muted,
            phase_invert: false,
        };
        let g = RoutingGraph {
            inputs: vec![
                port("in:VASIO32", "VB-Matrix VASIO-32", 32),
                port("in:VAIO1", "Etcher Virtual Output 1", 2),
                port("in:ASIO64A", "Quantum ES ASIO", 4),
            ],
            outputs: vec![
                port("out:VASIO32", "VB-Matrix VASIO-32", 32),
                port("out:VAIO4", "Etcher Virtual Input 4", 2),
                port("out:WIN1.OUT", "Speakers", 2),
            ],
            crosspoints: vec![
                x("in:ASIO64A", 3, "out:VASIO32", 1, false),
                x("in:VAIO1", 1, "out:VASIO32", 2, false),
                x("in:VAIO1", 2, "out:VASIO32", 3, false),
                x("in:VAIO1", 2, "out:VASIO32", 4, false),
                x("in:VAIO1", 1, "out:VASIO32", 5, true),
                x("in:VASIO32", 1, "out:WIN1.OUT", 1, false),
                x("in:VASIO32", 2, "out:WIN1.OUT", 2, false),
                x("in:VASIO32", 9, "out:VAIO4", 1, false),
            ],
        };
        let p = from_graph("VB-Matrix VASIO-32", &g).unwrap();
        assert_eq!(
            p.inputs,
            vec![n(1, 1, "Quantum ES ASIO 3"), n(2, 1, "Etcher Virtual Output 1"), n(3, 2, "Etcher Virtual Output 1")]
        );
        assert_eq!(
            p.outputs,
            vec![n(1, 2, "Speakers 1/2"), n(9, 1, "Etcher Virtual Input 4")],
            "a muted point is left out, like the XML path"
        );
        assert_eq!(from_graph("Quantum ES ASIO", &g), None);
        assert_eq!(from_graph("VB-Matrix VASIO-32", &RoutingGraph::default()), None);
        let mut g = g;
        g.crosspoints.clear();
        assert_eq!(from_graph("VB-Matrix VASIO-32", &g), Some(Paths::default()));
        g.outputs.push(port("out:WIN2.OUT", "Speakers", 2));
        g.crosspoints.push(x("in:VASIO32", 1, "out:WIN1.OUT", 1, false));
        g.crosspoints.push(x("in:VASIO32", 2, "out:WIN2.OUT", 2, false));
        assert_eq!(from_graph("VB-Matrix VASIO-32", &g).unwrap().outputs,
                   vec![n(1, 1, "Speakers 1"), n(2, 1, "Speakers 2")]);
    }

    #[test]
    fn a_lone_channel_keeps_its_own_number() {
        let xml = XML.replace("slotin='ASIO64A' in='4' slotout='VASIO32' out='2'", "slotin='ASIO64A' in='7' slotout='VASIO32' out='2'");
        let p = parse(&xml, "VASIO32", &eps()).unwrap();
        assert_eq!(p.inputs[..2], [n(1, 1, "Quantum ES in 3"), n(2, 1, "Quantum ES in 7")]);
    }
}
