//! MIDI tracks: notes and controller moves from a MIDI port play the
//! instrument at the head of a track's effects chain, the way an Ableton MIDI
//! track does.
//!
//! The pieces here carry no sound. They take the raw bytes that come in on
//! MIDI ports, drop what a midi.json button already uses (the Stream Deck
//! keeps working), keep what a track listens to (its port and channel), and
//! turn what is left into events placed at a sample offset inside the block
//! that is being mixed. The VST3 and VST2 hosts turn those events into the
//! plugin's own formats.
//!
//! Ports: the Stream Deck's port is already open for the buttons, so its bytes
//! come in from midi.rs. Every other port a MIDI track wants is opened here,
//! on a small background thread, and closed again when no track wants it.

use crate::midi::{self, MidiCfg};
use midir::{Ignore, MidiInput, MidiInputConnection};
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, Once, OnceLock};
use std::time::{Duration, Instant};

/// Most raw messages waiting for the mixer; older ones are dropped first.
const MAX_PENDING: usize = 2048;
/// Most events one block hands to one instrument.
pub const MAX_EVENTS: usize = 512;
/// A message older than this when its block is mixed is a leftover (the mixer
/// was stopped or stalled), and would play late as a stray note.
const STALE_US: u64 = 1_000_000;
/// Past `MAX_EVENTS`, note-offs and rescue controllers still get in (by
/// making room), up to this many extra, so an off is never the event a cap
/// drops while its on was delivered.
const MAX_WITH_OFFS: usize = MAX_EVENTS + 128;
/// The rescue controllers: All Sound Off (120), Reset All Controllers (121)
/// and All Notes Off (123). They end stuck notes, so they are playing, not
/// settings, and always reach the instrument (see `Ev::is_rescue`).
pub const CC_ALL_SOUND_OFF: u8 = 120;
pub const CC_RESET_CONTROLLERS: u8 = 121;
pub const CC_ALL_NOTES_OFF: u8 = 123;
/// Every port at once, spelled out. An empty track setting still means
/// every port for saved tracks; once the picker writes this instead, empty
/// can come to mean no port (see notes\audit\fix-07-midi.md, H4).
pub const ALL_PORTS: &str = "*";
/// VST3's pitch-bend controller number (kPitchBend in the VST3 bindings),
/// pinned by test so a bindings upgrade cannot silently misroute bend.
pub const VST3_PITCH_BEND: i16 = 129;

/// Microseconds since the first call, one clock for every port.
pub fn now_micros() -> u64 {
    static T0: OnceLock<Instant> = OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_micros() as u64
}

// ---------------------------------------------------------------- messages

/// One message off a port: a note, a controller or a pitch bend.
#[derive(Clone, Debug, PartialEq)]
pub struct Raw {
    pub port: String,
    /// When it arrived, in `now_micros`.
    pub at: u64,
    pub status: u8,
    pub a: u8,
    pub b: u8,
    /// A midi.json button uses it, so MIDI tracks never see it.
    pub mapped: bool,
}

/// What a MIDI track plays. Channels run 0 to 15 here.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ev {
    NoteOn { ch: u8, pitch: u8, vel: u8 },
    NoteOff { ch: u8, pitch: u8, vel: u8 },
    Cc { ch: u8, num: u8, val: u8 },
    /// 0 to 16383, 8192 is centre.
    Bend { ch: u8, val: u16 },
}

/// An event and where in the block it lands, in frames from the block start.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timed {
    pub offset: u32,
    pub ev: Ev,
}

impl Raw {
    /// None for anything a MIDI track ignores (clock, program change, sysex,
    /// pressure).
    pub fn new(port: &str, at: u64, bytes: &[u8], mapped: bool) -> Option<Raw> {
        let (&st, rest) = bytes.split_first()?;
        if !matches!(st & 0xF0, 0x80 | 0x90 | 0xB0 | 0xE0) {
            return None;
        }
        let (&a, &b) = (rest.first()?, rest.get(1)?);
        Some(Raw { port: port.to_string(), at, status: st, a: a & 0x7F, b: b & 0x7F, mapped })
    }

    /// The channel, 1 to 16.
    pub fn channel(&self) -> u8 {
        (self.status & 0x0F) + 1
    }

    pub fn event(&self) -> Ev {
        let ch = self.status & 0x0F;
        match self.status & 0xF0 {
            // A note on with no velocity is a note off.
            0x90 if self.b > 0 => Ev::NoteOn { ch, pitch: self.a, vel: self.b },
            0x90 => Ev::NoteOff { ch, pitch: self.a, vel: 0 },
            0x80 => Ev::NoteOff { ch, pitch: self.a, vel: self.b },
            0xB0 => Ev::Cc { ch, num: self.a, val: self.b },
            _ => Ev::Bend { ch, val: ((self.b as u16) << 7) | self.a as u16 },
        }
    }
}

impl Ev {
    /// The channel, 0 to 15.
    pub fn channel(&self) -> u8 {
        match *self {
            Ev::NoteOn { ch, .. } | Ev::NoteOff { ch, .. } | Ev::Cc { ch, .. } | Ev::Bend { ch, .. } => ch,
        }
    }

    /// The three MIDI bytes, for a plugin that takes raw MIDI (VST2).
    pub fn bytes(&self) -> [u8; 3] {
        match *self {
            Ev::NoteOn { ch, pitch, vel } => [0x90 | ch, pitch, vel],
            Ev::NoteOff { ch, pitch, vel } => [0x80 | ch, pitch, vel],
            Ev::Cc { ch, num, val } => [0xB0 | ch, num, val],
            Ev::Bend { ch, val } => [0xE0 | ch, (val & 0x7F) as u8, (val >> 7) as u8],
        }
    }

    /// A controller or bend as a plugin setting: (MIDI controller number in
    /// VST3's numbering, value 0 to 1). VST3 has no controller events, so a
    /// plugin lists the controllers it wants and the host turns them into
    /// setting changes.
    pub fn as_controller(&self) -> Option<(i16, f64)> {
        match *self {
            Ev::Cc { num, val, .. } => Some((num as i16, val as f64 / 127.0)),
            Ev::Bend { val, .. } => Some((VST3_PITCH_BEND, val as f64 / 16383.0)),
            _ => None,
        }
    }

    /// True for the rescue controllers (All Sound Off, Reset All
    /// Controllers, All Notes Off): ending notes is playing, not setting.
    pub fn is_rescue(&self) -> bool {
        matches!(self, Ev::Cc { num, .. } if matches!(*num, CC_ALL_SOUND_OFF | CC_RESET_CONTROLLERS | CC_ALL_NOTES_OFF))
    }

    /// True when dropping this event could leave a delivered note hanging:
    /// a note off, or a rescue controller. Overflow paths drop anything
    /// else first.
    pub fn must_keep(&self) -> bool {
        matches!(self, Ev::NoteOff { .. }) || self.is_rescue()
    }
}

// ---------------------------------------------------------------- filtering

/// The controllers worth passing on: modulation, sustain and the other
/// performance controls. Most channel mode controllers (120 and up) are held
/// back because a plugin treats them as settings, not as playing, but the
/// rescue ones go through: All Sound Off (120), Reset All Controllers (121)
/// and All Notes Off (123) are how a hung note gets unstuck, so the player
/// (and the recovery path below) must be able to send them.
fn plays(ev: &Ev) -> bool {
    match ev {
        Ev::Cc { num, .. } => *num < 120 || matches!(*num, 120 | 121 | 123),
        _ => true,
    }
}

/// A rescue controller: All Sound Off, Reset All Controllers or All Notes Off.
fn is_rescue(ev: &Ev) -> bool {
    matches!(ev, Ev::Cc { num, .. } if matches!(*num, 120 | 121 | 123))
}

/// Events that must never be dropped for a track while their note-on may
/// have been played: note-offs and the rescue controllers. Every overflow
/// and staleness rule below drops anything else first.
fn must_keep(ev: &Ev) -> bool {
    matches!(ev, Ev::NoteOff { .. }) || is_rescue(ev)
}

/// All-notes-off (with All Sound Off first, which also silences a voice
/// already sounding) on every channel, at offset 0. Feed these straight to
/// an instrument (`Chain::feed_midi`) when its notes may be stuck: after
/// the chain was away on a worker, when the chain changes, or when the
/// mixer or app stops. Sending them to a fresh instrument is harmless.
pub fn all_notes_off_events() -> Vec<Timed> {
    let mut out = Vec::with_capacity(32);
    for ch in 0..16u8 {
        out.push(Timed { offset: 0, ev: Ev::Cc { ch, num: 120, val: 0 } });
        out.push(Timed { offset: 0, ev: Ev::Cc { ch, num: 123, val: 0 } });
    }
    out
}

/// The same rescue as raw messages for `port`, stamped `at`: queued on the
/// bus when a port closes, so the next block a track whose port it was
/// hears the rescue even though no more of its messages will arrive.
fn rescue_raws(port: &str, at: u64) -> Vec<Raw> {
    let mut out = Vec::with_capacity(32);
    for ch in 0..16u8 {
        for num in [120u8, 123] {
            if let Some(r) = Raw::new(port, at, &[0xB0 | ch, num, 0], false) {
                out.push(r);
            }
        }
    }
    out
}

/// Queue an all-notes-off for the instruments listening on `port`. Called
/// when a port closes (here or in midi.rs for the buttons' port), because
/// the note-offs that would have come in on it now never will.
pub fn queue_all_notes_off(port: &str) {
    if !active() {
        return;
    }
    let raws = rescue_raws(port, now_micros());
    let mut b = BUS.lock().unwrap_or_else(|e| e.into_inner());
    for r in raws {
        if b.len() >= MAX_PENDING {
            trim_pending(&mut b);
        }
        b.push(r);
    }
}

/// Whether a midi.json button uses this message. The button takes the
/// message's note or controller on its channel, whatever the value, so the
/// release of a pressed button is taken too.
pub fn is_mapped(cfg: &MidiCfg, bytes: &[u8]) -> bool {
    let Some(&st) = bytes.first() else { return false };
    let (Some(&n), ch) = (bytes.get(1), (st & 0x0F) + 1) else { return false };
    match st & 0xF0 {
        0x80 | 0x90 => midi::find(cfg, ch, true, n & 0x7F).is_some(),
        0xB0 => midi::find(cfg, ch, false, n & 0x7F).is_some(),
        _ => false,
    }
}

/// A track's port setting against the port a message came from: empty takes
/// every port, otherwise the same name, or a name that holds it (the way
/// midi.json finds its port).
pub fn port_matches(from: &str, port: &str) -> bool {
    let f = from.trim().to_lowercase();
    if f.is_empty() {
        return true;
    }
    let p = port.trim().to_lowercase();
    p == f || p.contains(&f)
}

/// Whether a MIDI track listening on `from` (empty is every port) and
/// `channel` (0 is every channel, else 1 to 16) takes this message.
pub fn accepts(from: &str, channel: u8, m: &Raw) -> bool {
    !m.mapped && port_matches(from, &m.port) && (channel == 0 || m.channel() == channel) && plays(&m.event())
}

/// Where a message lands in a block of `n` frames. The block follows the
/// previous one, which began at `prev`, so a message that arrived `d`
/// microseconds after that sits `d` microseconds of sound into this block.
///
/// Error bound: `prev` is a wall-clock stamp, so if blocks are not exactly
/// back-to-back every offset can be out by up to about one block. A message
/// past the block end clamps to its last frame here; `events_for_counted`
/// does not rely on that clamp — it carries such messages to the next block
/// (see there), which bounds the placement error to one block instead of
/// bunching late chords into the last frames.
pub fn offset(at: u64, prev: u64, rate: u32, n: usize) -> u32 {
    let frames = at.saturating_sub(prev) as u128 * rate as u128 / 1_000_000;
    frames.min(n.saturating_sub(1) as u128) as u32
}

/// When a block of `n` frames starting at `prev` ends, in `now_micros` terms.
/// The mixer advances its block start by this each block (re-anchoring to
/// the real time after a stall) so offsets stay honest.
pub fn block_end(prev: u64, n: usize, rate: u32) -> u64 {
    if rate == 0 {
        return prev;
    }
    prev.saturating_add((n as u64).saturating_mul(1_000_000) / rate as u64)
}

/// A message is stale when it arrived over a second ago — unless it is a
/// note-off or a rescue controller. Dropping a late note-on is right (it
/// would play as a stray note), but dropping its note-off hangs the note
/// forever, and a late all-notes-off is exactly the recovery we want.
fn stale(m: &Raw, ev: &Ev, now: u64) -> bool {
    now.saturating_sub(m.at) > STALE_US && !must_keep(ev)
}

/// The events for one MIDI track's block, in time order. `msgs` are every
/// message that came in since the previous block, from every port.
pub fn events_for(from: &str, channel: u8, msgs: &[Raw], prev: u64, now: u64, n: usize, rate: u32, out: &mut Vec<Timed>) {
    events_for_counted(from, channel, msgs, prev, now, n, rate, out);
}

/// Like `events_for`, and returns how many of `msgs` were consumed: the
/// caller keeps the unconsumed tail (`msgs[returned..]`) for the next block.
///
/// A message for this track that arrived at or after the block end is not
/// clamped into the last frames; it and everything after it stay
/// unconsumed, and land in the next block at their true offset. Messages
/// this track does not take (other port/channel, a button's, a stale
/// note-on) are consumed and dropped for this track.
///
/// When more events fit the block than `MAX_EVENTS`, note-offs and rescue
/// controllers win the slots and note-ons are dropped first, so every
/// note-on that is played keeps its note-off in the same block.
pub fn events_for_counted(from: &str, channel: u8, msgs: &[Raw], prev: u64, now: u64, n: usize, rate: u32, out: &mut Vec<Timed>) -> usize {
    out.clear();
    if n == 0 || rate == 0 {
        return 0;
    }
    let end = block_end(prev, n, rate);
    // (event, offset) for every message this block takes, in arrival order.
    let mut cand: Vec<(Ev, u32)> = Vec::new();
    let mut consumed = msgs.len();
    for (i, m) in msgs.iter().enumerate() {
        if !accepts(from, channel, m) {
            continue;
        }
        if m.at >= end {
            consumed = i;
            break;
        }
        let ev = m.event();
        if stale(m, &ev, now) {
            continue;
        }
        cand.push((ev, offset(m.at, prev, rate, n)));
    }
    // Pick the survivors: must-keeps first (in order), then the rest in
    // order, until the cap. With no overflow this keeps everything.
    let mut keep = vec![true; cand.len()];
    if cand.len() > MAX_EVENTS {
        keep.iter_mut().for_each(|k| *k = false);
        let mut taken = 0usize;
        for (i, (ev, _)) in cand.iter().enumerate() {
            if taken >= MAX_EVENTS {
                break;
            }
            if must_keep(ev) {
                keep[i] = true;
                taken += 1;
            }
        }
        for (i, (ev, _)) in cand.iter().enumerate() {
            if taken >= MAX_EVENTS {
                break;
            }
            if !must_keep(ev) {
                keep[i] = true;
                taken += 1;
            }
        }
    }
    let mut floor = 0u32;
    for (i, (ev, o)) in cand.into_iter().enumerate() {
        if !keep[i] {
            continue;
        }
        // Never earlier than the one before it, so a note off cannot jump
        // ahead of its note on.
        let o = o.max(floor);
        floor = o;
        out.push(Timed { offset: o, ev });
    }
    consumed
}

// ---------------------------------------------------------------- the bus

/// Messages waiting for the mixer, from every port.
static BUS: Mutex<Vec<Raw>> = Mutex::new(Vec::new());
/// True while any MIDI track exists. With none, messages are not kept.
static ANY: AtomicBool = AtomicBool::new(false);

/// Whether any MIDI track wants messages right now.
pub fn active() -> bool {
    ANY.load(Ordering::Relaxed)
}

/// Shrink a full pending list below `MAX_PENDING`, dropping the oldest
/// note-on first, then the oldest other non-rescue message. Note-offs and
/// rescue controllers go last: a dropped note-on is a missed attack, a
/// dropped note-off is a note that hangs forever.
fn trim_pending(b: &mut Vec<Raw>) {
    while b.len() >= MAX_PENDING {
        let drop = b.iter().position(|m| matches!(m.event(), Ev::NoteOn { .. }))
            .or_else(|| b.iter().position(|m| !must_keep(&m.event())))
            .unwrap_or(0);
        b.remove(drop);
    }
}

/// A message came in on `port`. Called from a port's own thread.
pub fn feed(port: &str, bytes: &[u8], mapped: bool) {
    if !active() {
        return;
    }
    let Some(raw) = Raw::new(port, now_micros(), bytes, mapped) else { return };
    let mut b = BUS.lock().unwrap_or_else(|e| e.into_inner());
    if b.len() >= MAX_PENDING {
        trim_pending(&mut b);
    }
    b.push(raw);
}

/// Move what is waiting into `out`. Never waits: if a port is writing right
/// now, the messages come with the next block.
pub fn drain(out: &mut Vec<Raw>) {
    if let Ok(mut b) = BUS.try_lock() {
        out.append(&mut b);
    }
}

// ---------------------------------------------------------------- the ports

static WANT: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
static OPEN: Mutex<Vec<String>> = Mutex::new(Vec::new());
static START: Once = Once::new();

/// Tell the port thread which ports the MIDI tracks listen to (an empty name
/// is every port). An empty set closes them all.
pub fn want(ports: BTreeSet<String>) {
    let some = !ports.is_empty();
    *WANT.lock().unwrap_or_else(|e| e.into_inner()) = ports;
    ANY.store(some, Ordering::Relaxed);
    if some {
        START.call_once(|| {
            let _ = std::thread::Builder::new().name("midi-tracks".into()).spawn(manager);
        });
    } else {
        BUS.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// The ports this module has open for MIDI tracks right now.
pub fn open_ports() -> Vec<String> {
    OPEN.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The ports to open for what the tracks want. The buttons' port is left out
/// because midi.rs already has it open and passes its messages on; opening it
/// twice can lock the buttons out. For "every port" the light port is left
/// out too: it only carries the lights we send, and they look like notes.
pub fn targets(want: &BTreeSet<String>, names: &[String], cfg: Option<&MidiCfg>) -> BTreeSet<String> {
    let deck = cfg.and_then(|c| midi::pick(names, &c.port));
    let lights = cfg.and_then(|c| midi::pick(names, &midi::feedback_port(c)));
    let mut out = BTreeSet::new();
    for w in want {
        if w.trim().is_empty() {
            out.extend(names.iter().filter(|n| Some(*n) != deck.as_ref() && Some(*n) != lights.as_ref()).cloned());
        } else if let Some(n) = midi::pick(names, w) {
            // The lights port looks like notes here too, named or not.
            if Some(&n) != deck.as_ref() && Some(&n) != lights.as_ref() {
                out.insert(n);
            }
        }
    }
    out
}

fn open_in(name: &str) -> Result<MidiInputConnection<()>, String> {
    let mut m = MidiInput::new("Etcher MIDI tracks").map_err(|e| e.to_string())?;
    m.ignore(Ignore::All);
    let port = m.ports().into_iter().find(|p| m.port_name(p).ok().as_deref() == Some(name)).ok_or("port went away")?;
    let label = name.to_string();
    m.connect(&port, "etcher-track-in", move |_, msg, _| feed(&label, msg, false), ()).map_err(|e| e.to_string())
}

fn manager() {
    let mut open: HashMap<String, MidiInputConnection<()>> = HashMap::new();
    let mut failed: HashMap<String, Instant> = HashMap::new();
    loop {
        let want = WANT.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let wanted = if want.is_empty() {
            BTreeSet::new()
        } else {
            targets(&want, &midi::in_names(), midi::load().as_ref())
        };
        // A port that closed (unplugged, or no track wants it any more)
        // will never deliver its note-offs, so queue the rescue for the
        // instruments that were listening on it.
        let closed: Vec<String> = open.keys().filter(|n| !wanted.contains(*n)).cloned().collect();
        for n in &closed {
            crate::applog::info("midi", format!("MIDI track port {n} closed; sending all-notes-off"));
            queue_all_notes_off(n);
        }
        open.retain(|n, _| wanted.contains(n));
        failed.retain(|n, _| wanted.contains(n));
        for n in &wanted {
            if open.contains_key(n) || failed.get(n).is_some_and(|t| t.elapsed() < Duration::from_secs(10)) {
                continue;
            }
            match open_in(n) {
                Ok(c) => {
                    crate::applog::info("midi", format!("MIDI track listening on {n}"));
                    failed.remove(n);
                    open.insert(n.clone(), c);
                }
                Err(e) => {
                    if !failed.contains_key(n) {
                        crate::applog::warn("midi", format!("MIDI track can't open {n}: {e}"));
                    }
                    failed.insert(n.clone(), Instant::now());
                }
            }
        }
        *OPEN.lock().unwrap_or_else(|e| e.into_inner()) = open.keys().cloned().collect();
        std::thread::sleep(Duration::from_millis(1500));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(port: &str, at: u64, b: [u8; 3]) -> Raw {
        Raw::new(port, at, &b, false).unwrap()
    }

    fn cfg() -> MidiCfg {
        // The Stream Deck: channel 16, note 45 and 46, and a controller 7 on channel 10.
        serde_json::from_str(r#"{"port":"Mackie2Daw","channel":16,"map":[{"note":45},{"note":46},{"cc":7,"channel":10}]}"#).unwrap()
    }

    #[test]
    fn reads_the_messages_a_track_plays() {
        assert_eq!(raw("k", 0, [0x90, 60, 100]).event(), Ev::NoteOn { ch: 0, pitch: 60, vel: 100 });
        // A note on with velocity 0 is a note off.
        assert_eq!(raw("k", 0, [0x93, 60, 0]).event(), Ev::NoteOff { ch: 3, pitch: 60, vel: 0 });
        assert_eq!(raw("k", 0, [0x8F, 61, 40]).event(), Ev::NoteOff { ch: 15, pitch: 61, vel: 40 });
        assert_eq!(raw("k", 0, [0xB0, 64, 127]).event(), Ev::Cc { ch: 0, num: 64, val: 127 });
        // Bend: low 7 bits first, centre is 8192.
        assert_eq!(raw("k", 0, [0xE0, 0, 64]).event(), Ev::Bend { ch: 0, val: 8192 });
        assert_eq!(raw("k", 0, [0xE2, 127, 127]).event(), Ev::Bend { ch: 2, val: 16383 });
        assert_eq!(raw("k", 0, [0x9F, 60, 1]).channel(), 16);
        // Clock, program change, pressure and sysex are not played.
        assert!(Raw::new("k", 0, &[0xF8], false).is_none());
        assert!(Raw::new("k", 0, &[0xC0, 5], false).is_none());
        assert!(Raw::new("k", 0, &[0xD0, 5, 0], false).is_none());
        assert!(Raw::new("k", 0, &[0xF0, 1, 2, 0xF7], false).is_none());
        assert!(Raw::new("k", 0, &[0x90, 60], false).is_none());
    }

    #[test]
    fn events_turn_back_into_midi_bytes() {
        for b in [[0x90u8, 60, 100], [0x81, 61, 30], [0xB2, 1, 90], [0xE5, 13, 99]] {
            assert_eq!(raw("k", 0, b).event().bytes(), b);
        }
        assert_eq!(Ev::Bend { ch: 0, val: 8192 }.bytes(), [0xE0, 0, 64]);
    }

    #[test]
    fn controllers_become_plugin_settings() {
        assert_eq!(Ev::Cc { ch: 0, num: 64, val: 127 }.as_controller(), Some((64, 1.0)));
        assert_eq!(Ev::Cc { ch: 0, num: 1, val: 0 }.as_controller(), Some((1, 0.0)));
        let (n, v) = Ev::Bend { ch: 0, val: 8192 }.as_controller().unwrap();
        assert_eq!(n, 129);
        assert!((v - 0.5).abs() < 0.001);
        assert_eq!(Ev::NoteOn { ch: 0, pitch: 60, vel: 1 }.as_controller(), None);
    }

    #[test]
    fn button_notes_never_reach_a_midi_track() {
        let c = cfg();
        // Note 45 on channel 16 is a button: press, release and the zero-velocity release.
        assert!(is_mapped(&c, &[0x9F, 45, 127]));
        assert!(is_mapped(&c, &[0x9F, 45, 0]));
        assert!(is_mapped(&c, &[0x8F, 46, 64]));
        // The same note on another channel, and notes nothing uses, are music.
        assert!(!is_mapped(&c, &[0x90, 45, 127]));
        assert!(!is_mapped(&c, &[0x9F, 47, 127]));
        // A button on its own channel: controller 7 on channel 10 only.
        assert!(is_mapped(&c, &[0xB9, 7, 3]));
        assert!(!is_mapped(&c, &[0xB0, 7, 3]));
        // Pitch bend is never a button.
        assert!(!is_mapped(&c, &[0xEF, 0, 64]));
        assert!(!is_mapped(&c, &[]));

        // A message the buttons took is dropped by every track, whatever it listens to.
        let mut button = raw("Mackie2Daw", 10, [0x9F, 45, 127]);
        button.mapped = is_mapped(&c, &[0x9F, 45, 127]);
        assert!(!accepts("", 0, &button));
        assert!(!accepts("Mackie2Daw", 16, &button));
        let mut out = Vec::new();
        events_for("", 0, &[button, raw("Mackie2Daw", 20, [0x90, 60, 90])], 0, 100, 480, 48_000, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].ev, Ev::NoteOn { ch: 0, pitch: 60, vel: 90 });
    }

    #[test]
    fn a_track_keeps_only_its_channel() {
        let ch3 = raw("k", 0, [0x92, 60, 90]);
        let ch4 = raw("k", 0, [0x93, 60, 90]);
        assert!(accepts("", 0, &ch3) && accepts("", 0, &ch4));
        assert!(accepts("", 3, &ch3));
        assert!(!accepts("", 3, &ch4));
        assert!(!accepts("", 16, &ch3));
        assert!(accepts("", 16, &raw("k", 0, [0x9F, 60, 90])));
    }

    #[test]
    fn a_track_keeps_only_its_port() {
        let keys = raw("Arturia KeyStep", 0, [0x90, 60, 90]);
        let pads = raw("Launchpad Mini", 0, [0x90, 60, 90]);
        assert!(accepts("", 0, &keys) && accepts("", 0, &pads));
        assert!(accepts("Arturia KeyStep", 0, &keys));
        assert!(!accepts("Arturia KeyStep", 0, &pads));
        // Case and a part of the name work the way midi.json's port does.
        assert!(accepts("arturia keystep", 0, &keys));
        assert!(accepts("keystep", 0, &keys));
        assert!(!accepts("keystep", 0, &pads));
        assert!(accepts("  ", 0, &pads));
        // Port and channel together.
        assert!(accepts("Launchpad Mini", 1, &pads));
        assert!(!accepts("Launchpad Mini", 2, &pads));
    }

    #[test]
    fn rescue_controllers_reach_instruments() {
        // All Sound Off, Reset All Controllers and All Notes Off are how a
        // hung note is unstuck, so they are played; the other channel mode
        // controllers are settings and stay held back.
        assert!(accepts("", 0, &raw("k", 0, [0xB0, 120, 0])));
        assert!(accepts("", 0, &raw("k", 0, [0xB0, 121, 0])));
        assert!(accepts("", 0, &raw("k", 0, [0xB0, 123, 0])));
        assert!(!accepts("", 0, &raw("k", 0, [0xB0, 122, 0])));
        assert!(!accepts("", 0, &raw("k", 0, [0xB0, 124, 0])));
        assert!(!accepts("", 0, &raw("k", 0, [0xB0, 127, 0])));
        // Sustain and mod wheel are played as before.
        assert!(accepts("", 0, &raw("k", 0, [0xB0, 64, 127])));
        assert!(accepts("", 0, &raw("k", 0, [0xB0, 1, 50])));
    }

    #[test]
    fn events_land_where_they_arrived_in_the_block() {
        // 480 frames at 48 kHz is 10 ms. A message 2.5 ms after the block began
        // sits 120 frames in.
        assert_eq!(offset(1_000_000 + 2_500, 1_000_000, 48_000, 480), 120);
        assert_eq!(offset(1_000_000, 1_000_000, 48_000, 480), 0);
        // Late messages land on the last frame, early ones on the first.
        assert_eq!(offset(1_050_000, 1_000_000, 48_000, 480), 479);
        assert_eq!(offset(900_000, 1_000_000, 48_000, 480), 0);
        assert_eq!(offset(5, 0, 48_000, 0), 0);

        let msgs = [raw("k", 1_001_000, [0x90, 60, 100]), raw("k", 1_004_000, [0x80, 60, 0]), raw("k", 1_004_100, [0x90, 64, 80])];
        let mut out = Vec::new();
        events_for("", 0, &msgs, 1_000_000, 1_010_000, 480, 48_000, &mut out);
        let at: Vec<u32> = out.iter().map(|t| t.offset).collect();
        assert_eq!(at, vec![48, 192, 196]);
        assert_eq!(out[1].ev, Ev::NoteOff { ch: 0, pitch: 60, vel: 0 });
    }

    #[test]
    fn events_stay_in_order() {
        // Two messages in the same microsecond keep their order, and a message
        // stamped a hair before the one ahead of it never jumps in front.
        let msgs = [raw("k", 2_000, [0x90, 60, 100]), raw("k", 1_999, [0x80, 60, 0]), raw("k", 2_000, [0x90, 62, 100])];
        let mut out = Vec::new();
        events_for("", 0, &msgs, 0, 5_000, 480, 48_000, &mut out);
        assert_eq!(out.len(), 3);
        assert!(out.windows(2).all(|w| w[0].offset <= w[1].offset));
        assert!(matches!(out[0].ev, Ev::NoteOn { pitch: 60, .. }));
        assert!(matches!(out[1].ev, Ev::NoteOff { pitch: 60, .. }));
    }

    #[test]
    fn leftover_messages_are_dropped() {
        let old = raw("k", 100, [0x90, 60, 100]);
        let new = raw("k", 2_999_000, [0x90, 62, 100]);
        let mut out = Vec::new();
        events_for("", 0, &[old, new], 2_990_000, 3_000_000, 480, 48_000, &mut out);
        assert_eq!(out.len(), 1);
        assert!(matches!(out[0].ev, Ev::NoteOn { pitch: 62, .. }));
    }

    #[test]
    fn one_block_never_gets_too_many_events() {
        let msgs: Vec<Raw> = (0..MAX_EVENTS + 50).map(|i| raw("k", 10, [0x90, (i % 100) as u8, 90])).collect();
        let mut out = Vec::new();
        events_for("", 0, &msgs, 0, 20, 480, 48_000, &mut out);
        assert_eq!(out.len(), MAX_EVENTS);
    }

    #[test]
    fn the_buttons_port_is_not_opened_twice() {
        let names: Vec<String> = ["Mackie2Daw", "Daw2Mackie", "Arturia KeyStep", "Launchpad Mini"].map(String::from).to_vec();
        let c = cfg();
        let set = |v: &[&str]| -> BTreeSet<String> { v.iter().map(|s| s.to_string()).collect() };
        // Every port: neither the buttons' port nor the light port.
        assert_eq!(targets(&set(&[""]), &names, Some(&c)), set(&["Arturia KeyStep", "Launchpad Mini"]));
        // Named ports. The buttons' port is fed by midi.rs, so it is not opened.
        assert_eq!(targets(&set(&["Launchpad Mini"]), &names, Some(&c)), set(&["Launchpad Mini"]));
        assert_eq!(targets(&set(&["Mackie2Daw"]), &names, Some(&c)), set(&[]));
        assert_eq!(targets(&set(&["keystep", "Launchpad Mini"]), &names, Some(&c)), set(&["Arturia KeyStep", "Launchpad Mini"]));
        // A port that is not plugged in opens nothing.
        assert_eq!(targets(&set(&["Gone"]), &names, Some(&c)), set(&[]));
        // With no midi.json every port is open to MIDI tracks.
        assert_eq!(targets(&set(&[""]), &names, None).len(), 4);
        // The lights port by name is not opened either: our own light bytes
        // would come back as notes.
        assert_eq!(targets(&set(&["Daw2Mackie"]), &names, Some(&c)), set(&[]));
    }

    #[test]
    fn all_notes_off_covers_every_channel() {
        let evs = all_notes_off_events();
        assert_eq!(evs.len(), 32);
        for ch in 0..16u8 {
            assert_eq!(evs[ch as usize * 2].ev, Ev::Cc { ch, num: 120, val: 0 });
            assert_eq!(evs[ch as usize * 2 + 1].ev, Ev::Cc { ch, num: 123, val: 0 });
            assert_eq!(evs[ch as usize * 2].offset, 0);
        }
        // As raw bus messages for one port: a track on that port, on any
        // channel filter, takes its channel's pair.
        let raws = rescue_raws("Keys", 12_345);
        assert_eq!(raws.len(), 32);
        assert!(raws.iter().all(|r| r.port == "Keys" && r.at == 12_345));
        assert!(raws.iter().all(|r| accepts("Keys", 0, r)));
        assert_eq!(raws.iter().filter(|r| accepts("Keys", 3, r)).count(), 2);
        assert!(raws.iter().all(|r| matches!(r.event().bytes()[1], 120 | 123)));
    }

    #[test]
    fn overflow_keeps_every_note_off_and_rescue() {
        // 400 note-ons and their 400 note-offs in one block: over the cap,
        // so some note-ons go — but no note-off may go with them.
        let mut msgs: Vec<Raw> = Vec::new();
        for i in 0..400u64 {
            msgs.push(raw("k", 1_000_000 + i * 10, [0x90, (i % 128) as u8, 90]));
        }
        for i in 0..400u64 {
            msgs.push(raw("k", 1_004_000 + i * 10, [0x80, (i % 128) as u8, 0]));
        }
        let mut out = Vec::new();
        let used = events_for_counted("", 0, &msgs, 1_000_000, 1_009_999, 480, 48_000, &mut out);
        assert_eq!(used, msgs.len());
        assert_eq!(out.len(), MAX_EVENTS);
        assert_eq!(out.iter().filter(|t| matches!(t.ev, Ev::NoteOff { .. })).count(), 400);
        // Every note-on that survived still has its note-off in the block.
        for t in &out {
            if let Ev::NoteOn { pitch, .. } = t.ev {
                assert!(out.iter().any(|o| matches!(o.ev, Ev::NoteOff { pitch: p, .. } if p == pitch)), "note {pitch} kept its off");
            }
        }
    }

    #[test]
    fn a_full_bus_drops_note_ons_before_note_offs() {
        let mut b: Vec<Raw> = Vec::new();
        for i in 0..MAX_PENDING / 2 {
            b.push(raw("k", i as u64, [0x90, (i % 128) as u8, 90]));
        }
        for i in 0..MAX_PENDING / 2 {
            b.push(raw("k", 10_000 + i as u64, [0x80, (i % 128) as u8, 0]));
        }
        assert_eq!(b.len(), MAX_PENDING);
        trim_pending(&mut b);
        assert_eq!(b.len(), MAX_PENDING - 1);
        assert_eq!(b.iter().filter(|m| matches!(m.event(), Ev::NoteOff { .. })).count(), MAX_PENDING / 2);
    }

    #[test]
    fn late_note_offs_and_rescues_are_not_stale() {
        // A stall can make a message arrive in an old batch: its note-on is
        // dropped as stray, but the note-off (and a rescue) still goes out,
        // or the note that is already sounding hangs.
        let msgs = [raw("k", 100, [0x90, 60, 100]), raw("k", 200, [0x80, 60, 0]), raw("k", 300, [0xB0, 123, 0])];
        let mut out = Vec::new();
        events_for("", 0, &msgs, 2_990_000, 3_000_000, 480, 48_000, &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].ev, Ev::NoteOff { ch: 0, pitch: 60, vel: 0 });
        assert_eq!(out[1].ev, Ev::Cc { ch: 0, num: 123, val: 0 });
    }

    #[test]
    fn events_past_the_block_end_carry_to_the_next_block() {
        // 480 frames at 48 kHz is a 10 ms block.
        assert_eq!(block_end(1_000_000, 480, 48_000), 1_010_000);
        let msgs = [
            raw("k", 1_005_000, [0x90, 60, 100]),
            raw("k", 1_015_000, [0x90, 62, 100]),
            raw("k", 1_016_000, [0x80, 62, 0]),
        ];
        let mut out = Vec::new();
        let used = events_for_counted("", 0, &msgs, 1_000_000, 1_017_000, 480, 48_000, &mut out);
        // Only the first message belongs to this block; the rest carry.
        assert_eq!(used, 1);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].offset, 240);
        // Next block, its start advanced by one block: the carried messages
        // land at their true offsets, not clamped to the last frame.
        let prev2 = block_end(1_000_000, 480, 48_000);
        let used2 = events_for_counted("", 0, &msgs[used..], prev2, 1_020_000, 480, 48_000, &mut out);
        assert_eq!(used2, 2);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].offset, 240);
        assert_eq!(out[1].offset, 288);
        assert_eq!(out[1].ev, Ev::NoteOff { ch: 0, pitch: 62, vel: 0 });
    }
}
