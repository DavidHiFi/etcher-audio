//! Etcher's own virtual cables.
//!
//! Eight virtual inputs and six virtual outputs, presented as first-class
//! endpoints in every picker. A cable is a name bound to a real Windows
//! endpoint. Etcher's own virtual devices ("Etcher Virtual Input N" and
//! "Etcher Virtual Output N") always win. Another maker's virtual cables are
//! only a fallback on machines without Etcher's driver (a migration choice),
//! and nothing needs them installed.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;

pub const INPUTS: usize = 8;
pub const OUTPUTS: usize = 6;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Cable {
    /// Stable id: `in1`..`in8`, `out1`..`out6`.
    pub id: String,
    /// What the owner sees: `Etcher Virtual Input 1`.
    pub name: String,
    /// `capture`: apps record from it. `render`: apps play into it.
    pub flow: String,
    /// The Windows endpoint name it works through, empty when unbound.
    pub bound: String,
}

#[derive(Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Cables {
    pub list: Vec<Cable>,
}

/// One installed Windows endpoint, as the device scan sees it.
pub struct Seen {
    pub name: String,
    pub flow: String,
}

impl Cables {
    /// The full cable plan, unbound.
    pub fn plan() -> Self {
        let mut list = Vec::with_capacity(INPUTS + OUTPUTS);
        for n in 1..=INPUTS {
            list.push(Cable {
                id: format!("in{n}"),
                name: format!("Etcher Virtual Input {n}"),
                flow: "capture".into(),
                bound: String::new(),
            });
        }
        for n in 1..=OUTPUTS {
            list.push(Cable {
                id: format!("out{n}"),
                name: format!("Etcher Virtual Output {n}"),
                flow: "render".into(),
                bound: String::new(),
            });
        }
        Self { list }
    }

    pub fn get(&self, id: &str) -> Option<&Cable> {
        self.list.iter().find(|c| c.id == id)
    }

    pub fn bind(&mut self, id: &str, device: &str) -> Result<(), String> {
        let c = self.get(id).ok_or_else(|| format!("no cable called {id}"))?;
        if c.flow == "capture" && !looks_like_capture(device) {
            return Err(format!("{device} does not take recordings"));
        }
        if c.flow == "render" && !looks_like_render(device) {
            return Err(format!("{device} does not take playback"));
        }
        self.get_mut(id).unwrap().bound = device.to_string();
        Ok(())
    }

    fn get_mut(&mut self, id: &str) -> Option<&mut Cable> {
        self.list.iter_mut().find(|c| c.id == id)
    }

    /// Point every unbound cable at a matching endpoint, in order. Only virtual
    /// endpoints qualify: a cable never claims someone's microphone or
    /// speakers. Etcher's own slot of the same number comes first. Once
    /// Etcher's own driver is installed, only Etcher's endpoints are taken:
    /// another maker's virtual cable (Matrix's included) is a migration
    /// choice for machines without Etcher's driver, never an automatic
    /// preference in the replacement path.
    pub fn auto_bind(&mut self, seen: &[Seen]) {
        let foreign = !seen.iter().any(|s| is_etcher(&s.name));
        self.auto_bind_with(seen, foreign);
    }

    /// `auto_bind`, with the fallback to other makers' virtual cables spelled
    /// out: with `foreign` false only Etcher's own endpoints are bound.
    /// Endpoints already claimed by another cable stay with that cable.
    pub fn auto_bind_with(&mut self, seen: &[Seen], foreign: bool) {
        let mut taken: HashSet<_> = self.list.iter().filter(|c| !c.bound.is_empty()).map(|c| c.bound.clone()).collect();
        let find = |flow: &str, n: usize, taken: &HashSet<String>| -> Option<String> {
            if let Some(s) = seen.iter().find(|s| s.flow == flow && etcher_match(flow, n, &s.name)) {
                return (!taken.contains(&s.name)).then(|| s.name.clone());
            }
            if !foreign {
                return None;
            }
            let mut matches: Vec<&Seen> = seen.iter().filter(|s| s.flow == flow && looks_virtual(&s.name) && !is_feed(&s.name)).collect();
            matches.sort_by_key(|s| rank(&s.name));
            let pair = matches.iter().find(|s| pair_number(&s.name) == Some(n) && !taken.contains(&s.name));
            if let Some(s) = pair {
                return Some(s.name.clone());
            }
            // Leave numbered endpoints for their own slots. A gap in those
            // numbers can still take the first unclaimed plain cable.
            matches.iter()
                .find(|s| pair_number(&s.name).is_none() && !taken.contains(&s.name))
                .map(|s| s.name.clone())
        };
        for c in self.list.iter_mut() {
            if !c.bound.is_empty() {
                continue;
            }
            let n: usize = c.id.trim_start_matches(['i', 'n', 'o', 'u', 't']).parse().unwrap_or(0);
            if n == 0 {
                continue;
            }
            if let Some(device) = find(&c.flow, n, &taken) {
                taken.insert(device.clone());
                c.bound = device;
            }
        }
    }

    /// Move cables onto Etcher's own device of the same number when it is
    /// installed and the cable points at nothing that is there now, or at
    /// another maker's cable or another Etcher slot. Returns how many moved.
    pub fn prefer_etcher(&mut self, seen: &[Seen]) -> usize {
        let mut moves = Vec::new();
        for (index, c) in self.list.iter().enumerate() {
            let n = c.id.trim_start_matches(['i', 'n', 'o', 'u', 't']).parse().unwrap_or(0);
            let Some(own) = seen.iter().find(|s| s.flow == c.flow && etcher_match(&c.flow, n, &s.name)) else { continue };
            if c.bound == own.name {
                continue;
            }
            let gone = !seen.iter().any(|s| s.name == c.bound);
            if c.bound.is_empty() || gone || rank(&c.bound) <= 1 {
                moves.push((index, &own.name));
            }
        }
        // Swaps can proceed together. When a partial scan leaves a cable in
        // place, defer any moves that would claim its endpoint.
        loop {
            let moving: HashSet<_> = moves.iter().map(|(index, _)| *index).collect();
            let blocked: HashSet<_> = self.list.iter().enumerate()
                .filter(|(index, _)| !moving.contains(index))
                .map(|(_, cable)| &cable.bound)
                .collect();
            moves.retain(|(_, name)| !blocked.contains(name));
            if moves.len() == moving.len() {
                break;
            }
        }
        let moved = moves.len();
        for (index, name) in moves {
            self.list[index].bound.clone_from(name);
        }
        moved
    }

    /// The real endpoint behind a cable id, if it is bound.
    pub fn device_of(&self, id: &str) -> Option<&str> {
        self.get(id).filter(|c| !c.bound.is_empty()).map(|c| c.bound.as_str())
    }

    /// The cable whose binding is this endpoint, if any.
    pub fn cable_of(&self, device: &str) -> Option<&Cable> {
        self.list.iter().find(|c| c.bound == device)
    }

    pub fn load(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(raw) => match serde_json::from_str::<Cables>(&raw) {
                Ok(mut c) => {
                    let plan = Self::plan();
                    for p in plan.list {
                        if !c.list.iter().any(|x| x.id == p.id) {
                            c.list.push(p);
                        }
                    }
                    c
                }
                Err(_) => Self::plan(),
            },
            Err(_) => Self::plan(),
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(d) = path.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let body = serde_json::to_string_pretty(self).map_err(|e| e.to_string())? + "\n";
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, body).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("cannot replace {}: {e}", path.display()))
    }
}

/// Matrix VAIO names carry their slot number: `... Input 3` is slot 3.
fn pair_number(name: &str) -> Option<usize> {
    let label = name.trim().split_once(" (").map_or(name, |(label, _)| label);
    let low = label.to_lowercase();
    if !(low.contains("input") || low.contains("output")) {
        return None;
    }
    low.split_whitespace().next_back()?.parse().ok()
}

fn looks_like_capture(name: &str) -> bool {
    let low = name.to_lowercase();
    low.contains("input") || low.contains("output") || low.contains("microphone") || low.contains("capture") || low.contains("line")
}

fn looks_like_render(name: &str) -> bool {
    let low = name.to_lowercase();
    low.contains("output") || low.contains("input") || low.contains("speaker") || low.contains("headphone") || low.contains("render")
}

/// Only a virtual endpoint can serve as a cable: Etcher's own, another
/// maker's cable, anything that names itself as one. Hardware never qualifies.
fn looks_virtual(name: &str) -> bool {
    let low = name.to_lowercase();
    low.contains("etcher") || low.contains("matrix") || low.contains("cable") || low.contains("virtual") || low.contains("vaio")
}

fn is_etcher(name: &str) -> bool {
    let name = name.trim();
    etcher_slot(name).is_some()
        || name.eq_ignore_ascii_case(crate::vdev::DEVICE)
        || name.rsplit_once(" (").is_some_and(|(_, driver)| is_etcher_driver_suffix(driver))
}

fn is_etcher_driver_suffix(suffix: &str) -> bool {
    suffix.strip_suffix(')').is_some_and(|driver| driver.eq_ignore_ascii_case(crate::vdev::DEVICE))
}

/// Who gets first claim on a slot: Etcher's own ends (0), other makers'
/// two-ended cables (1), then any other virtual end, like an interface's own
/// loopback pair (2).
fn rank(name: &str) -> u8 {
    let low = name.to_lowercase();
    if is_etcher(name) {
        0
    } else if low.contains("matrix") || low.contains("cable") || low.contains("vaio") {
        1
    } else {
        2
    }
}

/// The Etcher slot a Windows name stands for, with or without the
/// "(Etcher Virtual Audio)" part Windows adds.
fn etcher_slot(name: &str) -> Option<crate::vdev::Slot> {
    let n = name.trim();
    let n = match n.rsplit_once(" (") {
        Some((label, driver)) if is_etcher_driver_suffix(driver) => label,
        _ => n,
    };
    crate::vdev::parse_slot(n)
}

/// "Etcher Feed N" is the end Etcher itself plays into; it is never a cable.
fn is_feed(name: &str) -> bool {
    etcher_slot(name).is_some_and(|s| s.kind == crate::vdev::Kind::Feed)
}

/// Cable in N records from "Etcher Virtual Input N"; out N plays into
/// "Etcher Virtual Output N".
fn etcher_match(flow: &str, n: usize, name: &str) -> bool {
    use crate::vdev::Kind;
    etcher_slot(name).is_some_and(|s| s.n as usize == n && matches!((flow, s.kind), ("capture", Kind::Input) | ("render", Kind::Output)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(name: &str, flow: &str) -> Seen {
        Seen { name: name.into(), flow: flow.into() }
    }

    #[test]
    fn etcher_devices_win_and_nothing_needs_matrix() {
        let both = vec![
            seen("Virtual Audio Matrix Input 1", "capture"),
            seen("Virtual Audio Matrix Output 1", "render"),
            seen("Etcher Virtual Input 1 (Etcher Virtual Audio)", "capture"),
            seen("Etcher Virtual Output 1 (Etcher Virtual Audio)", "render"),
            seen("Etcher Feed 1 (Etcher Virtual Audio)", "render"),
            seen("Etcher Virtual Input 2 (Etcher Virtual Audio)", "capture"),
        ];
        let mut c = Cables::plan();
        c.auto_bind(&both);
        assert_eq!(c.device_of("in1"), Some("Etcher Virtual Input 1 (Etcher Virtual Audio)"));
        assert_eq!(c.device_of("out1"), Some("Etcher Virtual Output 1 (Etcher Virtual Audio)"));
        assert_eq!(c.device_of("in2"), Some("Etcher Virtual Input 2 (Etcher Virtual Audio)"));
        // The feed is never handed out as a cable.
        assert!(c.list.iter().all(|x| !x.bound.contains("Feed")));
        // A cable saved on Matrix moves to Etcher's own device once it is there.
        let mut old = Cables::plan();
        old.bind("in1", "Virtual Audio Matrix Input 1").unwrap();
        old.bind("out1", "Virtual Audio Matrix Output 1").unwrap();
        assert_eq!(old.prefer_etcher(&both), 3);
        assert_eq!(old.device_of("in1"), Some("Etcher Virtual Input 1 (Etcher Virtual Audio)"));
        // With no Matrix and no other cables installed, nothing fails.
        let mut none = Cables::plan();
        none.auto_bind(&[seen("Speakers (Realtek)", "render")]);
        assert_eq!(none.prefer_etcher(&[]), 0);
        assert!(none.list.iter().all(|x| x.bound.is_empty()));
    }

    #[test]
    fn plan_has_eight_inputs_and_six_outputs() {
        let c = Cables::plan();
        assert_eq!(c.list.iter().filter(|x| x.flow == "capture").count(), 8);
        assert_eq!(c.list.iter().filter(|x| x.flow == "render").count(), 6);
        assert_eq!(c.get("in1").unwrap().name, "Etcher Virtual Input 1");
        assert_eq!(c.get("out6").unwrap().name, "Etcher Virtual Output 6");
    }

    #[test]
    fn once_etcher_is_installed_matrix_is_never_chosen_automatically() {
        let devices = vec![
            seen("Etcher Virtual Input 1 (Etcher Virtual Audio)", "capture"),
            seen("Virtual Audio Matrix Input 2", "capture"),
            seen("Virtual Audio Matrix Output 2", "render"),
            seen("CABLE Input (VB-Audio)", "render"),
        ];
        let mut c = Cables::plan();
        c.auto_bind(&devices);
        assert_eq!(c.device_of("in1"), Some("Etcher Virtual Input 1 (Etcher Virtual Audio)"));
        assert_eq!(c.device_of("in2"), None, "Matrix never fills a slot once Etcher owns the cables");
        assert_eq!(c.device_of("out2"), None);
        // The migration choice is still there when a caller asks for it.
        let mut mig = Cables::plan();
        mig.auto_bind_with(&devices, true);
        assert_eq!(mig.device_of("in2"), Some("Virtual Audio Matrix Input 2"));
    }

    #[test]
    fn auto_bind_pairs_matrix_slots_in_order() {
        let mut c = Cables::plan();
        let devices = vec![
            seen("Speakers (Realtek)", "render"),
            seen("Virtual Audio Matrix Input 1", "capture"),
            seen("Virtual Audio Matrix Output 1", "render"),
            seen("Virtual Audio Matrix Input 2", "capture"),
            seen("Virtual Audio Matrix Output 2", "render"),
            seen("Microphone (TLM 103)", "capture"),
        ];
        c.auto_bind(&devices);
        assert_eq!(c.device_of("in1"), Some("Virtual Audio Matrix Input 1"));
        assert_eq!(c.device_of("out1"), Some("Virtual Audio Matrix Output 1"));
        assert_eq!(c.device_of("in2"), Some("Virtual Audio Matrix Input 2"));
        assert_eq!(c.device_of("out2"), Some("Virtual Audio Matrix Output 2"));
        // Slot 3 has no virtual pair, so nothing binds and nothing lies.
        assert_eq!(c.device_of("in3"), None);
        // Bindings never touch hardware endpoints, even by position.
        assert!(c.cable_of("Speakers (Realtek)").is_none());
        assert!(c.cable_of("Microphone (TLM 103)").is_none());
        assert_eq!(c.device_of("in4"), None);
    }

    #[test]
    fn plain_cable_ends_fill_the_first_slots() {
        let mut c = Cables::plan();
        let devices = vec![seen("CABLE Output (VB-Audio)", "capture"), seen("CABLE Input (VB-Audio)", "render")];
        c.auto_bind(&devices);
        assert_eq!(c.device_of("in1"), Some("CABLE Output (VB-Audio)"));
        assert_eq!(c.device_of("out1"), Some("CABLE Input (VB-Audio)"));
    }

    #[test]
    fn sparse_matrix_slot_is_bound_only_once() {
        let mut c = Cables::plan();
        c.bind("out2", "Virtual Audio Matrix Output 2").unwrap();
        c.auto_bind(&[seen("Virtual Audio Matrix Output 2", "render")]);
        assert_eq!(c.device_of("out1"), None);
        assert_eq!(c.device_of("out2"), Some("Virtual Audio Matrix Output 2"));
    }

    #[test]
    fn sparse_numbered_endpoints_leave_room_for_plain_cables() {
        let mut c = Cables::plan();
        let matrix = "Virtual Audio Matrix Output 2 (VB-Audio Matrix VAIO)";
        let cable = "CABLE Input (VB-Audio)";
        let devices = [seen(matrix, "render"), seen(cable, "render")];
        c.auto_bind(&devices);
        assert_eq!(c.device_of("out1"), Some(cable));
        assert_eq!(c.device_of("out2"), Some(matrix));
        assert_eq!(c.device_of("out3"), None);
    }

    #[test]
    fn sparse_matrix_endpoint_starts_in_its_numbered_slot() {
        let mut c = Cables::plan();
        c.auto_bind(&[seen("Virtual Audio Matrix Output 2", "render")]);
        assert_eq!(c.device_of("out1"), None);
        assert_eq!(c.device_of("out2"), Some("Virtual Audio Matrix Output 2"));
    }

    #[test]
    fn prefer_etcher_repairs_crossed_slots() {
        let first = "Etcher Virtual Output 1 (Etcher Virtual Audio)";
        let second = "Etcher Virtual Output 2 (Etcher Virtual Audio)";
        let mut c = Cables::plan();
        c.bind("out1", second).unwrap();
        c.bind("out2", first).unwrap();
        assert_eq!(c.prefer_etcher(&[seen(second, "render")]), 0);
        assert_eq!(c.device_of("out1"), Some(second));
        assert_eq!(c.device_of("out2"), Some(first));
        let devices = [seen(first, "render"), seen(second, "render")];
        assert_eq!(c.prefer_etcher(&devices), 2);
        assert_eq!(c.device_of("out1"), Some(first));
        assert_eq!(c.device_of("out2"), Some(second));
        assert_eq!(c.prefer_etcher(&devices), 0);
    }

    #[test]
    fn unnamed_etcher_slot_still_disables_foreign_fallback() {
        let mut c = Cables::plan();
        c.auto_bind(&[
            seen("Line (Etcher Virtual Audio)", "render"),
            seen("Virtual Audio Matrix Output 1", "render"),
        ]);
        assert_eq!(c.device_of("out1"), None);
    }

    #[test]
    fn similar_names_from_other_drivers_leave_matrix_fallback_available() {
        let mut c = Cables::plan();
        let matrix = "Virtual Audio Matrix Output 1";
        c.auto_bind(&[
            seen("Etcher Virtual Audio Bridge", "render"),
            seen("Etcher Virtual Output 1 (Other Driver)", "render"),
            seen(matrix, "render"),
        ]);
        assert_eq!(c.device_of("out1"), Some(matrix));
    }

    #[test]
    fn matrix_slots_beat_an_interfaces_own_virtual_pair() {
        let mut c = Cables::plan();
        let devices = vec![
            seen("Main/Virtual 1 L/R (2- Quantum ES 2)", "render"),
            seen("Virtual Audio Matrix Output 1", "render"),
            seen("Virtual 2 L/R (2- Quantum ES 2)", "render"),
        ];
        c.auto_bind(&devices);
        assert_eq!(c.device_of("out1"), Some("Virtual Audio Matrix Output 1"));
        // Leftover slots may take the interface's pair; the cable says so.
        assert_eq!(c.device_of("out2"), Some("Main/Virtual 1 L/R (2- Quantum ES 2)"));
        assert_eq!(c.device_of("out3"), Some("Virtual 2 L/R (2- Quantum ES 2)"));
    }

    #[test]
    fn hardware_never_binds_even_with_no_virtual_ends() {
        let mut c = Cables::plan();
        let devices = vec![seen("Speakers (Realtek)", "render"), seen("Microphone (TLM 103)", "capture")];
        c.auto_bind(&devices);
        assert!(c.list.iter().all(|x| x.bound.is_empty()));
    }

    #[test]
    fn bind_checks_the_flow() {
        let mut c = Cables::plan();
        assert!(c.bind("in1", "Virtual Audio Matrix Input 1").is_ok());
        assert!(c.bind("in1", "Speakers (Realtek)").is_err());
        assert!(c.bind("out1", "Speakers (Realtek)").is_ok());
        assert!(c.bind("nope", "x").is_err());
    }

    #[test]
    fn round_trips_through_the_file() {
        let dir = std::env::temp_dir().join("etcher-cables-test");
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("cables.json");
        let mut c = Cables::plan();
        c.bind("out2", "Virtual Audio Matrix Output 2").unwrap();
        c.save(&p).unwrap();
        let back = Cables::load(&p);
        assert_eq!(back.device_of("out2"), Some("Virtual Audio Matrix Output 2"));
        assert_eq!(back.list.len(), 14);
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn load_fills_new_slots_into_an_old_file() {
        let dir = std::env::temp_dir().join("etcher-cables-test");
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("cables-old.json");
        let mut c = Cables::plan();
        c.list.truncate(4); // an old file from a smaller plan
        std::fs::write(&p, serde_json::to_string(&c).unwrap()).unwrap();
        let back = Cables::load(&p);
        assert_eq!(back.list.len(), 14);
        assert!(back.get("out6").is_some());
        let _ = std::fs::remove_file(&p);
    }
}
