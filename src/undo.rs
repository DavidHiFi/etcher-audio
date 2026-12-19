//! Undo and redo for the mixer and the effects, like Live's Ctrl+Z and Ctrl+Y.
//!
//! Every change keeps the state from just before it. One user action is one
//! step however many posts it takes: serve wraps a multi-post action in
//! `begin_group` / `commit_group` (or records both files at once with
//! `both_changed`), and one drag carries a single gesture key from
//! pointerdown to pointerup, so a pause mid-drag cannot split it and a
//! different field cannot merge into it. Plain posts with no gesture key
//! still share a step when they name the same thing within `JOIN`, as
//! before; there is no longer any merging by wall-clock closeness between
//! the mixer and effects halves of an action.

use crate::fx::FxFile;
use crate::session::Session;
use std::time::{Duration, Instant};

/// How many steps back are kept when no setting says otherwise (the
/// undo_depth setting's default; settings.rs clamps the same 1-500 range).
pub const KEEP: usize = 100;
/// Total size of both stacks kept, in bytes: a step holds whole copies of
/// the session and effects files, plugin states included, so the step cap
/// alone can still hold a lot. The newest step on each stack is always
/// kept, even when it alone is bigger than this.
pub const KEEP_BYTES: usize = 64 * 1024 * 1024;
/// Plain (non-gesture) changes to the same thing closer together than
/// this are one step.
const JOIN: Duration = Duration::from_millis(600);

/// The state from before one step. Only the side that changed is kept.
#[derive(Clone, Debug)]
pub struct Step {
    pub session: Option<Session>,
    pub fx: Option<FxFile>,
    /// What changed, in the owner's words: a track, return or chain name,
    /// or a count ("3 tracks") when one step touched several.
    pub label: String,
    at: Instant,
    /// False once undo or redo moved it, so later edits start a new step.
    join: bool,
    /// The gesture (target and field) this step belongs to, when the
    /// client sent one. Plain steps have none and never merge with these.
    key: Option<String>,
    /// Size of the kept state in bytes (the JSON the app would save),
    /// counted when the step is made so trimming never has to recount.
    bytes: usize,
}

/// Bytes one kept state takes, label included.
fn estimate(session: Option<&Session>, fx: Option<&FxFile>, label: &str) -> usize {
    let mut n = label.len();
    if let Some(s) = session {
        n += serde_json::to_vec(s).map(|v| v.len()).unwrap_or(0);
    }
    if let Some(f) = fx {
        n += serde_json::to_vec(f).map(|v| v.len()).unwrap_or(0);
    }
    n
}

impl Step {
    pub fn new(session: Option<Session>, fx: Option<FxFile>, label: String) -> Self {
        Step::measured(session, fx, label, false, None)
    }

    fn measured(session: Option<Session>, fx: Option<FxFile>, label: String, join: bool, key: Option<String>) -> Self {
        let bytes = estimate(session.as_ref(), fx.as_ref(), &label);
        Step { session, fx, label, at: Instant::now(), join, key, bytes }
    }

    /// Size of the kept state in bytes.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    fn remeasure(&mut self) {
        self.bytes = estimate(self.session.as_ref(), self.fx.as_ref(), &self.label);
    }
}

pub struct History {
    back: Vec<Step>,
    fwd: Vec<Step>,
    /// Steps back kept: the undo_depth setting, or KEEP before it is set.
    keep: usize,
    /// Byte budget for both stacks together, or KEEP_BYTES.
    keep_bytes: usize,
    /// Goes up on every change to either stack. Undo captures it after
    /// taking its step and refuses to finish on a stale value, so an edit
    /// landing mid-undo cannot be silently folded into the wrong step.
    rev: u64,
    /// Open group depth (see begin_group); records merge into `pending`
    /// while this is above zero, however late they arrive.
    group_depth: usize,
    /// The grouped action so far: the state from before its first half.
    pending: Option<Step>,
    /// Distinct names the grouped halves touched, for the step's label.
    pending_labels: Vec<String>,
    /// Gesture key of the drag in flight, until end_gesture seals it.
    gesture: Option<String>,
}

impl Default for History {
    fn default() -> Self {
        History { back: Vec::new(), fwd: Vec::new(), keep: KEEP, keep_bytes: KEEP_BYTES, rev: 0, group_depth: 0, pending: None, pending_labels: Vec::new(), gesture: None }
    }
}

impl History {
    /// Start with a step budget other than the default (serve.rs passes the
    /// saved undo_depth setting when it builds the one History the app holds).
    pub fn with_depth(n: usize) -> Self {
        let mut h = History::default();
        h.set_depth(n);
        h
    }

    /// Start with both budgets at once. A byte budget of 0 means the default.
    pub fn with_limits(steps: usize, bytes: usize) -> Self {
        let mut h = History::default();
        h.keep = steps.clamp(1, 500);
        h.keep_bytes = if bytes == 0 { KEEP_BYTES } else { bytes };
        h
    }

    /// Keep at most this many steps back, dropping the oldest excess now.
    /// The range matches the undo_depth clamp in settings.rs.
    pub fn set_depth(&mut self, n: usize) {
        self.keep = n.clamp(1, 500);
        self.rev += 1;
        self.trim();
    }

    /// Keep at most this many bytes across both stacks, dropping the
    /// oldest steps now. 0 restores the default budget.
    pub fn set_byte_budget(&mut self, bytes: usize) {
        self.keep_bytes = if bytes == 0 { KEEP_BYTES } else { bytes };
        self.rev += 1;
        self.trim();
    }

    fn total_bytes(&self) -> usize {
        self.back.iter().chain(self.fwd.iter()).map(|s| s.bytes).sum()
    }

    /// Bytes held by both stacks together.
    pub fn bytes(&self) -> usize {
        self.total_bytes()
    }

    fn trim(&mut self) {
        while self.back.len() > self.keep {
            self.back.remove(0);
        }
        while self.fwd.len() > self.keep {
            self.fwd.remove(0);
        }
        // Over the byte budget: drop the oldest step first, forward
        // steps once the back stack is down to its newest one. A single
        // newest step is kept even when it alone is over budget, or
        // undo would silently have nothing to give back.
        while self.total_bytes() > self.keep_bytes {
            if self.back.len() > 1 {
                self.back.remove(0);
            } else if self.fwd.len() > 1 {
                self.fwd.remove(0);
            } else {
                break;
            }
        }
    }

    /// A mixer change happened; `old` is the session before it.
    pub fn session_changed(&mut self, old: &Session, new: &Session) {
        self.record_key(session_label(old, new), Some(old), None, None, false);
    }

    /// An effects change happened; `old` is the file before it.
    pub fn fx_changed(&mut self, old: &FxFile, new: &FxFile) {
        self.record_key(fx_label(old, new), None, Some(old), None, false);
    }

    /// A mixer change that is part of one drag: `gesture` names the target,
    /// the field and this one drag (say "track:t1:volume:7", a fresh suffix
    /// per pointerdown). Every move of that drag carries the same key and
    /// shares one step, however long any pause between moves, until
    /// end_gesture seals it; the next drag of the same strip carries a
    /// different key and is its own step. An empty key is a plain change.
    pub fn session_changed_gesture(&mut self, old: &Session, new: &Session, gesture: &str) {
        self.record_key(session_label(old, new), Some(old), None, key_of(gesture), false);
    }

    /// An effects change that is part of one drag; see
    /// session_changed_gesture.
    pub fn fx_changed_gesture(&mut self, old: &FxFile, new: &FxFile, gesture: &str) {
        self.record_key(fx_label(old, new), None, Some(old), key_of(gesture), false);
    }

    /// The drag is over: its step is sealed, so the next move of the same
    /// strip or chain starts a new step even if it comes at once. Safe to
    /// call when no drag is open.
    pub fn end_gesture(&mut self) {
        self.gesture = None;
        if self.group_depth > 0 {
            // Inside a group the pending step is not on the back stack
            // yet; sealing must not touch the step before the group.
            return;
        }
        if let Some(last) = self.back.last_mut() {
            if last.key.is_some() {
                last.join = false;
            }
        }
    }

    /// The gesture key in flight, if a drag is open.
    pub fn gesture(&self) -> Option<&str> {
        self.gesture.as_deref()
    }

    /// One action changed both files (opening a set, applying a preset,
    /// renaming a chain and its routes): record both halves as a single
    /// sealed step, with no timing involved. Each `old` is the state from
    /// before the whole action.
    pub fn both_changed(&mut self, old_session: &Session, new_session: &Session, old_fx: &FxFile, new_fx: &FxFile) {
        // A side that did not change keeps no snapshot, and an action that
        // changed nothing records no step (and leaves redo alone).
        let session = if old_session != new_session { Some(old_session) } else { None };
        let fx = if old_fx != new_fx { Some(old_fx) } else { None };
        if session.is_none() && fx.is_none() {
            return;
        }
        let label = {
            let s = session_label(old_session, new_session);
            if s == "the mixer" { fx_label(old_fx, new_fx) } else { s }
        };
        self.record_key(label, session, fx, None, true);
    }

    /// Open a group: every change recorded until commit_group is one step,
    /// however many posts it takes and however late they land. Groups
    /// nest; only the outermost commit pushes the step. This is how a
    /// server action that must loop edits (every strip that named a
    /// renamed chain) or that touches both files through separate posts
    /// stays one Ctrl+Z instead of one step per post.
    pub fn begin_group(&mut self) {
        self.group_depth += 1;
    }

    /// Close the outermost group and push everything recorded inside it
    /// as one sealed step. Safe to call with no group open.
    pub fn commit_group(&mut self) {
        if self.group_depth == 0 {
            return;
        }
        self.group_depth -= 1;
        if self.group_depth > 0 {
            return;
        }
        if let Some(mut p) = self.pending.take() {
            p.label = group_label(&self.pending_labels, p.session.is_some(), p.fx.is_some(), &p.label);
            p.join = false;
            p.key = None;
            p.at = Instant::now();
            p.remeasure();
            self.back.push(p);
            self.rev += 1;
            self.trim();
        }
        self.pending_labels.clear();
        self.gesture = None;
    }

    /// Drop everything recorded in the open group without a step. For an
    /// action serve has already rolled back itself, so history must not
    /// keep its halves.
    pub fn cancel_group(&mut self) {
        self.group_depth = 0;
        self.pending = None;
        self.pending_labels.clear();
        self.gesture = None;
    }

    /// Whether records are currently merging into an open group.
    pub fn in_group(&self) -> bool {
        self.group_depth > 0
    }

    fn record_key(&mut self, label: String, session: Option<&Session>, fx: Option<&FxFile>, key: Option<String>, seal: bool) {
        self.fwd.clear();
        self.rev += 1;
        if self.group_depth > 0 {
            // Inside a group the first half's state is the state from
            // before the whole action, so later halves only fill the
            // side they carry; timing and labels never split the step.
            if !self.pending_labels.contains(&label) {
                self.pending_labels.push(label.clone());
            }
            if self.pending.is_none() {
                self.pending = Some(Step { session: None, fx: None, label: label.clone(), at: Instant::now(), join: true, key: None, bytes: 0 });
            }
            let p = self.pending.as_mut().unwrap();
            let mut grew = false;
            if p.session.is_none() {
                if let Some(s) = session {
                    p.session = Some(s.clone());
                    grew = true;
                }
            }
            if p.fx.is_none() {
                if let Some(f) = fx {
                    p.fx = Some(f.clone());
                    grew = true;
                }
            }
            if grew {
                p.remeasure();
            }
            p.at = Instant::now();
            return;
        }
        if let Some(k) = &key {
            self.gesture = Some(k.clone());
            // Same drag again: the step already holds the state from
            // before the drag, so only the clock moves on. The pause
            // since the last move does not matter; end_gesture (or a
            // different key) is what ends a drag.
            let same = match self.back.last() {
                Some(last) => last.join && last.key.as_deref() == Some(k.as_str()) && if session.is_some() { last.session.is_some() } else { last.fx.is_some() },
                None => false,
            };
            if same {
                self.back.last_mut().unwrap().at = Instant::now();
                return;
            }
            self.back.push(Step::measured(session.cloned(), fx.cloned(), label, true, key));
            self.trim();
            return;
        }
        self.gesture = None;
        if seal {
            // both_changed: one sealed step, never merged by label or time,
            // even when only one of its files actually changed.
            self.back.push(Step::measured(session.cloned(), fx.cloned(), label, false, None));
            self.trim();
            return;
        }
        if let Some(last) = self.back.last_mut() {
            let gap = last.at.elapsed();
            let empty = if session.is_some() { last.session.is_none() } else { last.fx.is_none() };
            // Same strip again during a drag that sent no gesture key:
            // the step already holds the state from before the drag, so
            // only the clock moves on. Gesture steps never swallow plain
            // changes, nor the other way round.
            let same = last.join && last.key.is_none() && gap < JOIN && last.label == label && !empty;
            if same {
                last.at = Instant::now();
                return;
            }
        }
        self.back.push(Step::measured(session.cloned(), fx.cloned(), label, true, None));
        self.trim();
    }

    pub fn take_undo(&mut self) -> Option<Step> {
        let s = self.back.pop();
        if s.is_some() {
            self.rev += 1;
            self.gesture = None;
        }
        s
    }

    pub fn take_redo(&mut self) -> Option<Step> {
        let s = self.fwd.pop();
        if s.is_some() {
            self.rev += 1;
            self.gesture = None;
        }
        s
    }

    /// After an undo: the state it replaced, for redo.
    pub fn push_redo(&mut self, s: Step) {
        self.fwd.push(Step { join: false, key: None, ..s });
        self.rev += 1;
        self.trim();
    }

    /// After a redo: the state it replaced, for undo again. Keeps the redo list.
    pub fn push_undo(&mut self, s: Step) {
        self.back.push(Step { join: false, key: None, ..s });
        self.rev += 1;
        self.trim();
    }

    /// push_redo that refuses when `rev` is stale (an edit landed while
    /// the step was being applied, outside the history lock). Returns the
    /// step unchanged so the caller can put the original step back and
    /// report the clash instead of folding the finish into the wrong
    /// step. `rev` is revision() captured right after taking the step.
    pub fn push_redo_checked(&mut self, s: Step, rev: u64) -> Option<Step> {
        if self.rev != rev {
            return Some(s);
        }
        self.push_redo(s);
        None
    }

    /// push_undo with the same stale check; see push_redo_checked.
    pub fn push_undo_checked(&mut self, s: Step, rev: u64) -> Option<Step> {
        if self.rev != rev {
            return Some(s);
        }
        self.push_undo(s);
        None
    }

    /// The stack counter: capture it after taking a step, pass it to the
    /// checked pushes to finish that undo or redo.
    pub fn revision(&self) -> u64 {
        self.rev
    }

    /// Put a step back where it came from when applying it failed.
    pub fn put_back(&mut self, s: Step, redo: bool) {
        if redo {
            self.fwd.push(Step { key: None, ..s });
        } else {
            self.back.push(Step { join: false, key: None, ..s });
        }
        self.rev += 1;
        self.trim();
    }

    pub fn counts(&self) -> (usize, usize) {
        (self.back.len(), self.fwd.len())
    }

    /// What each step changed, nearest first: the undo list, then the redo list.
    pub fn labels(&self) -> (Vec<String>, Vec<String>) {
        (self.back.iter().rev().map(|s| s.label.clone()).collect(), self.fwd.iter().rev().map(|s| s.label.clone()).collect())
    }
}

/// An empty gesture key means no gesture.
fn key_of(gesture: &str) -> Option<String> {
    if gesture.is_empty() { None } else { Some(gesture.to_string()) }
}

/// The label for a grouped step: the one name it touched, or a count of
/// the names when it touched several.
fn group_label(labels: &[String], has_session: bool, has_fx: bool, fallback: &str) -> String {
    if labels.is_empty() {
        return fallback.into();
    }
    if labels.len() == 1 {
        return labels[0].clone();
    }
    if has_session && !has_fx {
        format!("{} tracks", labels.len())
    } else if has_fx && !has_session {
        format!("{} chains", labels.len())
    } else {
        format!("{} changes", labels.len())
    }
}

/// The strips that differ, by name: one name, a count, "track order", or
/// nothing (empty) when no strip differs.
fn session_label(a: &Session, b: &Session) -> String {
    let mut changed: Vec<String> = Vec::new();
    let n = a.tracks.len().max(b.tracks.len());
    for i in 0..n {
        match (a.tracks.get(i), b.tracks.get(i)) {
            (Some(x), Some(y)) if x == y => continue,
            (Some(x), Some(y)) if x.id == y.id => changed.push(y.name.clone()),
            (Some(x), _) if !b.tracks.iter().any(|t| t.id == x.id) => changed.push(x.name.clone()),
            (_, Some(y)) if !a.tracks.iter().any(|t| t.id == y.id) => changed.push(y.name.clone()),
            _ => return "track order".into(),
        }
    }
    if changed.len() == 1 {
        return changed[0].clone();
    }
    if changed.len() > 1 {
        return format!("{} tracks", changed.len());
    }
    let mut changed: Vec<String> = Vec::new();
    let n = a.returns.len().max(b.returns.len());
    for i in 0..n {
        match (a.returns.get(i), b.returns.get(i)) {
            (Some(x), Some(y)) if x == y => continue,
            (_, Some(y)) => changed.push(y.name.clone()),
            (Some(x), None) => changed.push(x.name.clone()),
            _ => {}
        }
    }
    if changed.len() == 1 {
        return changed[0].clone();
    }
    if changed.len() > 1 {
        return format!("{} returns", changed.len());
    }
    if a.master != b.master {
        return "Main".into();
    }
    if a.groups != b.groups {
        return "groups".into();
    }
    if a.scenes != b.scenes {
        return "scenes".into();
    }
    if a.routing != b.routing {
        return "routing".into();
    }
    "the mixer".into()
}

/// The chains that differ, by name: one name or a count, or "the effects".
fn fx_label(a: &FxFile, b: &FxFile) -> String {
    let mut changed: Vec<String> = Vec::new();
    let n = a.chains.len().max(b.chains.len());
    for i in 0..n {
        match (a.chains.get(i), b.chains.get(i)) {
            (Some(x), Some(y)) if x == y => continue,
            (_, Some(y)) => changed.push(y.name.clone()),
            (Some(x), None) => changed.push(x.name.clone()),
            _ => {}
        }
    }
    if changed.len() == 1 {
        return changed[0].clone();
    }
    if changed.len() > 1 {
        return format!("{} chains", changed.len());
    }
    if a.presets != b.presets || a.active != b.active {
        return "presets".into();
    }
    "the effects".into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Track;

    fn sess(vol: f32) -> Session {
        let mut s = Session::default();
        let mut t: Track = serde_json::from_value(serde_json::json!({"id": "t1", "name": "Mic"})).unwrap();
        t.volume = vol;
        s.tracks.push(t);
        s
    }

    fn sess2(v1: f32, v2: f32) -> Session {
        let mut s = sess(v1);
        let mut t: Track = serde_json::from_value(serde_json::json!({"id": "t2", "name": "Bass"})).unwrap();
        t.volume = v2;
        s.tracks.push(t);
        s
    }

    fn chain(name: &str) -> crate::fx::ChainCfg {
        let mut c = crate::fx::ChainCfg::default();
        c.name = name.into();
        c
    }

    #[test]
    fn a_drag_on_one_strip_is_one_step() {
        let mut h = History::default();
        let (a, b, c) = (sess(1.0), sess(0.8), sess(0.5));
        h.session_changed(&a, &b);
        h.session_changed(&b, &c);
        assert_eq!(h.counts(), (1, 0));
        let s = h.take_undo().unwrap();
        assert_eq!(s.session.unwrap(), a);
        assert_eq!(s.label, "Mic");
    }

    #[test]
    fn history_lists_nearest_step_first() {
        let mut h = History::default();
        h.push_undo(Step::new(Some(sess(1.0)), None, "Mic".into()));
        h.push_undo(Step::new(Some(sess(0.5)), None, "Bass".into()));
        h.push_redo(Step::new(Some(sess(0.2)), None, "Keys".into()));
        h.push_redo(Step::new(Some(sess(0.1)), None, "Drums".into()));
        let (back, ahead) = h.labels();
        assert_eq!(back, ["Bass", "Mic"]);
        assert_eq!(ahead, ["Drums", "Keys"]);
    }

    #[test]
    fn a_new_edit_clears_redo() {
        let mut h = History::default();
        h.session_changed(&sess(1.0), &sess(0.5));
        let s = h.take_undo().unwrap();
        h.push_redo(Step::new(Some(sess(0.5)), None, s.label));
        assert_eq!(h.counts(), (0, 1));
        h.session_changed(&sess(1.0), &sess(0.2));
        assert_eq!(h.counts(), (1, 0));
    }

    #[test]
    fn mixer_and_effects_record_both_at_once_as_one_step() {
        let mut h = History::default();
        let (s0, s1) = (sess(1.0), sess(0.5));
        let (f0, mut f1) = (FxFile::default(), FxFile::default());
        f1.active = "A".into();
        h.both_changed(&s0, &s1, &f0, &f1);
        assert_eq!(h.counts(), (1, 0));
        // The paired step is sealed: the next same-strip edit is its own
        // step, not folded into the pair by label or timing.
        h.session_changed(&s1, &sess(0.25));
        assert_eq!(h.counts(), (2, 0));
        let s = h.take_undo().unwrap();
        assert_eq!(s.label, "Mic");
        let s = h.take_undo().unwrap();
        assert_eq!(s.session.unwrap(), s0, "undo restores the session from before the whole action");
        assert_eq!(s.fx.unwrap(), f0, "and the effects from before it too");
    }

    #[test]
    fn both_changed_with_nothing_changed_records_nothing() {
        let mut h = History::default();
        h.session_changed(&sess(1.0), &sess(0.5));
        let s = h.take_undo().unwrap();
        h.push_redo(Step::new(s.session, None, s.label));
        assert_eq!(h.counts(), (0, 1));
        // Neither file changed: no step, and redo is left alone.
        h.both_changed(&sess(1.0), &sess(1.0), &FxFile::default(), &FxFile::default());
        assert_eq!(h.counts(), (0, 1));
        // Only one file changed: that side alone is kept, sealed against
        // the next same-strip edit.
        let (f0, mut f1) = (FxFile::default(), FxFile::default());
        f1.active = "A".into();
        h.both_changed(&sess(1.0), &sess(1.0), &f0, &f1);
        assert_eq!(h.counts(), (1, 0));
        let s = h.take_undo().unwrap();
        assert!(s.session.is_none() && s.fx.is_some());
    }

    #[test]
    fn grouped_halves_are_one_step_however_late_the_second_lands() {
        let mut h = History::default();
        let (s0, s1) = (sess(1.0), sess(0.5));
        let (f0, mut f1) = (FxFile::default(), FxFile::default());
        f1.active = "A".into();
        h.begin_group();
        assert!(h.in_group());
        h.session_changed(&s0, &s1);
        // Longer than the old 150 ms pairing window: the fx half arriving
        // late must still land in the same step, not a half-step of its own.
        std::thread::sleep(Duration::from_millis(200));
        h.fx_changed(&f0, &f1);
        h.commit_group();
        assert!(!h.in_group());
        assert_eq!(h.counts(), (1, 0));
        let s = h.take_undo().unwrap();
        assert_eq!(s.session.unwrap(), s0);
        assert_eq!(s.fx.unwrap(), f0);
    }

    #[test]
    fn a_group_of_strip_edits_is_one_step_named_by_count() {
        // The multi-select case: one gesture loops a change over several
        // strips (different labels each), grouped server-side.
        let mut h = History::default();
        let (a, b, c) = (sess2(1.0, 1.0), sess2(0.5, 1.0), sess2(0.5, 0.25));
        h.begin_group();
        h.session_changed(&a, &b);
        h.session_changed(&b, &c);
        h.commit_group();
        assert_eq!(h.counts(), (1, 0));
        let s = h.take_undo().unwrap();
        assert_eq!(s.session.as_ref().unwrap(), &a, "one undo puts every strip back");
        assert_eq!(s.label, "2 tracks");
        // And the committed group is sealed against the next edit.
        h.push_undo(Step::new(s.session.clone(), None, s.label.clone()));
        h.session_changed(&sess2(0.5, 0.25), &sess2(0.1, 0.25));
        assert_eq!(h.counts(), (2, 0));
    }

    #[test]
    fn cancelling_a_group_drops_it_without_a_step() {
        let mut h = History::default();
        h.begin_group();
        h.session_changed(&sess(1.0), &sess(0.5));
        h.cancel_group();
        assert_eq!(h.counts(), (0, 0));
        assert!(!h.in_group());
        h.session_changed(&sess(1.0), &sess(0.5));
        assert_eq!(h.counts(), (1, 0));
    }

    #[test]
    fn one_edit_touching_two_tracks_is_one_step_named_for_both() {
        let mut h = History::default();
        h.session_changed(&sess2(1.0, 1.0), &sess2(0.5, 0.25));
        assert_eq!(h.counts(), (1, 0));
        assert_eq!(h.labels().0, ["2 tracks"]);
    }

    #[test]
    fn one_fx_edit_touching_two_chains_is_named_for_both() {
        let mut h = History::default();
        let f0 = FxFile { chains: vec![chain("Bass"), chain("Keys")], ..Default::default() };
        let mut f1 = f0.clone();
        f1.chains[0].name = "Bass 2".into();
        f1.chains[1].name = "Keys 2".into();
        h.fx_changed(&f0, &f1);
        assert_eq!(h.counts(), (1, 0));
        assert_eq!(h.labels().0, ["2 chains"]);
    }

    #[test]
    fn a_slow_gesture_is_one_step_and_a_new_gesture_is_not_merged() {
        let mut h = History::default();
        let (a, b, c, d, e, f) = (sess(1.0), sess(0.8), sess(0.5), sess(0.25), sess(0.1), sess(0.05));
        h.session_changed_gesture(&a, &b, "track:t1:volume");
        assert_eq!(h.gesture(), Some("track:t1:volume"));
        // Longer than the old 600 ms join window, mid-drag: still the
        // same gesture, because the key, not the clock, decides.
        std::thread::sleep(Duration::from_millis(650));
        h.session_changed_gesture(&b, &c, "track:t1:volume");
        assert_eq!(h.counts(), (1, 0), "a pause mid-drag does not split the drag");
        h.end_gesture();
        assert_eq!(h.gesture(), None);
        // The same strip and field again, but a new gesture: a new step.
        h.session_changed_gesture(&c, &d, "track:t1:volume");
        assert_eq!(h.counts(), (2, 0));
        h.end_gesture();
        // A different field on the same strip right after: its own step,
        // never merged into the fader drag.
        h.session_changed_gesture(&d, &e, "track:t1:mute");
        assert_eq!(h.counts(), (3, 0));
        // A plain change after a gesture step does not merge into it.
        h.session_changed(&e, &f);
        assert_eq!(h.counts(), (4, 0));
        let s = h.take_undo().unwrap();
        assert_eq!(s.session.unwrap(), e);
    }

    #[test]
    fn a_checked_push_refuses_when_an_edit_landed_meanwhile() {
        // The clean finish: nothing landed between taking and finishing.
        let mut h = History::default();
        h.session_changed(&sess(1.0), &sess(0.5));
        let step = h.take_undo().unwrap();
        let rev = h.revision();
        let was = Step::new(Some(sess(0.5)), None, step.label);
        assert!(h.push_redo_checked(was, rev).is_none());
        assert_eq!(h.counts(), (0, 1));

        // An edit landing mid-undo makes the finish stale: the step comes
        // back untouched and nothing is folded onto the wrong stack.
        let mut h = History::default();
        h.session_changed(&sess(1.0), &sess(0.5));
        h.take_undo();
        let rev = h.revision();
        h.session_changed(&sess(0.5), &sess(0.25));
        let was = Step::new(Some(sess(0.5)), None, "Mic".into());
        let back = h.push_redo_checked(was, rev);
        assert!(back.is_some(), "a stale finish is refused");
        assert_eq!(h.counts(), (1, 0), "only the concurrent edit's step is there");

        // Same for finishing a redo.
        let mut h = History::default();
        h.session_changed(&sess(1.0), &sess(0.5));
        let step = h.take_undo().unwrap();
        h.push_redo(Step::new(step.session, None, step.label));
        h.take_redo();
        let rev = h.revision();
        h.session_changed(&sess(0.5), &sess(0.25));
        let was = Step::new(Some(sess(0.5)), None, "Mic".into());
        assert!(h.push_undo_checked(was, rev).is_some());
        assert_eq!(h.counts(), (1, 0));
    }

    #[test]
    fn byte_budget_evicts_oldest_steps_and_trims_the_redo_stack_too() {
        let mut h = History::with_depth(100);
        let one = Step::new(Some(sess(1.0)), None, "x".into()).bytes();
        assert!(one > 0);
        // Room for one average step, far under the 100-step cap.
        h.set_byte_budget(one + one / 2);
        for i in 0..5 {
            h.push_undo(Step::new(Some(sess(1.0)), None, format!("t{i}")));
        }
        assert_eq!(h.counts(), (1, 0), "oldest steps go, before the step cap");
        assert_eq!(h.labels().0, ["t4"], "the newest step stays");
        // The redo stack shares the same budget: pushing three redo steps
        // leaves only the newest, and the newest undo step is kept.
        for i in 0..3 {
            h.push_redo(Step::new(Some(sess(1.0)), None, format!("r{i}")));
        }
        assert_eq!(h.counts(), (1, 1));
        assert_eq!(h.labels().1, ["r2"]);
        assert!(h.bytes() < h.keep_bytes + one, "at most the newest step on each stack may sit over budget");
    }

    #[test]
    fn byte_budget_keeps_the_newest_step_even_when_it_alone_is_over() {
        let mut h = History::with_depth(100);
        h.set_byte_budget(1);
        for i in 0..3 {
            h.push_undo(Step::new(Some(sess(1.0)), None, format!("t{i}")));
        }
        assert_eq!(h.counts(), (1, 0));
        assert_eq!(h.labels().0, ["t2"]);
    }

    #[test]
    fn a_step_moved_by_undo_does_not_swallow_the_next_edit() {
        let mut h = History::default();
        h.session_changed(&sess(1.0), &sess(0.5));
        let s = h.take_undo().unwrap();
        h.push_undo(Step::new(s.session, None, s.label));
        h.session_changed(&sess(0.5), &sess(0.3));
        assert_eq!(h.counts(), (2, 0));
    }

    #[test]
    fn a_set_depth_caps_steps_and_trims_the_oldest() {
        let mut h = History::with_depth(3);
        for i in 0..6 {
            h.push_undo(Step::new(Some(sess(1.0)), None, format!("t{i}")));
        }
        assert_eq!(h.counts(), (3, 0));
        assert_eq!(h.labels().0, ["t5", "t4", "t3"]);
        // Shrinking the setting drops the oldest steps at once.
        h.set_depth(2);
        assert_eq!(h.counts(), (2, 0));
        assert_eq!(h.labels().0, ["t5", "t4"]);
        // Zero is never a depth: one step is always kept.
        h.set_depth(0);
        assert_eq!(h.counts(), (1, 0));
        assert_eq!(h.labels().0, ["t5"]);
    }

    #[test]
    fn keeps_at_most_the_limit() {
        let mut h = History::default();
        for i in 0..(KEEP + 20) {
            let mut a = sess(1.0);
            a.tracks[0].name = format!("t{i}");
            let mut b = a.clone();
            b.tracks[0].volume = 0.5;
            h.session_changed(&a, &b);
        }
        assert_eq!(h.counts().0, KEEP);
    }
}
