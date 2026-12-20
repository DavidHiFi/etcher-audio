//! Turn a VB-Audio Matrix settings export (the XML file Matrix saves) into
//! Etcher's own routing graph, so the owner's patch carries over without
//! Matrix. Only the file is read; Matrix itself is never needed.
//!
//! Each `<Point>` in the grid becomes one crosspoint. Matrix's own virtual
//! devices map to Etcher's: a VAIO slot that apps play into becomes "Etcher
//! Virtual Output N", and a VAIO slot Matrix plays into becomes "Etcher Feed
//! N" (apps then record "Etcher Virtual Input N"). Real devices keep the name
//! Matrix saved. A slot Etcher has nothing for (Matrix's virtual ASIO, VBAN,
//! a device Matrix did not name) stays in the graph as "matrix:<slot>", so
//! the patch is kept and the engine simply leaves that port closed.
//!
//! Nothing is dropped silently: slots with no Etcher device come back in
//! `Imported::unmapped`, and anything else the import could not carry exactly
//! (a point setting Etcher does not read, a repeated point, a gain out of
//! range) is listed in `Imported::warnings`.

use crate::routing_graph::{Crosspoint, Port, RoutingGraph, MAX_CHANNELS, MAX_GAIN};
use std::collections::{BTreeMap, HashMap, HashSet};

/// The device string for a slot Etcher cannot open.
pub const UNMAPPED: &str = "matrix:";

/// How many Etcher virtual endpoints of each kind the driver has.
const VIRTUAL_SLOTS: u32 = 8;

#[derive(Debug, Clone, PartialEq)]
pub struct Imported {
    pub graph: RoutingGraph,
    /// Matrix slots that have no Etcher device yet, by slot name.
    pub unmapped: Vec<String>,
    /// What the import could not carry exactly, in plain words: a point
    /// setting Etcher does not read, a repeated point, a gain out of range.
    pub warnings: Vec<String>,
}

/// dB to a straight multiplier, kept inside what the graph allows. The
/// second value says why the gain is not exactly Matrix's, if it is not.
fn gain_of(db: &str) -> (f32, Option<&'static str>) {
    let t = db.trim();
    if t.eq_ignore_ascii_case("-inf") {
        return (0.0, None);
    }
    match t.parse::<f32>() {
        Ok(v) if v.is_finite() => {
            let g = 10f32.powf(v / 20.0);
            if g > MAX_GAIN {
                (MAX_GAIN, Some("is louder than Etcher allows and was turned down"))
            } else {
                (g, None)
            }
        }
        _ => (1.0, Some("is not a gain Etcher can read, so it came in at full volume")),
    }
}

fn flag(v: Option<&str>) -> bool {
    matches!(v.map(str::trim), Some("1") | Some("true"))
}

/// An omitted mute keeps the Matrix default. An unreadable mute keeps audio silent.
fn parse_mute(value: Option<&str>) -> (bool, bool) {
    let Some(value) = value else { return (false, false) };
    match value.trim().to_ascii_lowercase().as_str() {
        "0" | "false" | "off" | "no" => (false, false),
        "1" | "true" | "on" | "yes" => (true, false),
        _ => (true, true),
    }
}

/// Matrix's VAIO slot number, when the slot is one.
fn vaio(slot: &str) -> Option<u32> {
    let n: u32 = slot.strip_prefix("VAIO")?.parse().ok()?;
    (1..=VIRTUAL_SLOTS).contains(&n).then_some(n)
}

/// The device Etcher opens for a slot on one side, or None if it has none.
fn device_for(slot: &str, input: bool, named: &HashMap<String, String>) -> Option<String> {
    if let Some(n) = vaio(slot) {
        return Some(if input { format!("Etcher Virtual Output {n}") } else { format!("Etcher Feed {n}") });
    }
    named.get(slot).cloned()
}

/// What the routing view calls a port.
fn label(slot: &str, input: bool, device: Option<&str>, titles: &HashMap<String, String>) -> String {
    if let Some(n) = vaio(slot) {
        return if input { format!("Etcher Virtual Output {n}") } else { format!("Etcher Virtual Input {n}") };
    }
    match (device, titles.get(slot)) {
        (Some(d), _) => d.to_string(),
        (None, Some(t)) => format!("{t} (from Matrix, no Etcher device yet)"),
        (None, None) => format!("{slot} (from Matrix, no Etcher device yet)"),
    }
}

/// Read a Matrix export and build the graph.
pub fn import(xml: &str) -> Result<Imported, String> {
    let doc = roxmltree::Document::parse(xml).map_err(|e| format!("this is not a Matrix settings file: {e}"))?;
    let root = doc.root_element();
    if root.tag_name().name() != "VBAudioMatrixSettings" {
        return Err("this is not a Matrix settings file (no VBAudioMatrixSettings)".into());
    }
    // Real devices Matrix named, and every slot's title.
    let mut named = HashMap::new();
    let mut titles = HashMap::new();
    for n in root.descendants().filter(|n| n.is_element()) {
        let (Some(uniq), Some(name)) = (n.attribute("uniq"), n.attribute("name")) else { continue };
        let name = name.trim();
        if name.is_empty() || name == "-" {
            continue;
        }
        titles.insert(uniq.to_string(), name.to_string());
        if n.tag_name().name() == "AMDevice" {
            named.insert(uniq.to_string(), name.to_string());
        }
    }
    let grid = root
        .children()
        .find(|n| n.has_tag_name("VBAudioMatrixGridConfiguration"))
        .ok_or("the Matrix file has no patch grid (VBAudioMatrixGridConfiguration)")?;

    struct Raw {
        from: String,
        from_ch: u16,
        to: String,
        to_ch: u16,
        gain: f32,
        muted: bool,
        phase: bool,
    }
    let mut raws = Vec::new();
    let mut warnings = Vec::new();
    let mut seen = HashSet::new();
    // Point attributes Etcher reads; anything else Matrix saved is reported.
    const READ: &[&str] = &["slotin", "in", "slotout", "out", "dBGain", "mute", "phase"];
    let mut unknown = HashSet::new();
    // Highest channel used per slot, on each side.
    let mut in_ch: BTreeMap<String, u16> = BTreeMap::new();
    let mut out_ch: BTreeMap<String, u16> = BTreeMap::new();
    for p in grid.children().filter(|n| n.has_tag_name("Point")) {
        let get = |k: &str| p.attribute(k).map(str::trim).filter(|v| !v.is_empty());
        for a in p.attributes() {
            if !READ.contains(&a.name()) && unknown.insert(a.name().to_string()) {
                warnings.push(format!("the Matrix file sets \"{}\" on a point, which Etcher does not use; that setting is not carried over", a.name()));
            }
        }
        let (Some(from), Some(to)) = (get("slotin"), get("slotout")) else {
            return Err("a Matrix point has no slotin or slotout".into());
        };
        let ch = |k: &str| -> Result<u16, String> {
            let v: u16 = get(k).and_then(|v| v.parse().ok()).ok_or_else(|| format!("a Matrix point from {from} to {to} has no {k} channel"))?;
            if !(1..=MAX_CHANNELS).contains(&v) {
                return Err(format!("Matrix point {from} {v} to {to} uses a channel past {MAX_CHANNELS}, which Etcher cannot route"));
            }
            Ok(v)
        };
        let (from_ch, to_ch) = (ch("in")?, ch("out")?);
        if !seen.insert((from.to_string(), from_ch, to.to_string(), to_ch)) {
            warnings.push(format!("two Matrix points connect {from} {from_ch} to {to} {to_ch}; only the first is kept"));
            continue;
        }
        let e = in_ch.entry(from.to_string()).or_insert(0);
        *e = (*e).max(from_ch);
        let e = out_ch.entry(to.to_string()).or_insert(0);
        *e = (*e).max(to_ch);
        let db = get("dBGain").unwrap_or("0");
        let (gain, trouble) = gain_of(db);
        if let Some(why) = trouble {
            warnings.push(format!("the gain of {from} {from_ch} to {to} {to_ch} ({db} dB) {why}"));
        }
        let mute = p.attribute("mute");
        let (muted, unreadable_mute) = parse_mute(mute);
        if unreadable_mute {
            warnings.push(format!(
                "Matrix point {from} {from_ch} to {to} {to_ch} has an unreadable mute value {:?} and was kept muted",
                mute.unwrap_or_default()
            ));
        }
        raws.push(Raw {
            from: from.to_string(),
            from_ch,
            to: to.to_string(),
            to_ch,
            gain,
            muted,
            phase: flag(get("phase")),
        });
    }

    let mut unmapped = BTreeMap::new();
    let mut ports = |slots: &BTreeMap<String, u16>, input: bool| -> Vec<Port> {
        let mut used = HashSet::new();
        slots
            .iter()
            .map(|(slot, top)| {
                // Two slots on the same device on one side would fight; the
                // second keeps its Matrix name and stays closed.
                let dev = match device_for(slot, input, &named) {
                    Some(d) if used.insert(d.to_lowercase()) => Some(d),
                    Some(d) => {
                        warnings.push(format!("two Matrix slots on one side both use {d}; {slot} stays closed"));
                        None
                    }
                    None => None,
                };
                if dev.is_none() {
                    unmapped.insert(slot.clone(), ());
                }
                Port {
                    id: format!("{}:{slot}", if input { "in" } else { "out" }),
                    name: label(slot, input, dev.as_deref(), &titles),
                    device: dev.unwrap_or_else(|| format!("{UNMAPPED}{slot}")),
                    channels: (*top).max(2).min(MAX_CHANNELS),
                }
            })
            .collect()
    };
    let inputs = ports(&in_ch, true);
    let outputs = ports(&out_ch, false);
    let crosspoints = raws
        .into_iter()
        .map(|r| Crosspoint {
            id: format!("{}.{}>{}.{}", r.from, r.from_ch, r.to, r.to_ch),
            from: format!("in:{}", r.from),
            from_channel: r.from_ch,
            to: format!("out:{}", r.to),
            to_channel: r.to_ch,
            gain: r.gain,
            muted: r.muted,
            phase_invert: r.phase,
        })
        .collect();
    let graph = RoutingGraph { inputs, outputs, crosspoints };
    graph.check()?;
    Ok(Imported { graph, unmapped: unmapped.into_keys().collect(), warnings })
}

/// True for a port the engine cannot open (a Matrix slot with no Etcher device).
pub fn is_unmapped(device: &str) -> bool {
    device.trim().starts_with(UNMAPPED)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_matrix_mute_words_and_keeps_unreadable_mutes_silent() {
        for (attribute, expected_muted, expected_warning) in [
            ("", false, false),
            ("mute='0'", false, false),
            ("mute=' FaLsE '", false, false),
            ("mute='OFF'", false, false),
            ("mute='No'", false, false),
            ("mute='1'", true, false),
            ("mute=' TrUe '", true, false),
            ("mute='oN'", true, false),
            ("mute='Yes'", true, false),
            ("mute='2'", true, true),
            ("mute='unknown'", true, true),
            ("mute='  '", true, true),
        ] {
            let xml = format!(
                "<VBAudioMatrixSettings><VBAudioMatrixGridConfiguration>
                 <Point slotin='VAIO1' in='1' slotout='VAIO2' out='1' {attribute} />
                 </VBAudioMatrixGridConfiguration></VBAudioMatrixSettings>"
            );
            let imported = import(&xml).unwrap();
            assert_eq!(imported.graph.crosspoints[0].muted, expected_muted, "{attribute}");
            if expected_warning {
                assert_eq!(imported.warnings.len(), 1, "{attribute}");
                assert!(imported.warnings[0].contains("VAIO1 1 to VAIO2 1"));
                assert!(imported.warnings[0].contains("kept muted"));
            } else {
                assert!(imported.warnings.is_empty(), "{attribute}");
            }
        }
    }

    #[test]
    fn gains_mutes_and_phase_carry_over() {
        let xml = r#"<?xml version="1.0"?><VBAudioMatrixSettings>
            <VBAudioMatrixDeviceConfiguration>
              <AMDevice uniq='WIN1.OUT' master='0' type='4' name="Speakers (Test)" ></AMDevice>
            </VBAudioMatrixDeviceConfiguration>
            <VBAudioMatrixGridConfiguration>
              <Point slotin='VAIO2' in='1' slotout='WIN1.OUT' out='1' dBGain='-6.00' mute='0' phase='1' />
              <Point slotin='VAIO2' in='2' slotout='WIN1.OUT' out='2' dBGain='6.00' mute='1' phase='0' />
              <Point slotin='VAIO2' in='2' slotout='WIN1.OUT' out='2' dBGain='0.00' mute='0' phase='0' />
              <Point slotin='VAIO2' in='1' slotout='VAIO3' out='1' dBGain='40.00' mute='0' phase='0' />
            </VBAudioMatrixGridConfiguration></VBAudioMatrixSettings>"#;
        let im = import(xml).unwrap();
        assert_eq!(im.graph.crosspoints.len(), 3, "the repeated point is kept once");
        let a = &im.graph.crosspoints[0];
        assert!((a.gain - 0.501).abs() < 0.01 && a.phase_invert && !a.muted);
        let b = &im.graph.crosspoints[1];
        assert!((b.gain - 1.995).abs() < 0.01 && b.muted);
        assert_eq!(im.graph.crosspoints[2].gain, MAX_GAIN, "loud gains are capped");
        assert_eq!(im.graph.outputs.iter().find(|p| p.id == "out:VAIO3").unwrap().device, "Etcher Feed 3");
        assert!(im.unmapped.is_empty());
    }

    #[test]
    fn reports_what_it_cannot_carry_exactly() {
        let xml = r#"<?xml version="1.0"?><VBAudioMatrixSettings>
            <VBAudioMatrixDeviceConfiguration>
              <AMDevice uniq='WIN1.OUT' name="Speakers (Test)"></AMDevice>
              <AMDevice uniq='WIN2.OUT' name="Speakers (Test)"></AMDevice>
            </VBAudioMatrixDeviceConfiguration>
            <VBAudioMatrixGridConfiguration>
              <Point slotin='VAIO2' in='1' slotout='WIN1.OUT' out='1' dBGain='40.00' mute='0' phase='0' pan='10' />
              <Point slotin='VAIO2' in='2' slotout='WIN1.OUT' out='2' dBGain='loud' mute='0' phase='0' />
              <Point slotin='VAIO2' in='2' slotout='WIN1.OUT' out='2' dBGain='0.00' mute='0' phase='0' />
              <Point slotin='VAIO2' in='3' slotout='WIN2.OUT' out='3' dBGain='0.00' mute='0' phase='0' />
            </VBAudioMatrixGridConfiguration></VBAudioMatrixSettings>"#;
        let im = import(xml).unwrap();
        assert_eq!(im.graph.crosspoints.len(), 3, "the repeated point is kept once");
        let all = im.warnings.join("\n");
        assert!(all.contains("\"pan\""), "an unread setting is named: {all}");
        assert!(all.contains("turned down"), "a too-loud gain is reported: {all}");
        assert!(all.contains("full volume"), "an unreadable gain is reported: {all}");
        assert!(all.contains("only the first is kept"), "a repeated point is reported: {all}");
        assert!(all.contains("WIN2.OUT stays closed"), "a shared device is reported: {all}");
    }

    #[test]
    fn rejects_files_that_are_not_matrix() {
        assert!(import("<a/>").is_err());
        assert!(import("not xml").is_err());
        assert!(import("<VBAudioMatrixSettings/>").is_err());
    }
}
