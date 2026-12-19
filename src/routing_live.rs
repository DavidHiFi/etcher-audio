//! The routing graph in the form the audio thread plays: each pair of
//! devices with the channel pairs and multipliers between them, built on the
//! app's side and handed over without a lock.
//!
//! Handing over: the app posts a new table into `Mailbox`; the audio thread
//! swaps it in at the top of a block with one atomic exchange. The table it
//! drops is parked in `retired` for the app side to free on its next post,
//! so the audio thread never frees (or allocates) memory.

use crate::routing_graph::RoutingGraph;
use std::ptr;
use std::sync::atomic::{AtomicPtr, Ordering};

/// One channel pair: 0-based channels and the signed multiplier (a phase flip
/// is a negative one).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub src: u16,
    pub dst: u16,
    pub gain: f32,
}

/// Everything one input device sends to one output device.
#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    /// The input's device as written in the graph.
    pub input: String,
    /// The output's device as written in the graph.
    pub output: String,
    /// Lower-case lookup keys, matching the engine's maps.
    pub in_key: String,
    pub out_key: String,
    pub points: Vec<Point>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Table {
    pub links: Vec<Link>,
}

impl Table {
    /// Build the playable table. Muted points, silent points and ports the
    /// engine cannot open are left out. `in_key` and `out_key` turn a device
    /// into the engine's map keys.
    pub fn compile(g: &RoutingGraph, in_key: impl Fn(&str) -> String, out_key: impl Fn(&str) -> String) -> Table {
        let mut links: Vec<Link> = Vec::new();
        for x in &g.crosspoints {
            if x.muted || x.gain <= 0.0 || !x.gain.is_finite() {
                continue;
            }
            let (Some(i), Some(o)) = (g.inputs.iter().find(|p| p.id == x.from), g.outputs.iter().find(|p| p.id == x.to)) else { continue };
            if crate::matrix_import::is_unmapped(&i.device) || crate::matrix_import::is_unmapped(&o.device) {
                continue;
            }
            let gain = if x.phase_invert { -x.gain } else { x.gain };
            let p = Point { src: x.from_channel.saturating_sub(1), dst: x.to_channel.saturating_sub(1), gain };
            match links.iter_mut().find(|l| l.input == i.device && l.output == o.device) {
                Some(l) => l.points.push(p),
                None => links.push(Link { input: i.device.clone(), output: o.device.clone(), in_key: in_key(&i.device), out_key: out_key(&o.device), points: vec![p] }),
            }
        }
        Table { links }
    }

    /// The devices the table reads from and writes to. A point counts only
    /// when `compile` would keep it (not muted, a real positive gain).
    pub fn devices(g: &RoutingGraph) -> (Vec<String>, Vec<String>) {
        let used = |id: &str, from: bool| {
            g.crosspoints
                .iter()
                .any(|x| !x.muted && x.gain > 0.0 && x.gain.is_finite() && if from { x.from == id } else { x.to == id })
        };
        let ins = g.inputs.iter().filter(|p| !crate::matrix_import::is_unmapped(&p.device) && used(&p.id, true)).map(|p| p.device.clone()).collect();
        let outs = g.outputs.iter().filter(|p| !crate::matrix_import::is_unmapped(&p.device) && used(&p.id, false)).map(|p| p.device.clone()).collect();
        (ins, outs)
    }

    /// Whether any point writes to this output key.
    pub fn feeds(&self, out_key: &str) -> bool {
        self.links.iter().any(|l| l.out_key == out_key)
    }
}

/// Add `src` (frames of `src_ch` channels) into `dst` (frames of `dst_ch`
/// channels) through the points. Channels past either side are skipped, so a
/// device that opened with fewer channels than the graph says plays what it can.
pub fn mix_into(src: &[f32], src_ch: usize, dst: &mut [f32], dst_ch: usize, points: &[Point]) {
    if src_ch == 0 || dst_ch == 0 {
        return;
    }
    let frames = (src.len() / src_ch).min(dst.len() / dst_ch);
    for p in points {
        let (s, d) = (p.src as usize, p.dst as usize);
        if s >= src_ch || d >= dst_ch {
            continue;
        }
        let g = p.gain;
        for f in 0..frames {
            dst[f * dst_ch + d] += src[f * src_ch + s] * g;
        }
    }
}

/// A one-slot, lock-free hand-over from the app to the audio thread.
pub struct Mailbox {
    pending: AtomicPtr<Table>,
    retired: AtomicPtr<Table>,
}

impl Default for Mailbox {
    fn default() -> Self {
        Mailbox { pending: AtomicPtr::new(ptr::null_mut()), retired: AtomicPtr::new(ptr::null_mut()) }
    }
}

fn free(p: *mut Table) {
    if !p.is_null() {
        // SAFETY: every pointer in the mailbox came from Box::into_raw and is
        // owned by whoever took it out with a swap.
        drop(unsafe { Box::from_raw(p) });
    }
}

impl Mailbox {
    /// App side: hand over a new table. Frees the table the audio thread let
    /// go of last time, and any table it never picked up.
    pub fn post(&self, t: Table) {
        free(self.retired.swap(ptr::null_mut(), Ordering::AcqRel));
        free(self.pending.swap(Box::into_raw(Box::new(t)), Ordering::AcqRel));
    }

    /// Audio side: swap a waiting table into `active`. Takes it only once the
    /// last retired table has been freed by the app side, so nothing is ever
    /// freed here. True when the table changed.
    pub fn take(&self, active: &mut Option<Box<Table>>) -> bool {
        if !self.retired.load(Ordering::Acquire).is_null() || self.pending.load(Ordering::Acquire).is_null() {
            return false;
        }
        let p = self.pending.swap(ptr::null_mut(), Ordering::AcqRel);
        if p.is_null() {
            return false;
        }
        // SAFETY: `p` came from Box::into_raw in `post`, and the swap made it ours.
        let old = std::mem::replace(active, Some(unsafe { Box::from_raw(p) }));
        if let Some(b) = old {
            self.retired.store(Box::into_raw(b), Ordering::Release);
        }
        true
    }

    /// App side: free whatever is parked, once the audio thread has stopped.
    pub fn clear(&self) {
        free(self.retired.swap(ptr::null_mut(), Ordering::AcqRel));
        free(self.pending.swap(ptr::null_mut(), Ordering::AcqRel));
    }
}

impl Drop for Mailbox {
    fn drop(&mut self) {
        self.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routing_graph::{Crosspoint, Port};

    fn port(id: &str, device: &str, channels: u16) -> Port {
        Port { id: id.into(), name: id.into(), device: device.into(), channels }
    }

    fn x(from: &str, fc: u16, to: &str, tc: u16, gain: f32, muted: bool, phase_invert: bool) -> Crosspoint {
        Crosspoint { id: format!("{from}{fc}{to}{tc}"), from: from.into(), from_channel: fc, to: to.into(), to_channel: tc, gain, muted, phase_invert }
    }

    fn graph() -> RoutingGraph {
        RoutingGraph {
            inputs: vec![port("a", "Mic", 2), port("m", "matrix:VASIO8", 8)],
            outputs: vec![port("o", "Speakers", 4)],
            crosspoints: vec![
                x("a", 1, "o", 1, 1.0, false, false),
                x("a", 2, "o", 4, 0.5, false, true),
                x("a", 2, "o", 2, 1.0, true, false),
                x("m", 1, "o", 3, 1.0, false, false),
            ],
        }
    }

    #[test]
    fn compiles_skips_muted_and_unmapped_and_flips_phase() {
        let t = Table::compile(&graph(), |d| format!("device:{}", d.to_lowercase()), str::to_lowercase);
        assert_eq!(t.links.len(), 1);
        let l = &t.links[0];
        assert_eq!((l.in_key.as_str(), l.out_key.as_str()), ("device:mic", "speakers"));
        assert_eq!(l.points, vec![Point { src: 0, dst: 0, gain: 1.0 }, Point { src: 1, dst: 3, gain: -0.5 }]);
        assert!(t.feeds("speakers") && !t.feeds("other"));
        let (ins, outs) = Table::devices(&graph());
        assert_eq!((ins, outs), (vec!["Mic".to_string()], vec!["Speakers".to_string()]));
    }

    #[test]
    fn a_broken_gain_is_not_a_device_user() {
        let mut g = graph();
        g.crosspoints.retain(|x| x.from == "m");
        g.crosspoints[0].gain = f32::NAN;
        assert!(Table::compile(&g, str::to_string, str::to_string).links.is_empty());
        assert_eq!(Table::devices(&g), (Vec::<String>::new(), Vec::<String>::new()), "a point compile drops must not open a device");
        g.crosspoints[0].gain = 1.0;
        // The point is live now, but its input is a slot the engine cannot
        // open, so only the output device is listed.
        assert_eq!(Table::devices(&g), (Vec::new(), vec!["Speakers".to_string()]));
    }

    #[test]
    fn mixes_channel_to_channel() {
        let t = Table::compile(&graph(), str::to_string, str::to_string);
        let src = [0.2, 0.4, 0.6, 0.8]; // two stereo frames
        let mut dst = [0.0f32; 8]; // two frames of four channels
        mix_into(&src, 2, &mut dst, 4, &t.links[0].points);
        assert_eq!(dst, [0.2, 0.0, 0.0, -0.2, 0.6, 0.0, 0.0, -0.4]);
        // A device that opened with fewer channels drops what does not fit.
        let mut mono = [0.0f32; 2];
        mix_into(&src, 2, &mut mono, 1, &t.links[0].points);
        assert_eq!(mono, [0.2, 0.6]);
    }

    #[test]
    fn mailbox_hands_over_and_frees_on_the_app_side() {
        let mb = Mailbox::default();
        let mut active: Option<Box<Table>> = None;
        assert!(!mb.take(&mut active));
        mb.post(Table::compile(&graph(), str::to_string, str::to_string));
        assert!(mb.take(&mut active));
        assert_eq!(active.as_ref().unwrap().links.len(), 1);
        // A second post while the first is active: the old one is parked, not freed here.
        mb.post(Table::default());
        assert!(mb.take(&mut active));
        assert!(active.as_ref().unwrap().links.is_empty());
        assert!(!mb.retired.load(Ordering::Acquire).is_null());
        // A third post waits until the app frees the parked one (which post does).
        mb.post(Table::compile(&graph(), str::to_string, str::to_string));
        assert!(mb.retired.load(Ordering::Acquire).is_null());
        assert!(mb.take(&mut active));
        assert_eq!(active.as_ref().unwrap().links.len(), 1);
    }
}
