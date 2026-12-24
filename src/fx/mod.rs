//! Etcher's own effects: named chains of built-in effects that any route can
//! run, plus presets A to E that swap whole setups at once. Everything lives in
//! effects.json next to the route file.

pub mod catalogue;
pub mod effects;
pub mod screens;

pub use effects::{set_looper_max_ms, set_repeat_history_ms, set_tempo_bpm, tempo_bpm};

use effects::Effect;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

fn yes() -> bool {
    true
}

fn is_true(b: &bool) -> bool {
    *b
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// A fresh name for one effect step. Two steps of the same kind (two Delays,
/// two racks) need different names, or a running one can be mistaken for the
/// other when the chain is edited. The time and the count keep it unique
/// across restarts, when ids from an old save are already on disk.
pub(crate) fn fresh_id() -> String {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("e{}-{t}-{n}", std::process::id())
}

// ---------------------------------------------------------------- the file

/// The most macro knobs one rack can have, like Live's.
pub const MAX_MACROS: usize = 8;
/// The most settings one macro can move.
pub const MAX_MACRO_MAPS: usize = 32;

/// One setting a macro knob moves. The device is named by its `id`, not its
/// place, so moving devices about inside the rack keeps the knob on the
/// right one.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct MacroMap {
    /// The `id` of a built-in device somewhere inside the rack.
    pub step: String,
    pub param: String,
    /// The setting's value with the knob at 0 and at 1. `min` may be above
    /// `max`, which turns the setting the other way.
    pub min: f32,
    pub max: f32,
}

/// A rack's macro knob.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct MacroCfg {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Where the knob stands, 0 to 1.
    #[serde(default)]
    pub value: f32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub maps: Vec<MacroMap>,
}

/// One step in a chain: a built-in effect, a VST3 plugin (`kind: "plugin"`),
/// or a named group of steps run in series (`kind: "group"`, an Ableton rack).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct EffectCfg {
    pub kind: String,
    #[serde(default = "yes")]
    pub on: bool,
    /// This step's own name, given when it is first put in a chain. A running
    /// step is matched on it when the chain changes, so replacing one Delay
    /// with another Delay cannot steal the first one's running sound, and a
    /// rack keeps its own children when racks swap places. Empty in old
    /// files; the bank fills it in on load and on every save.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    /// Your own name for it, shown instead of the effect's name.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    /// Only the settings that differ from the defaults need to be here.
    #[serde(default)]
    pub params: BTreeMap<String, f32>,
    /// Compressor/Gate sidechain: the strip id to listen to ("master"
    /// allowed), empty for the effect's own sound. Like `uid`/`name` on a
    /// plugin, it cannot ride in `params` (those hold numbers only).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sc_src: String,
    /// True (the default, left out of the file) listens after the source's
    /// fader; false listens before its effects.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub sc_post: bool,
    /// Plugin: its class id, 32 hex digits.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub uid: String,
    /// Plugin: its own name, for display when it is not installed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Plugin: the processor's saved settings, base64.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub state: String,
    /// Plugin: the controller's saved settings, base64.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ctrl: String,
    /// VST2 plugin: the .dll to load. `uid` is then the plugin's number.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    /// Plugin: the scanned class makes sound from notes (a synth or
    /// sampler), so a MIDI track's notes go to this step before any other
    /// plugin in the chain. Filled in from the scan when a plugin step is
    /// added; false in old files, where the first plugin still plays.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub instrument: bool,
    /// Group: the steps inside it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<EffectCfg>,
    /// Group: its macro knobs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub macros: Vec<MacroCfg>,
    /// LFO, Envelope Follower and Shaper: the settings they move, anywhere in
    /// the same chain.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub maps: Vec<MacroMap>,
}

/// Hand-written so `sc_post` defaults to a post-fader tap (its serde
/// default), matching what an old file with no sidechain fields loads as.
/// `on` defaults to true here too, the same as the serde default, so a
/// step built with `..Default::default()` matches one loaded from a file.
impl Default for EffectCfg {
    fn default() -> Self {
        Self {
            kind: String::new(),
            on: true,
            id: String::new(),
            label: String::new(),
            params: BTreeMap::new(),
            sc_src: String::new(),
            sc_post: true,
            uid: String::new(),
            name: String::new(),
            state: String::new(),
            ctrl: String::new(),
            path: String::new(),
            instrument: false,
            effects: Vec::new(),
            macros: Vec::new(),
            maps: Vec::new(),
        }
    }
}

impl EffectCfg {
    pub fn new(kind: &str, on: bool, label: &str, params: &[(&str, f32)]) -> Self {
        Self {
            kind: kind.into(),
            on,
            id: fresh_id(),
            label: label.into(),
            params: params.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
            ..Default::default()
        }
    }

    pub fn is_plugin(&self) -> bool {
        self.kind == "plugin"
    }

    pub fn is_vst2(&self) -> bool {
        self.kind == "vst2"
    }

    pub fn is_group(&self) -> bool {
        self.kind == "group"
    }

    /// The kind-shaped part of a step's name: what the step is. `id` says
    /// which one it is; this says it must also still be the same kind (and,
    /// for a plugin, the same plugin) before a running slot may be kept.
    fn identity(&self) -> String {
        if self.is_plugin() {
            format!("plugin:{}", self.uid.to_ascii_uppercase())
        } else if self.is_vst2() {
            format!("vst2:{}:{}", self.uid, self.path.to_ascii_lowercase())
        } else {
            self.kind.clone()
        }
    }

    /// Every setting in catalogue order, defaults filled in, all in range.
    pub fn values(&self) -> Vec<f32> {
        let Some(k) = catalogue::find(&self.kind) else { return Vec::new() };
        k.params
            .iter()
            .map(|p| self.params.get(p.id).map(|v| p.clamp(*v)).unwrap_or(p.def))
            .collect()
    }
}

/// Give every step in `effects` an id it does not share with any other step
/// in the same chain: a missing id gets a fresh one, and so does a repeat
/// (a copied step in a hand-edited file). Uniqueness only has to hold inside
/// one chain; the same step appearing in a preset copy is fine.
///
/// Returns the ids it replaced, as (old, new). A copied rack gets new ids for
/// everything in it, and its macros follow their own copies here.
fn assign_ids_in(effects: &mut [EffectCfg], seen: &mut std::collections::HashSet<String>) -> Vec<(String, String)> {
    let mut renamed = Vec::new();
    for e in effects {
        if e.id.trim().is_empty() || !seen.insert(e.id.clone()) {
            let id = fresh_id();
            seen.insert(id.clone());
            let old = std::mem::replace(&mut e.id, id.clone());
            renamed.push((old, id));
        }
        let inside = assign_ids_in(&mut e.effects, seen);
        if !e.macros.is_empty() {
            follow_steps(e, &inside);
        }
        if !inside.is_empty() {
            let here = ids_in(&e.effects);
            each_mover(&mut e.effects, &mut |maps| {
                for map in maps.iter_mut().filter(|m| !here.contains(&m.step)) {
                    if let Some((_, new)) = inside.iter().find(|(old, _)| !old.trim().is_empty() && *old == map.step) {
                        map.step = new.clone();
                    }
                }
            });
        }
        renamed.extend(inside);
    }
    renamed
}

fn ids_in(effects: &[EffectCfg]) -> std::collections::HashSet<String> {
    let mut ids = std::collections::HashSet::new();
    fn walk(effects: &[EffectCfg], ids: &mut std::collections::HashSet<String>) {
        for e in effects {
            ids.insert(e.id.clone());
            walk(&e.effects, ids);
        }
    }
    walk(effects, &mut ids);
    ids
}

/// Run `f` on the targets of every device that moves others.
fn each_mover(effects: &mut [EffectCfg], f: &mut dyn FnMut(&mut Vec<MacroMap>)) {
    for e in effects {
        if !e.maps.is_empty() {
            f(&mut e.maps);
        }
        each_mover(&mut e.effects, f);
    }
}

/// Give every step of a whole chain its id, and let go of targets that are no
/// longer in it.
fn assign_chain_ids(c: &mut ChainCfg) {
    assign_ids_in(&mut c.effects, &mut Default::default());
    let here = ids_in(&c.effects);
    each_mover(&mut c.effects, &mut |maps| maps.retain(|m| here.contains(&m.step)));
}

/// Point a rack's macros at the steps' new ids, and drop what pointed at a
/// step that is no longer in the rack.
fn follow_steps(rack: &mut EffectCfg, renamed: &[(String, String)]) {
    let EffectCfg { effects, macros, .. } = rack;
    for m in macros {
        m.maps.retain_mut(|map| {
            if step_by_id(effects, &map.step).is_some() {
                return true;
            }
            let Some((_, new)) = renamed.iter().find(|(old, _)| !old.trim().is_empty() && *old == map.step) else { return false };
            map.step = new.clone();
            true
        });
    }
}

pub(crate) fn step_by_id<'a>(effects: &'a [EffectCfg], id: &str) -> Option<&'a EffectCfg> {
    effects.iter().find_map(|e| if e.id == id { Some(e) } else { step_by_id(&e.effects, id) })
}

fn step_by_id_mut<'a>(effects: &'a mut [EffectCfg], id: &str) -> Option<&'a mut EffectCfg> {
    effects.iter_mut().find_map(|e| if e.id == id { Some(e) } else { step_by_id_mut(&mut e.effects, id) })
}

/// Settings that fire once and then fall back to off, so the next press
/// fires again.
pub const MOMENTARY: [&str; 2] = ["clear", "undo"];

/// Whether a macro may hold this setting. Buttons that act once, and the
/// Looper's transport, are pressed and not held at a value.
pub fn macro_can_hold(kind: &str, param: &str) -> bool {
    !(MOMENTARY.contains(&param) || kind == "looper" && matches!(param, "capture" | "overdub" | "play"))
}

/// Put every macro's knob onto the settings it moves. Only ever done to the
/// copy that is about to play; the file keeps the settings' own values, so
/// taking a map away brings them back. Inner racks go first, so an outer
/// rack's macro wins. Two macros on one setting: the later one wins.
fn resolve_macros(effects: &mut [EffectCfg]) {
    for e in effects {
        resolve_macros(&mut e.effects);
        let EffectCfg { effects, macros, .. } = e;
        for m in macros.iter() {
            for map in &m.maps {
                let Some(step) = step_by_id_mut(effects, &map.step) else { continue };
                let Some(p) = catalogue::find(&step.kind).and_then(|k| k.params.iter().find(|p| p.id == map.param)) else { continue };
                let v = map.min + (map.max - map.min) * m.value.clamp(0.0, 1.0);
                step.params.insert(map.param.clone(), p.clamp(v));
            }
        }
    }
}

fn check_macros(chain: &str, rack: &EffectCfg) -> Result<(), String> {
    let at = |i: usize| format!("chain \"{chain}\": rack \"{}\", macro {}", rack.label, i + 1);
    if rack.macros.len() > MAX_MACROS {
        return Err(format!("chain \"{chain}\": rack \"{}\" can have at most {MAX_MACROS} macros", rack.label));
    }
    for (i, m) in rack.macros.iter().enumerate() {
        if !(0.0..=1.0).contains(&m.value) {
            return Err(format!("{}: its value must be 0 to 1", at(i)));
        }
        if m.name.chars().count() > 40 {
            return Err(format!("{}: its name is longer than 40 letters", at(i)));
        }
        if m.maps.len() > MAX_MACRO_MAPS {
            return Err(format!("{}: it can move at most {MAX_MACRO_MAPS} settings", at(i)));
        }
        for map in &m.maps {
            let step = step_by_id(&rack.effects, &map.step).ok_or_else(|| format!("{}: the device it moves is not in this rack", at(i)))?;
            check_map(step, map).map_err(|e| format!("{}: {e}", at(i)))?;
        }
    }
    Ok(())
}

fn check_map(step: &EffectCfg, map: &MacroMap) -> Result<(), String> {
    let k = catalogue::find(&step.kind).ok_or("only Etcher's own devices can be moved")?;
    let p = k.params.iter().find(|p| p.id == map.param).ok_or_else(|| format!("{} has no setting called \"{}\"", k.name, map.param))?;
    if !macro_can_hold(k.id, p.id) {
        return Err(format!("{} \"{}\" is a button, so it cannot be held", k.name, p.label));
    }
    if ![map.min, map.max].iter().all(|v| (p.min..=p.max).contains(v)) {
        return Err(format!("{} \"{}\" goes from {} to {}", k.name, p.label, p.min, p.max));
    }
    Ok(())
}

/// The devices that move others may reach any device in their own chain.
fn check_movers(chain: &str, all: &[EffectCfg], effects: &[EffectCfg]) -> Result<(), String> {
    for e in effects {
        if !e.maps.is_empty() {
            let at = |why: &str| format!("chain \"{chain}\": {} {why}", if e.label.is_empty() { &e.kind } else { &e.label });
            if !etcher_fx::MOVERS.contains(&e.kind.as_str()) {
                return Err(at("cannot move other settings"));
            }
            if e.maps.len() > MAX_MACRO_MAPS {
                return Err(at(&format!("can move at most {MAX_MACRO_MAPS} settings")));
            }
            for map in &e.maps {
                let step = step_by_id(all, &map.step).ok_or_else(|| at("moves a device that is not in this chain"))?;
                check_map(step, map).map_err(|w| at(&format!(": {w}")))?;
            }
        }
        check_movers(chain, all, &e.effects)?;
    }
    Ok(())
}

fn assign_file_ids(f: &mut FxFile) {
    for c in &mut f.chains {
        assign_chain_ids(c);
    }
    for p in &mut f.presets {
        for c in &mut p.chains {
            assign_chain_ids(c);
        }
    }
}

/// An edit that arrives with no ids (a settings page that sends the whole
/// step back) keeps the id of the step already at that place, when it is
/// still the same kind there. A step sent with its own new id keeps it, so
/// a genuine replacement still starts fresh.
fn inherit_ids_in(old: &[EffectCfg], next: &mut [EffectCfg]) {
    for (o, n) in old.iter().zip(next.iter_mut()) {
        if n.id.trim().is_empty() && n.identity() == o.identity() {
            n.id = o.id.clone();
        }
        inherit_ids_in(&o.effects, &mut n.effects);
    }
}

fn inherit_file_ids(old: &FxFile, next: &mut FxFile) {
    for c in &mut next.chains {
        if let Some(o) = old.chains.iter().find(|o| o.name.eq_ignore_ascii_case(&c.name)) {
            inherit_ids_in(&o.effects, &mut c.effects);
        }
    }
    for p in &mut next.presets {
        if let Some(o) = old.presets.iter().find(|o| o.key == p.key) {
            for c in &mut p.chains {
                if let Some(oc) = o.chains.iter().find(|oc| oc.name.eq_ignore_ascii_case(&c.name)) {
                    inherit_ids_in(&oc.effects, &mut c.effects);
                }
            }
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct ChainCfg {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub about: String,
    #[serde(default)]
    pub effects: Vec<EffectCfg>,
}

/// Chains imported from the Ableton project are pinned: a preset or a stale
/// effects save can never drop them, because they are the reason this app
/// exists. Pinning goes by the name's "(Ableton)" ending, so old files need
/// no new field.
pub fn pinned(name: &str) -> bool {
    name.trim_end().to_ascii_lowercase().ends_with("(ableton)")
}

/// A chain list that keeps every pinned chain: any the incoming list dropped
/// come back from `old`, in their old order, ahead of the rest.
pub fn keep_pinned(old: &[ChainCfg], next: Vec<ChainCfg>) -> Vec<ChainCfg> {
    let missing: Vec<ChainCfg> = old
        .iter()
        .filter(|c| pinned(&c.name) && !next.iter().any(|n| n.name.eq_ignore_ascii_case(&c.name)))
        .cloned()
        .collect();
    if missing.is_empty() {
        return next;
    }
    // Only the missing ones come back; a pinned chain the incoming list still has stays as it is.
    let mut out = missing;
    out.extend(next);
    out
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Preset {
    /// A to E, matching the Stream Deck row.
    pub key: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub about: String,
    /// The chains this preset brings back. Empty leaves the chains alone.
    #[serde(default)]
    pub chains: Vec<ChainCfg>,
    /// Routes to switch on or off, by route name. Missing leaves routes alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routes: Option<BTreeMap<String, bool>>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct FxFile {
    #[serde(default)]
    pub chains: Vec<ChainCfg>,
    #[serde(default)]
    pub presets: Vec<Preset>,
    /// The preset last applied, if any.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub active: String,
}

pub const PRESET_KEYS: [&str; 5] = ["A", "B", "C", "D", "E"];

impl FxFile {
    pub fn check(&self) -> Result<(), String> {
        let mut names = std::collections::HashSet::new();
        for c in &self.chains {
            check_chain(c)?;
            if !names.insert(c.name.to_lowercase()) {
                return Err(format!("two chains are called \"{}\"", c.name));
            }
        }
        let mut keys = std::collections::HashSet::new();
        for p in &self.presets {
            if !PRESET_KEYS.contains(&p.key.as_str()) {
                return Err(format!("preset \"{}\" needs a key from A to E", p.name));
            }
            if !keys.insert(p.key.clone()) {
                return Err(format!("two presets use key {}", p.key));
            }
            if p.name.trim().is_empty() {
                return Err(format!("preset {} needs a name", p.key));
            }
            if let Some(routes) = &p.routes {
                for name in routes.keys() {
                    if name.trim().is_empty() {
                        return Err(format!("preset {} has a route with no name", p.key));
                    }
                }
            }
            for c in &p.chains {
                check_chain(c).map_err(|e| format!("preset {}: {e}", p.key))?;
            }
        }
        Ok(())
    }

    pub fn chain(&self, name: &str) -> Option<&ChainCfg> {
        self.chains.iter().find(|c| c.name.eq_ignore_ascii_case(name))
    }
}

fn check_chain(c: &ChainCfg) -> Result<(), String> {
    if c.name.trim().is_empty() {
        return Err("a chain needs a name".into());
    }
    check_effects(&c.name, &c.effects, 0)?;
    check_movers(&c.name, &c.effects, &c.effects)
}

pub(crate) fn check_effects(chain: &str, effects: &[EffectCfg], depth: usize) -> Result<(), String> {
    if depth > 8 {
        return Err(format!("chain \"{chain}\": groups are nested too deep"));
    }
    for (i, e) in effects.iter().enumerate() {
        // A sidechain pick only means anything on the Tube compressor, the
        // Noise gate and a VST3 plugin (whose sidechain bus the host feeds);
        // anywhere else it is a hand-edited file mistake. Any strip id is
        // allowed (a deleted one just falls back at mix time).
        if (!e.sc_src.trim().is_empty() || !e.sc_post) && !catalogue::hears_others(&e.kind) && !e.is_plugin() {
            return Err(format!("chain \"{chain}\", effect {}: this effect cannot listen to another track", i + 1));
        }
        if !e.macros.is_empty() && !e.is_group() {
            return Err(format!("chain \"{chain}\", effect {}: only a rack can have macros", i + 1));
        }
        if e.is_group() {
            check_macros(chain, e)?;
            if !e.uid.is_empty() || !e.path.is_empty() || !e.state.is_empty() || !e.ctrl.is_empty() {
                return Err(format!("chain \"{chain}\": group \"{}\" cannot carry plugin settings", e.label));
            }
            if !e.params.is_empty() {
                return Err(format!("chain \"{chain}\": group \"{}\" cannot have settings", e.label));
            }
            check_effects(chain, &e.effects, depth + 1)?;
            continue;
        }
        if !e.effects.is_empty() {
            return Err(format!("chain \"{chain}\", effect {}: only a group can hold other effects", i + 1));
        }
        if e.is_plugin() {
            if crate::vst3::uid_words(&e.uid).is_none() || e.uid.len() != 32 {
                return Err(format!("chain \"{chain}\", effect {}: \"{}\" is not a plugin id (32 hex digits)", i + 1, e.uid));
            }
            if !e.path.is_empty() {
                return Err(format!("chain \"{chain}\": plugin {} cannot carry a VST2 \"path\"; remove it or make the step \"vst2\"", e.name));
            }
            // "params" on a plugin holds only switches moved by a key (Tape Stop's
            // "Play"), put back over the saved state on every load.
            if let Some((id, v)) = e.params.iter().find(|(_, v)| !(0.0..=1.0).contains(*v)) {
                return Err(format!("chain \"{chain}\": plugin {} setting \"{id}\" is {v}, it must be 0 to 1", e.name));
            }
            for s in [&e.state, &e.ctrl] {
                if !s.is_empty() && crate::vst3::unb64(s).is_err() {
                    return Err(format!("chain \"{chain}\": plugin {}'s saved settings are not valid base64", e.name));
                }
            }
            continue;
        }
        if e.is_vst2() {
            if crate::vst2::parse_uid(&e.uid).is_none() && e.path.trim().is_empty() {
                return Err(format!("chain \"{chain}\", effect {}: a VST2 step needs \"path\" (the .dll) or \"uid\" (its number)", i + 1));
            }
            if !e.uid.is_empty() && crate::vst2::parse_uid(&e.uid).is_none() {
                return Err(format!("chain \"{chain}\", effect {}: \"{}\" is not a VST2 plugin number", i + 1, e.uid));
            }
            if !e.params.is_empty() {
                return Err(format!("chain \"{chain}\": plugin {} keeps its settings in \"state\", not \"params\"", e.name));
            }
            if !e.ctrl.is_empty() {
                return Err(format!("chain \"{chain}\": VST2 plugin {} keeps its settings in \"state\", not \"ctrl\"", e.name));
            }
            if !e.state.is_empty() && crate::vst3::unb64(&e.state).is_err() {
                return Err(format!("chain \"{chain}\": plugin {}'s saved settings are not valid base64", e.name));
            }
            continue;
        }
        // The reverb's path is the recording it takes its room from.
        let own_sound = e.kind == "hybrid-reverb";
        if !e.uid.is_empty() || (!e.path.is_empty() && !own_sound) || !e.state.is_empty() || !e.ctrl.is_empty() {
            return Err(format!("chain \"{chain}\", effect {}: only a plugin step can carry plugin settings", i + 1));
        }
        let k = catalogue::find(&e.kind)
            .ok_or_else(|| format!("chain \"{chain}\", effect {}: there is no effect called \"{}\"", i + 1, e.kind))?;
        for (id, v) in &e.params {
            if k.index(id).is_none() {
                return Err(format!("chain \"{chain}\": {} has no setting called \"{id}\"", k.name));
            }
            if !v.is_finite() {
                return Err(format!("chain \"{chain}\": {} \"{id}\" is not a number", k.name));
            }
        }
    }
    Ok(())
}

/// The effect at `path` (indexes into nested groups) in a chain.
pub fn effect_at<'a>(c: &'a mut ChainCfg, path: &[usize]) -> Option<&'a mut EffectCfg> {
    let (first, rest) = path.split_first()?;
    let mut e = c.effects.get_mut(*first)?;
    for i in rest {
        e = e.effects.get_mut(*i)?;
    }
    Some(e)
}

/// A plugin step's address for editor reuse and state saves. The bank assigns
/// ids even to old files, so an editor never has to fall back to a list index.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PluginStep {
    chain: String,
    id: String,
    plugin: String,
}

impl PluginStep {
    pub(crate) fn new(chain: &str, effect: &EffectCfg) -> Option<Self> {
        if effect.id.trim().is_empty() {
            return None;
        }
        Some(Self { chain: chain.to_ascii_lowercase(), id: effect.id.clone(), plugin: effect.identity() })
    }

    pub(crate) fn effect_mut<'a>(&self, file: &'a mut FxFile) -> Result<&'a mut EffectCfg, String> {
        let chain = file.chains.iter_mut().find(|c| c.name.eq_ignore_ascii_case(&self.chain)).ok_or("the chain is gone")?;
        let effect = step_by_id_mut(&mut chain.effects, &self.id).ok_or("the step is gone")?;
        if effect.identity() != self.plugin {
            return Err("the step now uses a different plug-in".into());
        }
        Ok(effect)
    }
}

/// Every sidechain pick in a chain, as (place, strip id, post-fader?), for
/// the mixer to arm each block. Places count into nested groups like
/// `effect_at`.
fn sc_collect(effects: &[EffectCfg], at: &mut Vec<usize>, out: &mut Vec<(Vec<usize>, String, bool)>) {
    for (i, e) in effects.iter().enumerate() {
        at.push(i);
        if e.is_group() {
            sc_collect(&e.effects, at, out);
        } else if !e.sc_src.trim().is_empty() {
            out.push((at.clone(), e.sc_src.trim().to_string(), e.sc_post));
        }
        at.pop();
    }
}

/// Every strip id some effect in `effects` listens to, groups included.
fn sc_source_set(effects: &[EffectCfg], out: &mut std::collections::HashSet<String>) {
    for e in effects {
        if e.is_group() {
            sc_source_set(&e.effects, out);
        } else if !e.sc_src.trim().is_empty() {
            out.insert(e.sc_src.trim().to_string());
        }
    }
}

/// The name a preset uses for a route: its label, or "source to destination".
pub fn route_key(r: &crate::router::RouteSpec) -> String {
    if r.label.trim().is_empty() {
        format!("{} to {}", r.from.name(), r.to)
    } else {
        r.label.clone()
    }
}

// ---------------------------------------------------------------- first-run setup

/// The owner's mic chain and fun rack, rebuilt with Etcher's own effects.
pub fn seed() -> FxFile {
    let voice = ChainCfg {
        name: "Voice".into(),
        about: "Your mic chain: tone, tube squeeze, softer s sounds, noise gate, then a hard ceiling.".into(),
        effects: vec![
            EffectCfg::new("equaliser", true, "", &[("low_cut", 80.0), ("body_freq", 300.0), ("body_gain", -2.0), ("presence_freq", 4000.0), ("presence_gain", 3.0), ("air_freq", 12000.0), ("air_gain", 2.0)]),
            EffectCfg::new("tube-compressor", true, "", &[]),
            EffectCfg::new("de-esser", true, "", &[]),
            EffectCfg::new("gate", true, "", &[]),
            EffectCfg::new("limiter", true, "", &[]),
        ],
    };
    let fun = ChainCfg {
        name: "Fun rack".into(),
        about: "Voice changers and sound toys. All switched off until you want one.".into(),
        effects: vec![
            EffectCfg::new("pitch", false, "Voice bender", &[("semitones", -5.0)]),
            EffectCfg::new("pitch", false, "Harmony", &[("semitones", 7.0), ("mix", 50.0)]),
            EffectCfg::new("lofi", false, "Crunchy codec", &[("rate", 6000.0), ("bits", 6.0), ("dropouts", 5.0)]),
            EffectCfg::new("bitcrush", false, "", &[]),
            EffectCfg::new("reverb", false, "Frozen reverb", &[("size", 90.0), ("damping", 30.0), ("mix", 50.0)]),
            EffectCfg::new("phone", false, "", &[]),
            EffectCfg::new("reverb", false, "Vintage reverb", &[("size", 70.0), ("damping", 55.0), ("predelay", 30.0), ("mix", 30.0)]),
            EffectCfg::new("tape-stop", false, "", &[]),
            EffectCfg::new("repeat", false, "", &[]),
            EffectCfg::new("speaker", false, "", &[]),
            EffectCfg::new("distortion", false, "Shredder", &[("drive", 30.0), ("style", 2.0), ("output", -10.0)]),
        ],
    };
    let talk = {
        let mut c = voice.clone();
        c.effects[0].params.insert("presence_gain".into(), 4.5);
        c.effects[1].params.insert("ratio".into(), 4.0);
        c
    };
    let music = {
        let mut c = voice.clone();
        c.effects[3].params.insert("open".into(), -46.0);
        c
    };
    let stream_fun = {
        let mut c = fun.clone();
        c.effects[6].on = true;
        c.effects[6].params.insert("mix".into(), 12.0);
        c
    };
    let preset = |key: &str, name: &str, about: &str, chains: Vec<ChainCfg>| Preset {
        key: key.into(),
        name: name.into(),
        about: about.into(),
        chains,
        routes: None,
    };
    FxFile {
        presets: vec![
            preset("A", "Game", "Your normal voice for game chat.", vec![voice.clone(), fun.clone()]),
            preset("B", "Talk", "A bit more clarity and squeeze for long calls.", vec![talk, fun.clone()]),
            preset("C", "Music", "Gate opens later so music in the room stays out.", vec![music, fun.clone()]),
            preset("D", "Stream", "Your voice with a touch of vintage reverb.", vec![voice.clone(), stream_fun]),
            preset("E", "Spare", "A free slot. Save your own setup here.", vec![voice.clone(), fun.clone()]),
        ],
        chains: vec![voice, fun],
        active: "A".into(),
    }
}

// ---------------------------------------------------------------- the bank

static NEXT_EDITOR_REVISION: AtomicU64 = AtomicU64::new(1);

/// The shared, live copy of effects.json. The router reads it; the app edits it.
/// One chain as the mix plays it, worked out where the edit was made.
struct Ready {
    /// The bank version that last changed this chain.
    rev: u64,
    /// The chain as saved, to tell whether an edit touched it.
    saved: ChainCfg,
    /// The steps with every macro's knob put onto the settings it moves.
    effects: Vec<EffectCfg>,
    /// Every sidechain pick: place, strip id, post-fader?
    sc_wants: Vec<(Vec<usize>, String, bool)>,
}

impl Ready {
    fn new(rev: u64, saved: &ChainCfg) -> Arc<Self> {
        let mut effects = saved.effects.clone();
        resolve_macros(&mut effects);
        let mut sc_wants = Vec::new();
        sc_collect(&effects, &mut Vec::new(), &mut sc_wants);
        Arc::new(Ready { rev, saved: saved.clone(), effects, sc_wants })
    }
}

/// What the mix thread reads: small, and its lock is only ever held to swap it.
#[derive(Default)]
struct Playing {
    /// By lower-cased name.
    chains: std::collections::HashMap<String, Arc<Ready>>,
    sc_sources: Arc<std::collections::HashSet<String>>,
}

impl Playing {
    /// The next one, keeping every chain the edit left alone as it is.
    fn next(&self, f: &FxFile, rev: u64) -> Self {
        let mut chains = std::collections::HashMap::with_capacity(f.chains.len());
        for c in &f.chains {
            chains.entry(c.name.to_lowercase()).or_insert_with_key(|k| match self.chains.get(k) {
                Some(r) if r.saved == *c => Arc::clone(r),
                _ => Ready::new(rev, c),
            });
        }
        let mut sc = std::collections::HashSet::new();
        for c in f.chains.iter().chain(f.presets.iter().flat_map(|p| p.chains.iter())) {
            sc_source_set(&c.effects, &mut sc);
        }
        let sc_sources = if *self.sc_sources == sc { Arc::clone(&self.sc_sources) } else { Arc::new(sc) };
        Playing { chains, sc_sources }
    }
}

pub struct Bank {
    file: RwLock<FxFile>,
    playing: RwLock<Playing>,
    version: AtomicU64,
    editor_revision: AtomicU64,
    /// Every chain passes sound through untouched.
    pub bypass: AtomicBool,
    /// Every route with a chain goes silent (the panic button).
    pub muted: AtomicBool,
    path: Option<PathBuf>,
    /// Told the old and new file after each change that changed something
    /// (undo keeps the old one). Held as an `Arc` so it can be cloned out
    /// and called with no lock held: a watcher may itself edit the bank.
    watch: std::sync::Mutex<Option<Arc<dyn Fn(&FxFile, &FxFile) + Send + Sync>>>,
}

/// Reads the recording of a room for the reverb, at the rate the engine runs.
fn open_room(file: &str, rate: u32) -> Result<Vec<[f32; 2]>, String> {
    let read = || -> Result<Vec<[f32; 2]>, String> {
        let a = crate::clips::decode_file(std::path::Path::new(file))?;
        let data = crate::wav::resample(&a.data, a.rate, rate, 2)?;
        Ok(data.chunks_exact(2).map(|x| [x[0], x[1]]).collect())
    };
    read().inspect_err(|e| crate::applog::warn("effects", &format!("The reverb plays its built-in room, because its recording did not open: {e}")))
}

pub type Watch = Box<dyn Fn(&FxFile, &FxFile) + Send + Sync>;

impl Bank {
    pub fn new(mut file: FxFile, path: Option<PathBuf>) -> Arc<Self> {
        etcher_fx::set_opener(open_room);
        assign_file_ids(&mut file);
        let playing = Playing::default().next(&file, 1);
        Arc::new(Self {
            file: RwLock::new(file),
            playing: RwLock::new(playing),
            version: AtomicU64::new(1),
            editor_revision: AtomicU64::new(NEXT_EDITOR_REVISION.fetch_add(1, Ordering::Relaxed)),
            bypass: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            path,
            watch: std::sync::Mutex::new(None),
        })
    }

    pub fn on_change(&self, w: Watch) {
        *self.watch.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::from(w));
    }

    /// Read effects.json, or start from the built-in setup when there is none.
    /// Only a missing file seeds: any other read failure (locked, denied, a
    /// bad sector) is an error, so the next save can never write the seed
    /// over the owner's real file.
    pub fn load(path: PathBuf) -> Result<Arc<Self>, String> {
        let file = match std::fs::read_to_string(&path) {
            Ok(raw) => {
                let f: FxFile = serde_json::from_str(&raw).map_err(|e| format!("{} is not valid effects JSON: {e}", path.display()))?;
                f.check().map_err(|e| format!("{}: {e}", path.display()))?;
                f
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => seed(),
            Err(e) => {
                // No bank is made, so nothing can save over this file. Keep
                // a copy beside it when the bytes can still be read (bad
                // text encoding, say), so the owner's setup survives even
                // if the caller then moves the original aside.
                let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
                let aside = path.with_extension(format!("bak-{t}.json"));
                return Err(match std::fs::copy(&path, &aside) {
                    Ok(_) => format!("{}: {e}. Kept a copy at {}", path.display(), aside.display()),
                    Err(_) => format!("{}: {e}", path.display()),
                });
            }
        };
        Ok(Self::new(file, Some(path)))
    }

    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }

    pub fn snapshot(&self) -> FxFile {
        self.file.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Every strip id a compressor or gate anywhere in the file listens to
    /// (preset chains included, in case one is applied later). The mixer
    /// captures taps only for these, recomputed when the version changes.
    /// None at once when an edit is landing, so the mix thread never waits on
    /// the app (the caller retries next block).
    pub fn sc_sources(&self) -> Option<Arc<std::collections::HashSet<String>>> {
        Some(Arc::clone(&self.playing.try_read().ok()?.sc_sources))
    }

    pub fn chain(&self, name: &str) -> Option<ChainCfg> {
        self.file.read().unwrap_or_else(|e| e.into_inner()).chain(name).cloned()
    }

    pub(crate) fn editor_revision(&self) -> u64 {
        self.editor_revision.load(Ordering::Acquire)
    }

    pub(crate) fn editor_chain(&self, name: &str) -> Option<(ChainCfg, u64)> {
        let file = self.file.read().unwrap_or_else(|e| e.into_inner());
        Some((file.chain(name)?.clone(), self.editor_revision()))
    }

    /// The chain as it plays, by lower-cased name, or None at once when an edit
    /// is landing, so the mix thread never waits on the app. The inner None
    /// means no such chain.
    fn try_ready(&self, name: &str) -> Option<Option<Arc<Ready>>> {
        Some(self.playing.try_read().ok()?.chains.get(name).cloned())
    }

    /// Change the file, check it, save it, and tell running chains.
    pub fn update(&self, f: impl FnOnce(&mut FxFile) -> Result<(), String>) -> Result<(), String> {
        self.update_inner(None, false, f)
    }

    /// Open a saved set whose effects may have the same step ids.
    pub(crate) fn replace(&self, f: impl FnOnce(&mut FxFile) -> Result<(), String>) -> Result<(), String> {
        self.update_inner(None, true, f)
    }

    pub(crate) fn update_editor(&self, revision: u64, f: impl FnOnce(&mut FxFile) -> Result<(), String>) -> Result<(), String> {
        self.update_inner(Some(revision), false, f)
    }

    fn update_inner(&self, revision: Option<u64>, replace: bool, f: impl FnOnce(&mut FxFile) -> Result<(), String>) -> Result<(), String> {
        let g = self.file.write().unwrap_or_else(|e| e.into_inner());
        if revision.is_some_and(|r| r != self.editor_revision()) {
            return Err("the effects were replaced while the window was open".into());
        }
        let mut next = g.clone();
        f(&mut next)?;
        self.put(g, next, true, replace).map(|_| ())
    }

    /// Swap in a whole file (undo and redo), without telling the watcher.
    /// Returns the file it replaced.
    pub fn restore(&self, next: FxFile) -> Result<FxFile, String> {
        let g = self.file.write().unwrap_or_else(|e| e.into_inner());
        self.put(g, next, false, true)
    }

    fn put(&self, mut g: std::sync::RwLockWriteGuard<'_, FxFile>, mut next: FxFile, tell: bool, replace: bool) -> Result<FxFile, String> {
        // Steps arriving without an id keep the id already at that place;
        // anything still unnamed (or sharing one) gets a fresh id, so every
        // saved step can be told apart from its neighbours.
        inherit_file_ids(&g, &mut next);
        assign_file_ids(&mut next);
        next.check()?;
        let changed = *g != next;
        if changed {
            if let Some(p) = &self.path {
                save(p, &next)?;
            }
        }
        let old = std::mem::replace(&mut *g, next);
        if replace {
            self.editor_revision.store(NEXT_EDITOR_REVISION.fetch_add(1, Ordering::Relaxed), Ordering::Release);
        }
        if changed {
            let rev = self.version.load(Ordering::Acquire) + 1;
            let next = self.playing.read().unwrap_or_else(|e| e.into_inner()).next(&g, rev);
            let was = std::mem::replace(&mut *self.playing.write().unwrap_or_else(|e| e.into_inner()), next);
            drop(was);
            // Last, so whoever sees the new number finds the new chains.
            self.version.store(rev, Ordering::Release);
        }
        if tell && changed {
            let new = g.clone();
            drop(g);
            let w = self.watch.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let Some(w) = w {
                w(&old, &new);
            }
        }
        Ok(old)
    }
}

pub fn save(path: &std::path::Path, f: &FxFile) -> Result<(), String> {
    let body = serde_json::to_string_pretty(f).map_err(|e| e.to_string())? + "\n";
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, body).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("cannot replace {}: {e}", path.display()))
}

// ---------------------------------------------------------------- live chain

/// Meters for one route's chain, published with the route's live state.
#[derive(Clone, Serialize, Default, Debug)]
pub struct ChainLive {
    pub chain: String,
    /// Peak going in and coming out, 0.0-1.0+.
    pub input: f32,
    pub output: f32,
    /// How far each effect is turning the sound down, in dB, in chain order.
    pub reduction: Vec<f32>,
    /// How long each top-level step holds the sound back, in ms: the raw
    /// latency sum. A bypassed chain plays dry, so the page hides it then.
    pub latency_ms: Vec<f32>,
    /// How long each top-level step usually takes to work out one block, ms.
    pub cost_ms: Vec<f32>,
    /// Which top-level steps sleep: every plugin that is on in them does.
    pub asleep: Vec<bool>,
}

/// Stands in for a catalogue kind that has no constructor, so the slot
/// stays in place (passing the sound through) instead of vanishing and
/// shifting every later slot's place in the chain.
struct PassThrough;

impl Effect for PassThrough {
    fn set(&mut self, _p: &[f32]) {}
    fn process(&mut self, _buf: &mut [f32]) {}
}

/// Seconds of silence, in and out, before a plugin sleeps. 0: never.
static SLEEP_S: AtomicU32 = AtomicU32::new(30);
/// Let switched-off plugins go instead of keeping them ready.
static UNLOAD_OFF: AtomicBool = AtomicBool::new(false);

#[cfg(test)]
thread_local! {
    /// A test's own answer to the two settings above, so tests that run at
    /// the same moment never change each other's.
    static TEST_NAP: std::cell::Cell<Option<(u32, bool)>> = const { std::cell::Cell::new(None) };
}

pub fn set_plugin_sleep_s(s: u32) {
    SLEEP_S.store(s, Ordering::Relaxed);
}

pub fn set_plugin_unload_off(on: bool) {
    UNLOAD_OFF.store(on, Ordering::Relaxed);
}

fn plugin_sleep_s() -> u32 {
    #[cfg(test)]
    if let Some((s, _)) = TEST_NAP.with(|t| t.get()) {
        return s;
    }
    SLEEP_S.load(Ordering::Relaxed)
}

fn plugin_unload_off() -> bool {
    #[cfg(test)]
    if let Some((_, u)) = TEST_NAP.with(|t| t.get()) {
        return u;
    }
    UNLOAD_OFF.load(Ordering::Relaxed)
}

/// Below this (-100 dB) a block counts as silent.
const SILENT: f32 = 1e-5;

/// Stops at the first sample that sounds, so a playing strip pays nothing.
/// A broken number counts as sound.
fn silent(buf: &[f32]) -> bool {
    buf.iter().all(|x| x.abs() < SILENT)
}

/// How long a step has been silent, whether it sleeps, and what it costs.
#[derive(Default)]
struct Nap {
    quiet: u64,
    asleep: bool,
    cost: f32,
}

struct Slot {
    /// The step's own id from its settings, empty when it has none.
    id: String,
    /// The kind-shaped name: what the step is.
    key: String,
    kind: String,
    /// The effect itself; None for a group.
    fx: Option<Box<dyn Effect>>,
    /// A group's steps, run in series.
    children: Vec<Slot>,
    /// A plugin step the scan calls an instrument (a synth or sampler):
    /// a MIDI track's notes find it before any other plugin.
    instrument: bool,
    on: bool,
    /// 0 = fully off, 1 = fully on; moves over 10 ms so switching never clicks.
    level: f32,
    dry: Vec<f32>,
    /// This block's sidechain sound, armed by the mixer before the chain
    /// runs (empty when no compressor/gate here listens to another track).
    sc: Vec<f32>,
    /// Frames this step has waited, switched on, for a plugin in it to
    /// finish loading before it fades in (see `waits`).
    waited: u64,
    nap: Nap,
}

/// The longest a step switched on waits for its plugins before it fades in
/// without them.
const READY_MAX_S: f32 = 10.0;

impl Slot {
    fn apply(&mut self, buf: &mut [f32], ch: usize, step: f32) {
        match &mut self.fx {
            Some(fx) => {
                // Hand the sidechain over just before the sound work, on
                // both the steady and the fading paths (an off slot never
                // reaches here, so it holds nothing hostage). It is spent
                // once handed over: a block nobody armed then hears the
                // effect listening to itself, never last block's pick.
                fx.set_sidechain(&self.sc);
                self.sc.clear();
                fx.process(buf);
            }
            None => {
                for c in self.children.iter_mut() {
                    c.run(buf, ch, step, false);
                }
            }
        }
    }

    /// The sound going past while this step is switched off. A group has no
    /// effect of its own, so the listening reaches every step inside it,
    /// nested groups included: their old sound is cleared fresh each block
    /// instead of replaying when the group is switched back on. Nothing is
    /// changed, and no sidechain pick survives an off block.
    fn listen(&mut self, buf: &[f32]) {
        self.sc.clear();
        match &mut self.fx {
            Some(fx) => fx.listen(buf),
            None => {
                for c in self.children.iter_mut() {
                    c.listen(buf);
                }
            }
        }
    }

    fn run(&mut self, buf: &mut [f32], ch: usize, step: f32, bypass: bool) {
        let mut target = if self.on && !bypass { 1.0 } else { 0.0 };
        if !self.on {
            self.waited = 0;
        } else if target == 1.0 && self.level < 1.0 && self.waits(buf.len() / ch.max(1), step) {
            target = 0.0;
        }
        if self.level == 0.0 && target == 0.0 {
            self.listen(buf);
            self.rest();
            if !self.on && plugin_unload_off() {
                self.unload();
            }
            return;
        }
        if self.level == 1.0 && target == 1.0 {
            if self.is_plugin() {
                self.run_plugin(buf, ch, step);
            } else {
                self.timed(buf, ch, step);
            }
            return;
        }
        self.wake();
        let mut dry = std::mem::take(&mut self.dry);
        dry.clear();
        dry.extend_from_slice(buf);
        self.timed(buf, ch, step);
        for (f, fr) in buf.chunks_mut(ch).enumerate() {
            self.level = if target > self.level { (self.level + step).min(1.0) } else { (self.level - step).max(0.0) };
            for (c, x) in fr.iter_mut().enumerate() {
                let d = dry[f * ch + c];
                *x = d + (*x - d) * self.level;
            }
        }
        self.dry = dry;
    }

    fn is_plugin(&self) -> bool {
        self.kind == "plugin" || self.kind == "vst2"
    }

    fn timed(&mut self, buf: &mut [f32], ch: usize, step: f32) {
        let t = std::time::Instant::now();
        self.apply(buf, ch, step);
        let ms = t.elapsed().as_secs_f32() * 1000.0;
        self.nap.cost += (ms - self.nap.cost) * 0.05;
        if let Some(fx) = &mut self.fx {
            fx.report(self.nap.cost, false);
        }
    }

    /// A plugin at full level. After enough silence in and out it is not
    /// called at all; the first block with sound, a note or a new setting
    /// goes through it whole. It wakes with the silence it fell asleep in
    /// still in its memory, so nothing jumps.
    fn run_plugin(&mut self, buf: &mut [f32], ch: usize, step: f32) {
        // `step` is one 10 ms fade, so 100 / step is the sample rate.
        let after = (plugin_sleep_s() as f64 * 100.0 / step.max(f32::MIN_POSITIVE) as f64) as u64;
        let still = after > 0 && silent(buf) && silent(&self.sc);
        if self.nap.asleep {
            if still && !self.fx.as_mut().is_some_and(|fx| fx.busy()) {
                self.sc.clear();
                buf.fill(0.0);
                return;
            }
            self.wake();
        }
        self.timed(buf, ch, step);
        if !still || !silent(buf) {
            self.nap.quiet = 0;
            return;
        }
        self.nap.quiet += (buf.len() / ch.max(1)) as u64;
        let Some(fx) = &mut self.fx else { return };
        // Sound still inside it (its delay, a tail longer than the wait) counts.
        let wait = after.max(fx.tail() as u64) + fx.latency_samples() as u64;
        if self.nap.quiet >= wait && !fx.busy() {
            self.nap.asleep = true;
            self.nap.cost = 0.0;
            fx.report(0.0, true);
        }
    }

    fn wake(&mut self) {
        self.nap.quiet = 0;
        self.nap.asleep = false;
    }

    /// Switched off or bypassed: it costs nothing and does not sleep either.
    fn rest(&mut self) {
        self.nap.quiet = 0;
        if self.nap.asleep || self.nap.cost != 0.0 {
            self.nap = Nap::default();
            if let Some(fx) = &mut self.fx {
                fx.report(0.0, false);
            }
            for c in self.children.iter_mut() {
                c.rest();
            }
        }
    }

    /// Let every plugin in a switched-off step go. Each one is released on
    /// the plugin thread; one with an unsaved change from its own window
    /// stays until that is saved.
    fn unload(&mut self) {
        if self.is_plugin() && self.fx.as_ref().is_some_and(|fx| fx.can_unload()) {
            self.fx = None;
        }
        for c in self.children.iter_mut() {
            c.unload();
        }
    }

    /// (has a plugin that is on, all of those sleep)
    fn sleeping(&self) -> (bool, bool) {
        if !self.on {
            return (false, true);
        }
        if self.is_plugin() {
            return (true, self.nap.asleep);
        }
        self.children.iter().map(Slot::sleeping).fold((false, true), |a, b| (a.0 | b.0, a.1 & b.1))
    }

    /// Whether a step just switched on keeps waiting, dry, for a plugin in it
    /// that is still loading. A loading plugin passes the sound untouched,
    /// so fading a rack in early plays its other steps on the wrong sound
    /// (a resonator and a 36 dB clipper on the bare input instead of on the
    /// noise plugin ahead of them). Ableton has every device loaded before
    /// a rack is switched on; here the step waits, then fades in. A plugin
    /// that never loads is given up on after `READY_MAX_S`.
    fn waits(&mut self, frames: usize, step: f32) -> bool {
        // `step` is one 10 ms fade, so 100 / step is the sample rate.
        let max = (READY_MAX_S * 100.0 / step.max(f32::MIN_POSITIVE)) as u64;
        if self.waited >= max || !self.warming() {
            return false;
        }
        self.waited += frames as u64;
        true
    }

    /// A step that is on but still loading. Every step is asked, so each one
    /// that just finished picks up its runner.
    fn warming(&mut self) -> bool {
        if !self.on {
            return false;
        }
        match &mut self.fx {
            Some(fx) => fx.warming(),
            None => self.children.iter_mut().fold(false, |w, c| c.warming() | w),
        }
    }

    fn reduction(&self) -> f32 {
        if self.level <= 0.0 {
            return 0.0;
        }
        match &self.fx {
            Some(fx) => fx.reduction(),
            None => self.children.iter().map(Slot::reduction).fold(0.0, f32::max),
        }
    }

    /// Frames this step holds the sound back, scaled by how far its 10 ms
    /// crossfade has got. At full level it reports its whole delay; while
    /// fading in or out the reported delay follows the fade, so delay
    /// compensation moves with the sound instead of stepping by the whole
    /// amount in the block the switch flips. A step at level 0 only listens,
    /// so it reports 0.
    fn latency_samples(&self) -> u32 {
        let raw = match &self.fx {
            Some(fx) => fx.latency_samples(),
            None => self.children.iter().fold(0u32, |a, c| a.saturating_add(c.latency_samples())),
        };
        (raw as f32 * self.level.clamp(0.0, 1.0)).round() as u32
    }

    /// Start built-in effects fresh after a blow-up. Plugins keep going.
    fn reset(&mut self, rate: f32, ch: usize) {
        // A device that only shows the sound has nothing to clear, and the
        // window is watching this very copy of it.
        if self.fx.as_ref().is_some_and(|f| f.tap().is_none()) {
            if let Some(fx) = effects::make(&self.kind, rate, ch) {
                self.fx = Some(fx);
            }
        }
        for c in self.children.iter_mut() {
            c.reset(rate, ch);
        }
    }
}

/// The slot at `path` (indexes into nested groups), if it is still there.
fn slot_at_mut<'a>(slots: &'a mut [Slot], path: &[usize]) -> Option<&'a mut Slot> {
    let (first, rest) = path.split_first()?;
    let s = slots.get_mut(*first)?;
    if rest.is_empty() {
        Some(s)
    } else {
        slot_at_mut(&mut s.children, rest)
    }
}

/// The impulse the latency probe plays, and what counts as it coming out (a
/// limiter may scale it a little).
const PROBE_LEVEL: f32 = 1.0;
const PROBE_FLOOR: f32 = 1e-3;

/// Play every step as its switch says, not as its fade stands: the probe needs
/// an on step at full level and an off step silent. Only for a chain that has
/// never run (all levels 0), which `unpin_levels` gives back.
fn pin_levels(slots: &mut [Slot]) {
    for s in slots {
        s.level = if s.on { 1.0 } else { 0.0 };
        pin_levels(&mut s.children);
    }
}

fn unpin_levels(slots: &mut [Slot]) {
    for s in slots {
        s.level = 0.0;
        unpin_levels(&mut s.children);
    }
}

/// Forget every sidechain pick handed to these slots, groups included. A
/// sync runs it after the picks are rebuilt, so a pick removed from the
/// file stops ducking from the next block on.
fn clear_sc(slots: &mut [Slot]) {
    for s in slots {
        s.sc.clear();
        clear_sc(&mut s.children);
    }
}

/// The first switched-on plugin step (both kinds), looking into groups in
/// order, with `instruments_only` keeping to steps the scan calls an
/// instrument. Switched-off steps and groups are skipped, ancestors
/// included: Live does not route notes to a deactivated device.
fn find_instrument_path(slots: &[Slot], anc_on: bool, instruments_only: bool) -> Option<Vec<usize>> {
    for (i, s) in slots.iter().enumerate() {
        let on = anc_on && s.on;
        if on && (s.kind == "plugin" || s.kind == "vst2") && (!instruments_only || s.instrument) && s.fx.is_some() {
            return Some(vec![i]);
        }
        if let Some(mut p) = find_instrument_path(&s.children, on, instruments_only) {
            let mut path = vec![i];
            path.append(&mut p);
            return Some(path);
        }
    }
    None
}

/// The instrument a MIDI track plays: the first switched-on step the scan
/// calls an instrument, looking into groups in order. When nothing is
/// classified (an old file, a plugin the scan has not seen), the first
/// switched-on plugin step plays instead, as before.
fn first_instrument(slots: &mut [Slot]) -> Option<&mut Slot> {
    // Two passes over the tree (instruments first, then any plugin step),
    // each found immutably as a slot path; the mutable borrow is taken
    // once, along that path. Searching mutably twice cannot be expressed:
    // the first search's borrow would still be live in the fallback.
    let path = find_instrument_path(slots, true, true).or_else(|| find_instrument_path(slots, true, false))?;
    let last = path.len() - 1;
    let mut level: &mut [Slot] = slots;
    for (depth, &idx) in path.iter().enumerate() {
        let slot = &mut level[idx];
        if depth == last {
            return Some(slot);
        }
        level = &mut slot.children;
    }
    None
}

/// One route's running copy of a chain.
pub struct Chain {
    pub name: String,
    rate: f32,
    /// The name as the bank looks it up.
    low: String,
    ch: usize,
    version: u64,
    /// The bank version whose edit these slots were built from (0: none).
    rev: u64,
    slots: Vec<Slot>,
    /// Every sidechain pick in this chain (place, strip id, post-fader?),
    /// rebuilt with the slots on each sync.
    sc_wants: Vec<(Vec<usize>, String, bool)>,
    step: f32,
    meter_in: f32,
    meter_out: f32,
    found: bool,
    /// How long a block of this chain usually takes, in ms (the mixer keeps it).
    pub cost: f32,
    /// Set once every plugin in the chain has loaded. Until then the strip is
    /// held silent, so a new session never plays the bare sound first.
    warmed: bool,
    /// Frames held silent so far, to give up on a plugin that never loads.
    held: u64,
    /// The strip's level after a hold: 0 while held, then up to 1.
    gate: f32,
    /// A blow-up has been reported once for this chain.
    blowup_warned: bool,
    /// Some plugin, switched off or in an off group, was left unloaded.
    parked: bool,
    /// Switched-off plugins load too. Set once the strip has warmed up, so a
    /// start-up only waits for what plays, and every rack switched on later
    /// already has its plugins, with their saved sound, ready (as in Ableton).
    load_parked: bool,
    /// "Unload when switched off" as this chain last saw it.
    unload_off: bool,
    /// Devices whose settings another device is moving.
    moved: Vec<Moved>,
}

/// One device whose settings an LFO, Envelope Follower or Shaper moves.
struct Moved {
    path: Vec<usize>,
    now: Vec<f32>,
    by: Vec<Mover>,
}

struct Mover {
    out: Arc<etcher_fx::modulate::Drive>,
    /// Which setting, by its place in the catalogue.
    i: usize,
    p: catalogue::P,
    min: f32,
    max: f32,
}

/// Where a step sits, and its settings.
fn place_of<'a>(effects: &'a [EffectCfg], id: &str, at: &mut Vec<usize>) -> Option<&'a EffectCfg> {
    for (i, e) in effects.iter().enumerate() {
        at.push(i);
        if e.id == id {
            return Some(e);
        }
        if let Some(found) = place_of(&e.effects, id, at) {
            return Some(found);
        }
        at.pop();
    }
    None
}

/// Every setting the switched-on movers in `effects` reach.
fn wire(all: &[EffectCfg], effects: &[EffectCfg], slots: &[Slot], out: &mut Vec<Moved>) {
    for (e, s) in effects.iter().zip(slots).filter(|(e, _)| e.on) {
        wire(all, &e.effects, &s.children, out);
        if e.maps.is_empty() {
            continue;
        }
        let Some(drive) = s.fx.as_ref().and_then(|f| f.drive()) else { continue };
        for map in &e.maps {
            let mut path = Vec::new();
            let Some(step) = place_of(all, &map.step, &mut path) else { continue };
            let Some(k) = catalogue::find(&step.kind) else { continue };
            let Some(i) = k.params.iter().position(|p| p.id == map.param) else { continue };
            let mover = Mover { out: drive.clone(), i, p: k.params[i], min: map.min, max: map.max };
            match out.iter_mut().find(|m| m.path == path) {
                Some(m) => m.by.push(mover),
                None => out.push(Moved { path, now: step.values(), by: vec![mover] }),
            }
        }
    }
}

/// Whether any plugin step in these slots was left unloaded.
fn any_parked(slots: &[Slot]) -> bool {
    slots.iter().any(|s| ((s.kind == "plugin" || s.kind == "vst2") && s.fx.is_none()) || any_parked(&s.children))
}

/// The chain name a browser preview runs under. It is never in effects.json,
/// so nothing about a preview can be saved by accident.
pub const PREVIEW: &str = "__preview";

/// How long a chain fades in once its plugins have loaded.
const FADE_IN_S: f32 = 0.25;
/// The longest a chain waits for its plugins before it plays without them.
const HOLD_MAX_S: f32 = 60.0;

impl Chain {
    pub fn new(name: &str, rate: u32, ch: usize) -> Self {
        Self {
            name: name.into(),
            low: name.to_lowercase(),
            rate: rate as f32,
            ch: ch.max(1),
            version: 0,
            rev: 0,
            slots: Vec::new(),
            sc_wants: Vec::new(),
            step: 1.0 / (rate as f32 * 0.01).max(1.0),
            meter_in: 0.0,
            meter_out: 0.0,
            found: false,
            cost: 0.0,
            warmed: false,
            held: 0,
            gate: 1.0,
            blowup_warned: false,
            parked: false,
            load_parked: false,
            unload_off: plugin_unload_off(),
            moved: Vec::new(),
        }
    }

    /// Put what the movers say onto the settings they reach. Building the
    /// chain has just put every setting back to its own value, so a mover
    /// that was switched off or removed leaves nothing behind.
    fn steer(&mut self) {
        for m in &mut self.moved {
            let mut changed = false;
            for by in &m.by {
                let at = by.out.value();
                if !at.is_finite() {
                    continue;
                }
                let v = by.p.clamp(etcher_fx::modulate::between(by.p.min, by.p.max, by.min, by.max, at));
                changed |= m.now[by.i] != v;
                m.now[by.i] = v;
            }
            if changed {
                if let Some(fx) = slot_at_mut(&mut self.slots, &m.path).and_then(|s| s.fx.as_mut()) {
                    fx.set(&m.now);
                }
            }
        }
    }

    /// Whether this block is held silent. Only a fresh chain holds: editing a
    /// running chain never mutes it. Bypass plays the bare sound on purpose,
    /// so it never holds.
    fn holding(&mut self, bypass: bool, frames: usize) -> bool {
        if self.warmed {
            return false;
        }
        // Never synced yet (the app was mid-save): nothing is known, so wait.
        let busy = self.version == 0 || self.slots.iter_mut().fold(false, |w, s| s.warming() | w);
        if !busy {
            self.warmed = true;
            return false;
        }
        if bypass {
            return false;
        }
        if self.held as f32 >= HOLD_MAX_S * self.rate {
            self.warmed = true;
            crate::applog::try_warn("plugins", format!("Effects in \"{}\" took over a minute to load, so that strip plays without them until they do.", self.name));
            return false;
        }
        self.held += frames as u64;
        true
    }

    /// Silence a held block; after a hold, fade the strip back in.
    fn gate(&mut self, buf: &mut [f32], hold: bool) {
        if hold {
            buf.fill(0.0);
            self.gate = 0.0;
            return;
        }
        if self.gate >= 1.0 {
            return;
        }
        let up = 1.0 / (self.rate * FADE_IN_S).max(1.0);
        for fr in buf.chunks_mut(self.ch) {
            self.gate = (self.gate + up).min(1.0);
            // Squared, so the start of the fade is gentle.
            let g = self.gate * self.gate;
            for x in fr.iter_mut() {
                *x *= g;
            }
        }
    }

    /// False when effects.json has no chain by this name.
    pub fn found(&self) -> bool {
        self.found
    }

    /// Catch up with effects.json. May load plugins, so the mix thread calls
    /// it before handing the chain to a worker.
    pub fn sync(&mut self, bank: &Bank) {
        let v = bank.version();
        // Once the strip plays, wake the plugins it parked: one rebuild
        // with nothing changed but that.
        let wake = self.warmed && self.parked && !self.load_parked;
        // The setting went back to keeping them ready: load them again.
        let unload_off = plugin_unload_off();
        let wake = wake || (self.unload_off && !unload_off && self.warmed);
        if v == self.version && !wake {
            self.unload_off = unload_off;
            return;
        }
        // While an edit is landing, keep playing the old chain and look again
        // next block.
        let Some(ready) = bank.try_ready(&self.low) else { return };
        let prev = self.version;
        self.version = v;
        // An edit to another chain changes nothing here.
        let rev = ready.as_ref().map_or(0, |r| r.rev);
        if prev != 0 && rev == self.rev && self.found == ready.is_some() && !wake {
            return;
        }
        self.unload_off = unload_off;
        if wake {
            self.load_parked = true;
        }
        let edited = prev != 0 && rev != self.rev;
        self.rev = rev;
        self.found = ready.is_some();
        let effects = ready.as_ref().map_or(&[][..], |r| &r.effects);
        let old = std::mem::take(&mut self.slots);
        self.slots = self.build(effects, old, &[], true);
        self.moved.clear();
        wire(effects, effects, &self.slots, &mut self.moved);
        self.steer();
        self.parked = any_parked(&self.slots);
        self.sc_wants.clear();
        if let Some(r) = &ready {
            self.sc_wants.extend_from_slice(&r.sc_wants);
        }
        // No kept slot may still hold last block's sidechain sound: a pick
        // this sync removed (or moved) must not keep ducking.
        clear_sc(&mut self.slots);
        // A chain change can orphan notes on a kept instrument (the step
        // moved, was replaced, or its sound was edited); the rescue ends
        // them. Harmless on a fresh plugin, and skipped on the first sync,
        // when nothing has played yet, and on a wake, which changes nothing
        // that plays.
        if edited {
            if let Some(fx) = first_instrument(&mut self.slots).and_then(|s| s.fx.as_mut()) {
                fx.midi(&crate::miditrack::all_notes_off_events());
            }
        }
    }

    /// Build this chain straight from a list, without the bank: the browser
    /// preview's way in. Running steps are kept where they match, as in `sync`.
    pub fn build_direct(&mut self, effects: &[EffectCfg]) {
        let mut v = effects.to_vec();
        resolve_macros(&mut v);
        let old = std::mem::take(&mut self.slots);
        self.slots = self.build(&v, old, &[], true);
        self.moved.clear();
        wire(&v, &v, &self.slots, &mut self.moved);
        self.steer();
        self.sc_wants.clear();
        let mut at = Vec::new();
        sc_collect(&v, &mut at, &mut self.sc_wants);
        clear_sc(&mut self.slots);
        self.version = 1;
        self.found = true;
    }

    /// False before the first build and after a blow-up dropped the steps.
    pub fn built(&self) -> bool {
        self.version != 0
    }

    /// `live` is false inside a switched-off group. A plugin that is off, or
    /// sits in an off group, is not loaded at first, so a start-up only waits
    /// for what plays. Once the strip has warmed up, `load_parked` loads the
    /// rest in the background, so switching a rack on is instant and plays
    /// its saved sound at once. Once loaded a plugin stays loaded.
    fn build(&self, cfgs: &[EffectCfg], old: Vec<Slot>, at: &[usize], live: bool) -> Vec<Slot> {
        let mut old: Vec<Option<Slot>> = old.into_iter().map(Some).collect();
        // First claim every running slot by its own id, wherever it now sits.
        // Doing all the id claims before any fallback below means a new step
        // of the same kind can never take a slot that its owner, later in the
        // list, is about to claim by id.
        let mut kept: Vec<Option<Slot>> = (0..cfgs.len()).map(|_| None).collect();
        for (i, e) in cfgs.iter().enumerate() {
            if e.id.trim().is_empty() {
                continue;
            }
            kept[i] = old
                .get_mut(i)
                .and_then(|s| s.take_if(|s| s.id == e.id && s.key == e.identity()))
                .or_else(|| old.iter_mut().find(|s| s.as_ref().is_some_and(|s| s.id == e.id && s.key == e.identity())).and_then(Option::take));
        }
        let mut out = Vec::with_capacity(cfgs.len());
        for (i, e) in cfgs.iter().enumerate() {
            let key = e.identity();
            let mut path = at.to_vec();
            path.push(i);
            // Keep an effect's running state when it stays in the same place, or when it only
            // moved: a reorder must not restart every plug-in after the one that moved. Steps
            // with no id (an old file) fall back to the kind-shaped name; a step with an id of
            // its own never takes a slot that has a different one, even at the same place, so a
            // replacement starts fresh instead of stealing the sound of the step it replaced.
            let legacy = old
                .get_mut(i)
                .and_then(|s| s.take_if(|s| s.key == key && (e.id.trim().is_empty() || s.id.trim().is_empty())))
                .or_else(|| {
                    if e.id.trim().is_empty() {
                        old.iter_mut().find(|s| s.as_ref().is_some_and(|s| s.key == key)).and_then(Option::take)
                    } else {
                        None
                    }
                });
            let mut slot = match kept[i].take().or(legacy) {
                Some(s) => s,
                None => {
                    let fx: Option<Box<dyn Effect>> = if e.is_group() || ((e.is_plugin() || e.is_vst2()) && !self.loads(e, live)) {
                        None
                    } else if e.is_plugin() || e.is_vst2() {
                        Some(self.load_plugin(e, &path))
                    } else {
                        // A kind with no constructor keeps its slot, passing
                        // the sound through: dropping it would shift every
                        // later slot's place in the chain.
                        Some(effects::make(&e.kind, self.rate, self.ch).unwrap_or_else(|| Box::new(PassThrough)))
                    };
                    Slot { id: e.id.clone(), key: key.clone(), kind: e.kind.clone(), fx, children: Vec::new(), instrument: e.instrument, on: false, level: 0.0, dry: Vec::new(), sc: Vec::new(), waited: 0, nap: Nap::default() }
                }
            };
            slot.id = e.id.clone();
            slot.key = key.clone();
            slot.kind = e.kind.clone();
            if (e.is_plugin() || e.is_vst2()) && slot.fx.is_none() && self.loads(e, live) {
                slot.fx = Some(self.load_plugin(e, &path));
            }
            if e.is_group() {
                let kids = std::mem::take(&mut slot.children);
                slot.children = self.build(&e.effects, kids, &path, live && e.on);
            } else if let Some(fx) = &mut slot.fx {
                if !e.is_plugin() && !e.is_vst2() {
                    fx.set(&e.values());
                }
                fx.configure(e, &path);
            }
            if let Some(tap) = slot.fx.as_ref().and_then(|f| f.tap()) {
                let step = if e.id.is_empty() { path.iter().map(usize::to_string).collect::<Vec<_>>().join(".") } else { e.id.clone() };
                screens::list(&self.name, &step, &tap);
            }
            if let Some(d) = slot.fx.as_ref().and_then(|f| f.drive()) {
                let step = if e.id.is_empty() { path.iter().map(usize::to_string).collect::<Vec<_>>().join(".") } else { e.id.clone() };
                screens::list_move(&self.name, &step, &d);
            }
            slot.on = e.on;
            slot.instrument = e.instrument;
            // A changed setting may well be one that sounds.
            slot.wake();
            out.push(slot);
        }
        out
    }

    /// Whether a plugin step is loaded now (see `build`).
    fn loads(&self, e: &EffectCfg, live: bool) -> bool {
        (self.load_parked && !self.unload_off) || (live && e.on)
    }

    fn load_plugin(&self, e: &EffectCfg, path: &[usize]) -> Box<dyn Effect> {
        #[cfg(test)]
        if e.name == "test-plug" {
            return Box::new(crate::session::bench::TestPlug::new());
        }
        if e.is_plugin() {
            Box::new(crate::vst3::live::PluginFx::new(&self.name, path, e, self.rate, self.ch))
        } else {
            Box::new(crate::vst2::live::Vst2Fx::new(&self.name, path, e, self.rate, self.ch))
        }
    }

    /// For an offline render: wait in real time (up to `max`) for every plugin to load, so the
    /// render never burns through the hold and comes out silent or dry. Returns false on a timeout.
    pub fn wait_ready(&mut self, bank: &Bank, max: std::time::Duration) -> bool {
        let t = std::time::Instant::now();
        loop {
            self.sync(bank);
            let busy = self.version == 0 || self.slots.iter_mut().fold(false, |w, s| s.warming() | w);
            if !busy || t.elapsed() >= max {
                self.warmed = true;
                return !busy;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    pub fn process(&mut self, bank: &Bank, buf: &mut [f32]) {
        self.sync(bank);
        self.run(buf, bank.bypass.load(Ordering::Relaxed));
    }

    /// The sound work alone, after `sync`. Safe to run on any thread.
    pub fn run(&mut self, buf: &mut [f32], bypass: bool) {
        self.meter_in = self.meter_in.max(buf.iter().fold(0f32, |m, x| m.max(x.abs())));
        let (ch, step) = (self.ch, self.step);
        let hold = self.holding(bypass, buf.len() / ch);
        self.steer();
        for s in self.slots.iter_mut() {
            s.run(buf, ch, step, bypass);
        }
        if buf.iter().any(|x| !x.is_finite()) {
            // Something blew up: start every effect fresh and drop this block.
            if !self.blowup_warned {
                self.blowup_warned = true;
                crate::applog::try_warn("effects", format!("Effects in \"{}\" blew up, so that block was silenced and every step restarted.", self.name));
            }
            for s in self.slots.iter_mut() {
                s.reset(self.rate, ch);
            }
            self.version = 0;
            buf.fill(0.0);
        }
        self.gate(buf, hold);
        self.meter_out = self.meter_out.max(buf.iter().fold(0f32, |m, x| m.max(x.abs())));
    }

    /// Like `process`, for a MIDI track: `events` go to the chain's first
    /// plugin (the instrument) and `buf` is the silence it plays into.
    pub fn process_midi(&mut self, bank: &Bank, buf: &mut [f32], events: &[crate::miditrack::Timed]) {
        self.feed_midi(bank, events);
        self.process(bank, buf);
    }

    /// Hand one block of sidechain sound to the effect at `path`, before its
    /// chain runs (on the mix thread, like `feed_midi`).
    pub fn arm_sidechain(&mut self, path: &[usize], buf: &[f32]) {
        if let Some(s) = slot_at_mut(&mut self.slots, path) {
            s.sc.clear();
            s.sc.extend_from_slice(buf);
        }
    }

    /// Hand every sidechain pick in this chain its tap for this block, from
    /// the mixer's pre-effects (`pre`) and post-fader (`post`) captures. A
    /// pick whose source is gone gets an empty buffer, which the effect
    /// reads as "listen to yourself".
    pub fn arm_sidechains(&mut self, pre: &std::collections::HashMap<String, Vec<f32>>, post: &std::collections::HashMap<String, Vec<f32>>) {
        for (path, src, is_post) in &self.sc_wants {
            let buf: &[f32] = (if *is_post { post } else { pre }).get(src).map(|v| v.as_slice()).unwrap_or(&[]);
            if let Some(s) = slot_at_mut(&mut self.slots, path) {
                s.sc.clear();
                s.sc.extend_from_slice(buf);
            }
        }
    }

    /// Hand a MIDI track's notes for the next block to its instrument. The
    /// plugin keeps them until its next `run`, which may be on a worker.
    pub fn feed_midi(&mut self, bank: &Bank, events: &[crate::miditrack::Timed]) {
        self.sync(bank);
        // While the chain is still loading its plugins, notes spent on the
        // warming instrument would sound late or not at all, and their
        // offs could strand: the rescue goes instead, so the first block
        // after the hold starts clean. The same peek `wait_ready` uses,
        // without `holding()`'s held/warmed/gate bookkeeping.
        let warming = self.version == 0 || self.slots.iter_mut().fold(false, |w, s| s.warming() | w);
        if let Some(s) = first_instrument(&mut self.slots) {
            if !events.is_empty() {
                s.wake();
            }
            let Some(fx) = &mut s.fx else { return };
            if warming {
                fx.midi(&crate::miditrack::all_notes_off_events());
            } else {
                fx.midi(events);
            }
        }
    }

    /// Whether the chain has a plugin step to play (used by the track's status).
    pub fn has_instrument(&mut self, bank: &Bank) -> bool {
        self.sync(bank);
        first_instrument(&mut self.slots).is_some()
    }

    /// Total frames this chain holds the sound back, read live (plug-in
    /// atomics and lookahead knobs change between syncs). Call only on the
    /// mix thread at a stage boundary, never while a worker runs this chain.
    pub fn latency_samples(&self) -> u32 {
        self.slots.iter().fold(0u32, |a, s| a.saturating_add(s.latency_samples()))
    }

    /// Whether any step here is a plug-in, loaded or not, groups included.
    /// The latency probe skips these chains: running a plug-in just to
    /// measure it risks a hang and leaves its state dirty.
    pub fn has_plugins(&self) -> bool {
        fn any(slots: &[Slot]) -> bool {
            slots.iter().any(|s| s.kind == "plugin" || s.kind == "vst2" || any(&s.children))
        }
        any(&self.slots)
    }

    /// Frames this chain really holds the sound back, measured by playing one
    /// impulse through it and finding the first frame out. `Some(0)` is a chain
    /// that passes the sound at once; `None` is a failed probe: nothing came
    /// out within `frames`, or it came out after `max` - a failed probe never
    /// reads as a huge delay.
    ///
    /// It runs the chain once, so only call it on a chain that has never
    /// played (a fresh build, every step at level 0), then `rearm_after_probe`
    /// before it plays. Off steps are measured as off, on steps at full level,
    /// whatever their fade is doing.
    pub fn probe_latency(&mut self, frames: usize, max: u32) -> Option<u32> {
        let ch = self.ch.max(1);
        if frames == 0 || self.slots.is_empty() {
            return None;
        }
        let step = self.step;
        let mut buf = vec![0.0f32; frames * ch];
        for x in buf.iter_mut().take(ch) {
            *x = PROBE_LEVEL;
        }
        pin_levels(&mut self.slots);
        for s in self.slots.iter_mut() {
            s.run(&mut buf, ch, step, false);
        }
        unpin_levels(&mut self.slots);
        let lag = (0..frames).find(|f| buf[f * ch..f * ch + ch].iter().any(|x| x.abs() > PROBE_FLOOR))? as u32;
        (lag <= max).then_some(lag)
    }

    /// Put a chain back to a fresh, silent state after `probe_latency`: every
    /// step's fade starts from 0 again, its effect state is rebuilt (plug-in
    /// instances are kept, as `reset` always keeps them) and the settings are
    /// reloaded from the bank at once, so the next block plays the real chain
    /// with nothing of the probe left in it.
    pub fn rearm_after_probe(&mut self, bank: &Bank) {
        for s in self.slots.iter_mut() {
            s.reset(self.rate, self.ch);
        }
        unpin_levels(&mut self.slots);
        self.version = 0;
        self.sync(bank);
    }

    /// Tests only: swap in these steps, always on, and pin the chain to the
    /// bank's current version so `sync` leaves them alone. Lets a mixer test
    /// drive a fake instrument without a real plug-in.
    #[cfg(test)]
    pub fn test_slots(&mut self, bank: &Bank, steps: Vec<(Box<dyn Effect>, bool)>) {
        self.slots = steps
            .into_iter()
            .map(|(fx, instrument)| Slot {
                id: String::new(),
                key: "test".into(),
                kind: if instrument { "plugin".into() } else { "test".into() },
                fx: Some(fx),
                children: Vec::new(),
                instrument,
                on: true,
                level: 1.0,
                dry: Vec::new(),
                sc: Vec::new(),
                waited: 0,
                nap: Nap::default(),
            })
            .collect();
        self.version = bank.version();
    }

    /// Meters since the last call; they then fall back so the next read is fresh.
    pub fn take_live(&mut self) -> ChainLive {
        let mut l = ChainLive::default();
        self.take_live_into(&mut l);
        l
    }

    /// `take_live` into an existing value, reusing what it already holds.
    pub fn take_live_into(&mut self, l: &mut ChainLive) {
        if l.chain != self.name {
            l.chain.clear();
            l.chain.push_str(&self.name);
        }
        l.input = self.meter_in.min(2.0);
        l.output = self.meter_out.min(2.0);
        l.reduction.clear();
        l.reduction.extend(self.slots.iter().map(Slot::reduction));
        l.latency_ms.clear();
        let to_ms = 1000.0 / self.rate.max(1.0);
        l.latency_ms.extend(self.slots.iter().map(|s| s.latency_samples() as f32 * to_ms));
        l.cost_ms.clear();
        l.cost_ms.extend(self.slots.iter().map(|s| s.nap.cost));
        l.asleep.clear();
        l.asleep.extend(self.slots.iter().map(|s| s.sleeping() == (true, true)));
        self.meter_in *= 0.7;
        self.meter_out *= 0.7;
    }
}

/// Flush tiny numbers to zero on this thread so quiet tails never slow the
/// processor down. It sets the flags for the rest of the thread's life and
/// never puts the old flags back, so only ever call it on Etcher's own
/// worker threads, never around code that expects its own settings.
pub fn flush_denormals() {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        let mut csr: u32 = 0;
        std::arch::asm!("stmxcsr [{}]", in(reg) &mut csr, options(nostack));
        csr |= 0x8040;
        std::arch::asm!("ldmxcsr [{}]", in(reg) &csr, options(nostack));
    }
}

/// The scoped form, for code that must not leak the flags: it saves the
/// thread's MXCSR, sets flush-to-zero and denormals-are-zero, and puts the
/// saved flags back when dropped. Plugin process calls that run on a
/// thread with its own expectations belong inside one of these; Etcher's
/// own worker threads use `flush_denormals` instead.
#[allow(dead_code)]
pub struct DenormalGuard {
    saved: u32,
}

#[allow(dead_code)]
impl DenormalGuard {
    pub fn new() -> Self {
        let mut saved: u32 = 0;
        #[cfg(target_arch = "x86_64")]
        unsafe {
            std::arch::asm!("stmxcsr [{}]", in(reg) &mut saved, options(nostack));
            let csr = saved | 0x8040;
            std::arch::asm!("ldmxcsr [{}]", in(reg) &csr, options(nostack));
        }
        Self { saved }
    }
}

impl Drop for DenormalGuard {
    fn drop(&mut self) {
        #[cfg(target_arch = "x86_64")]
        unsafe {
            std::arch::asm!("ldmxcsr [{}]", in(reg) &self.saved, options(nostack));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_watcher_hears_real_changes_but_not_restores() {
        let bank = Bank::new(seed(), None);
        let seen = Arc::new(std::sync::Mutex::new(Vec::<(FxFile, FxFile)>::new()));
        let s2 = Arc::clone(&seen);
        bank.on_change(Box::new(move |a, b| s2.lock().unwrap().push((a.clone(), b.clone()))));
        let before = bank.snapshot();
        bank.update(|f| {
            f.chains[0].about = "changed".into();
            Ok(())
        })
        .unwrap();
        bank.update(|_| Ok(())).unwrap();
        assert_eq!(seen.lock().unwrap().len(), 1, "a change that changes nothing is not a step");
        assert_eq!(seen.lock().unwrap()[0].0, before);
        let v = bank.version();
        let replaced = bank.restore(before.clone()).unwrap();
        assert_eq!(replaced.chains[0].about, "changed");
        assert_eq!(bank.snapshot(), before);
        assert!(bank.version() > v, "running chains must see the restore");
        assert_eq!(seen.lock().unwrap().len(), 1, "undo's own restore is not a new step");
    }

    fn tone(n: usize, ch: usize) -> Vec<f32> {
        (0..n * ch).map(|i| ((i / ch) as f32 * 0.05).sin() * 0.3).collect()
    }

    fn chain_named(name: &str) -> ChainCfg {
        ChainCfg { name: name.into(), about: String::new(), effects: vec![] }
    }

    #[test]
    fn pinned_chains_survive_preset_and_save() {
        let old = vec![chain_named("Voice"), chain_named("Mic (Ableton)"), chain_named("HD 650 return (Ableton)")];
        // A preset that carries none of them: the Ableton chains come back.
        let got = keep_pinned(&old, vec![chain_named("Talk")]);
        assert_eq!(got.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), vec!["Mic (Ableton)", "HD 650 return (Ableton)", "Talk"]);
        // A save that carries them: nothing is added or reordered.
        let same = vec![chain_named("Mic (Ableton)"), chain_named("Voice"), chain_named("HD 650 return (Ableton)")];
        assert_eq!(keep_pinned(&old, same.clone()), same);
        // A chain merely styled after Ableton is not pinned.
        assert!(!pinned("Ableton tips"));
        assert!(pinned(" Mic (Ableton) "));
        // A pinned chain renamed only by case is still there: the incoming
        // copy is kept, and the old one is not put back beside it.
        let old = vec![chain_named("Mic (Ableton)")];
        let got = keep_pinned(&old, vec![chain_named("mic (ableton)"), chain_named("Talk")]);
        assert_eq!(got.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), vec!["mic (ableton)", "Talk"]);
    }

    #[test]
    fn seed_is_valid_and_round_trips() {
        let f = seed();
        f.check().unwrap();
        assert_eq!(f.presets.len(), 5);
        assert_eq!(f.chain("voice").unwrap().effects.len(), 5);
        assert_eq!(f.chain("Fun rack").unwrap().effects.len(), 11);
        let j = serde_json::to_string(&f).unwrap();
        let back: FxFile = serde_json::from_str(&j).unwrap();
        assert_eq!(back, f);
    }

    #[test]
    fn check_catches_mistakes() {
        let mut f = seed();
        f.chains[0].effects[0].kind = "flanger-9000".into();
        assert!(f.check().is_err());
        let mut f = seed();
        f.chains[0].effects[0].params.insert("wobble".into(), 1.0);
        assert!(f.check().unwrap_err().contains("wobble"));
        let mut f = seed();
        f.chains.push(f.chains[0].clone());
        assert!(f.check().is_err());
        let mut f = seed();
        f.presets[1].key = "A".into();
        assert!(f.check().is_err());
    }

    #[test]
    fn values_fill_defaults_and_clamp() {
        let e = EffectCfg::new("limiter", true, "", &[("ceiling", 9.0)]);
        let v = e.values();
        assert_eq!(v.len(), 5);
        assert_eq!(v[1], 0.0);
        assert_eq!(v[0], 0.0);
    }

    #[test]
    fn chain_with_everything_off_passes_sound_untouched() {
        let mut f = seed();
        for e in &mut f.chains[0].effects {
            e.on = false;
        }
        let bank = Bank::new(f, None);
        let mut c = Chain::new("Voice", 48_000, 2);
        let src = tone(4800, 2);
        let mut v = src.clone();
        c.process(&bank, &mut v);
        assert_eq!(v, src);
    }

    #[test]
    fn bypass_fades_to_dry_and_edits_reach_running_chains() {
        let bank = Bank::new(seed(), None);
        let mut c = Chain::new("Fun rack", 48_000, 1);
        let src = tone(4800, 1);
        let mut v = src.clone();
        c.process(&bank, &mut v);
        assert_eq!(v, src, "fun rack starts all off");
        bank.update(|f| {
            let fun = f.chains.iter_mut().find(|c| c.name == "Fun rack").unwrap();
            fun.effects[10].on = true;
            Ok(())
        })
        .unwrap();
        let mut v = src.clone();
        c.process(&bank, &mut v);
        assert_ne!(v, src, "turning the shredder on changes the sound");
        bank.bypass.store(true, Ordering::Relaxed);
        let mut v = src.clone();
        c.process(&bank, &mut v); // fades out over 10 ms
        let mut v = src.clone();
        c.process(&bank, &mut v);
        assert_eq!(v, src, "bypass is fully dry once faded");
    }

    #[test]
    fn old_effects_files_still_load_and_save_the_same() {
        let old = r#"{"chains":[{"name":"Voice","effects":[{"kind":"gate","on":true,"params":{"open":-40.0}}]}],"presets":[]}"#;
        let f: FxFile = serde_json::from_str(old).unwrap();
        f.check().unwrap();
        let j = serde_json::to_string(&f).unwrap();
        assert!(!j.contains("uid") && !j.contains("\"effects\":[]") && !j.contains("state"), "{j}");
        assert_eq!(serde_json::from_str::<FxFile>(&j).unwrap(), f);
    }

    #[test]
    fn sidechain_pick_round_trips_and_only_fits_comp_and_gate() {
        let j = r#"{"chains":[{"name":"Voice","effects":[{"kind":"gate","on":true,"sc_src":"t3","sc_post":false},{"kind":"tube-compressor","on":true,"sc_src":"voice"}]}],"presets":[]}"#;
        let f: FxFile = serde_json::from_str(j).unwrap();
        f.check().unwrap();
        assert_eq!(f.chains[0].effects[0].sc_src, "t3");
        assert!(!f.chains[0].effects[0].sc_post);
        assert!(f.chains[0].effects[1].sc_post, "post-fader is the default when left out");
        let out = serde_json::to_string(&f).unwrap();
        assert!(out.contains("\"sc_src\":\"t3\"") && out.contains("\"sc_post\":false"), "{out}");
        assert_eq!(serde_json::from_str::<FxFile>(&out).unwrap(), f);
        // No pick in the file, none appears on the way out (old files stay put).
        let old = r#"{"chains":[{"name":"Voice","effects":[{"kind":"gate","on":true}]}],"presets":[]}"#;
        let g: FxFile = serde_json::from_str(old).unwrap();
        let out = serde_json::to_string(&g).unwrap();
        assert!(!out.contains("sc_src") && !out.contains("sc_post"), "{out}");
        assert_eq!(serde_json::from_str::<FxFile>(&out).unwrap(), g);
        // A pick on anything else is a hand-edited file mistake.
        let mut bad = f.clone();
        bad.chains[0].effects[0].kind = "volume".into();
        assert!(bad.check().is_err(), "sc_src on volume must fail");
        let mut bad = g.clone();
        bad.chains[0].effects[0].kind = "volume".into();
        bad.chains[0].effects[0].sc_post = false;
        assert!(bad.check().is_err(), "even sc_post alone on volume must fail");
    }

    #[test]
    fn groups_and_plugins_are_checked() {
        let j = r#"{"chains":[{"name":"Mic","effects":[
            {"kind":"group","label":"Rack","on":true,"effects":[
                {"kind":"plugin","uid":"ED57BD725C60467EA64DD2F400758B6F","name":"Pro-Q 4","state":"AAEC","on":true},
                {"kind":"gate","on":true}
            ]}]}]}"#;
        let f: FxFile = serde_json::from_str(j).unwrap();
        f.check().unwrap();
        let mut bad = f.clone();
        bad.chains[0].effects[0].effects[0].uid = "nope".into();
        assert!(bad.check().is_err());
        let mut bad = f.clone();
        bad.chains[0].effects[0].effects[0].state = "!!!".into();
        assert!(bad.check().is_err());
        let mut bad = f.clone();
        bad.chains[0].effects[0].effects[1].params.insert("wobble".into(), 1.0);
        assert!(bad.check().is_err());
        let mut c = f.chains[0].clone();
        assert_eq!(effect_at(&mut c, &[0, 1]).unwrap().kind, "gate");
    }

    #[test]
    fn plugin_editor_state_follows_the_step_and_skips_a_replacement() {
        for (kind, uid, path) in [
            ("plugin", "ED57BD725C60467EA64DD2F400758B6F", ""),
            ("vst2", "123", r"C:\Plugins\Effect.dll"),
        ] {
            let mut first = EffectCfg::new(kind, true, "First copy", &[]);
            first.uid = uid.into();
            first.path = path.into();
            let mut second = first.clone();
            second.id = fresh_id();
            second.state = "AQ==".into();
            let first_key = PluginStep::new("Mic", &first).unwrap();
            let second_key = PluginStep::new("Mic", &second).unwrap();
            assert_ne!(first_key, second_key);
            let chain = ChainCfg { name: "Mic".into(), effects: vec![first, second], ..Default::default() };
            let bank = Bank::new(FxFile { chains: vec![chain], ..Default::default() }, None);

            bank.update(|f| {
                let effects = &mut f.chains[0].effects;
                let first = effects.remove(0);
                let mut rack = EffectCfg::new("group", true, "Rack", &[]);
                rack.effects.push(first);
                effects.push(rack);
                Ok(())
            })
            .unwrap();
            let moved = bank.chain("Mic").unwrap();
            assert_eq!(PluginStep::new("MIC", &moved.effects[1].effects[0]), Some(first_key.clone()));
            assert_eq!(PluginStep::new("Mic", &moved.effects[0]), Some(second_key));
            bank.update(|f| {
                first_key.effect_mut(f)?.state = "Ag==".into();
                Ok(())
            })
            .unwrap();
            let saved = bank.chain("Mic").unwrap();
            assert_eq!(saved.effects[0].state, "AQ==");
            assert_eq!(saved.effects[1].effects[0].state, "Ag==");

            bank.update(|f| {
                let effects = &mut f.chains[0].effects;
                let mut replacement = effects[0].clone();
                replacement.id = fresh_id();
                effects[1].effects[0] = replacement;
                Ok(())
            })
            .unwrap();
            let before = bank.snapshot();
            let err = bank.update(|f| {
                first_key.effect_mut(f)?.state = "Aw==".into();
                Ok(())
            });
            assert_eq!(err.unwrap_err(), "the step is gone");
            assert_eq!(bank.snapshot(), before);
        }
    }

    #[test]
    fn plugin_editor_key_requires_a_saved_id_and_the_original_plugin() {
        let legacy = EffectCfg { kind: "vst2".into(), uid: "123".into(), path: r"C:\Plugins\Effect.dll".into(), ..Default::default() };
        assert!(PluginStep::new("Mic", &legacy).is_none());
        let chain = ChainCfg { name: "Mic".into(), effects: vec![legacy], ..Default::default() };
        let bank = Bank::new(FxFile { chains: vec![chain], ..Default::default() }, None);
        let mut file = bank.snapshot();
        let key = PluginStep::new("Mic", &file.chains[0].effects[0]).unwrap();
        file.chains[0].effects[0].path.make_ascii_lowercase();
        assert!(key.effect_mut(&mut file).is_ok());

        let mut changed_path = file.clone();
        changed_path.chains[0].effects[0].path = r"C:\Plugins\Replacement.dll".into();
        assert!(key.effect_mut(&mut changed_path).is_err());
        let mut changed_uid = file.clone();
        changed_uid.chains[0].effects[0].uid = "456".into();
        assert!(key.effect_mut(&mut changed_uid).is_err());
        file.chains[0].effects[0].kind = "plugin".into();
        assert!(key.effect_mut(&mut file).is_err());
    }

    #[test]
    fn plugin_editor_cannot_save_after_set_replace_or_undo_with_the_same_step_id() {
        let mut plug = EffectCfg::new("plugin", true, "", &[]);
        plug.uid = "ED57BD725C60467EA64DD2F400758B6F".into();
        let step = PluginStep::new("Mic", &plug).unwrap();
        let chain = ChainCfg { name: "Mic".into(), effects: vec![plug], ..Default::default() };
        let bank = Bank::new(FxFile { chains: vec![chain], ..Default::default() }, None);
        let before = bank.snapshot();
        let (_, original) = bank.editor_chain("Mic").unwrap();

        bank.update(|f| {
            step.effect_mut(f)?.label = "Renamed while editing".into();
            Ok(())
        })
        .unwrap();
        bank.update_editor(original, |f| {
            step.effect_mut(f)?.state = "AQ==".into();
            Ok(())
        })
        .unwrap();
        bank.replace(|f| {
            step.effect_mut(f)?.state = "Ag==".into();
            Ok(())
        })
        .unwrap();
        let (_, loaded) = bank.editor_chain("Mic").unwrap();
        assert_ne!(loaded, original);
        assert!(bank.update_editor(original, |_| panic!("stale editor write")).is_err());
        assert_eq!(bank.chain("Mic").unwrap().effects[0].state, "Ag==");

        bank.restore(before).unwrap();
        let (restored, revision) = bank.editor_chain("Mic").unwrap();
        assert_ne!(revision, loaded);
        assert_eq!(PluginStep::new("Mic", &restored.effects[0]), Some(step.clone()));
        assert!(bank.update_editor(loaded, |_| panic!("stale editor write")).is_err());
        bank.update_editor(revision, |f| {
            step.effect_mut(f)?.state = "Aw==".into();
            Ok(())
        })
        .unwrap();
        assert_eq!(bank.chain("Mic").unwrap().effects[0].state, "Aw==");
    }

    #[test]
    fn a_group_switches_its_effects_together() {
        let mut f = seed();
        let shredder = f.chains[1].effects[10].clone();
        let mut on = shredder.clone();
        on.on = true;
        f.chains.push(ChainCfg { name: "G".into(), about: String::new(), effects: vec![crate::vst3::als::group("Rack", false, vec![on])] });
        let bank = Bank::new(f, None);
        let mut c = Chain::new("G", 48_000, 2);
        let src = tone(4800, 2);
        let mut v = src.clone();
        c.process(&bank, &mut v);
        assert_eq!(v, src, "the group is off, so its effect is silent");
        bank.update(|f| {
            f.chains.iter_mut().find(|c| c.name == "G").unwrap().effects[0].on = true;
            Ok(())
        })
        .unwrap();
        let mut v = src.clone();
        c.process(&bank, &mut v);
        assert_ne!(v, src, "switching the group on runs what is inside");
        assert_eq!(c.take_live().reduction.len(), 1);
    }

    #[test]
    fn missing_chain_is_reported_and_passes_through() {
        let bank = Bank::new(seed(), None);
        let mut c = Chain::new("Nope", 48_000, 2);
        let src = tone(100, 2);
        let mut v = src.clone();
        c.process(&bank, &mut v);
        assert!(!c.found());
        assert_eq!(v, src);
    }

    /// An instrument stand-in: it remembers every note list it was handed and
    /// writes a fixed level into the block.
    struct Probe {
        seen: std::sync::Arc<std::sync::Mutex<Vec<usize>>>,
        level: f32,
        lat: u32,
    }

    impl Effect for Probe {
        fn set(&mut self, _p: &[f32]) {}
        fn latency_samples(&self) -> u32 {
            self.lat
        }
        fn process(&mut self, buf: &mut [f32]) {
            buf.fill(self.level);
        }
        fn midi(&mut self, events: &[crate::miditrack::Timed]) {
            self.seen.lock().unwrap().push(events.len());
        }
    }

    /// Records how much sound went past it while switched off.
    struct ListenProbe {
        heard: std::sync::Arc<std::sync::Mutex<usize>>,
    }

    impl Effect for ListenProbe {
        fn set(&mut self, _p: &[f32]) {}
        fn process(&mut self, _buf: &mut [f32]) {}
        fn listen(&mut self, buf: &[f32]) {
            *self.heard.lock().unwrap() += buf.len();
        }
    }

    fn listen_slot(heard: &std::sync::Arc<std::sync::Mutex<usize>>) -> Slot {
        Slot {
            id: String::new(),
            key: "reverb".into(),
            kind: "reverb".into(),
            fx: Some(Box::new(ListenProbe { heard: heard.clone() })),
            children: Vec::new(),
            instrument: false,
            on: false,
            level: 0.0,
            dry: Vec::new(),
            sc: Vec::new(),
            waited: 0,
            nap: Nap::default(),
        }
    }

    fn probe_slot(kind: &str, level: f32, seen: &std::sync::Arc<std::sync::Mutex<Vec<usize>>>) -> Slot {
        Slot {
            id: String::new(),
            key: kind.into(),
            kind: kind.into(),
            fx: Some(Box::new(Probe { seen: seen.clone(), level, lat: 0 })),
            children: Vec::new(),
            instrument: false,
            on: true,
            level: 1.0,
            dry: Vec::new(),
            sc: Vec::new(),
            waited: 0,
            nap: Nap::default(),
        }
    }

    fn lat_slot(lat: u32, on: bool) -> Slot {
        let seen: std::sync::Arc<std::sync::Mutex<Vec<usize>>> = Default::default();
        Slot {
            id: String::new(),
            key: "probe".into(),
            kind: "probe".into(),
            fx: Some(Box::new(Probe { seen, level: 0.0, lat })),
            children: Vec::new(),
            instrument: false,
            on,
            level: if on { 1.0 } else { 0.0 },
            dry: Vec::new(),
            sc: Vec::new(),
            waited: 0,
            nap: Nap::default(),
        }
    }

    fn group_slot(on: bool, children: Vec<Slot>) -> Slot {
        Slot { id: String::new(), key: "group".into(), kind: "group".into(), fx: None, children, instrument: false, on, level: if on { 1.0 } else { 0.0 }, dry: Vec::new(), sc: Vec::new(), waited: 0, nap: Nap::default() }
    }

    #[test]
    fn chain_latency_follows_what_is_on_and_saturates() {
        let mut c = Chain::new("Voice", 48_000, 2);
        c.slots = vec![
            lat_slot(100, true),
            lat_slot(50, false),
            group_slot(true, vec![lat_slot(30, true), lat_slot(20, false), group_slot(true, vec![lat_slot(7, true)])]),
            group_slot(false, vec![lat_slot(999, true)]),
        ];
        assert_eq!(c.latency_samples(), 100 + 30 + 7, "off steps and off groups hold nothing back");
        c.slots.push(lat_slot(u32::MAX, true));
        assert_eq!(c.latency_samples(), u32::MAX, "the sum saturates instead of wrapping");
        let live = c.take_live();
        assert_eq!(live.latency_ms.len(), 5);
        assert!((live.latency_ms[0] - 100.0 * 1000.0 / 48_000.0).abs() < 0.01);
        assert_eq!(live.latency_ms[1], 0.0, "an off step reads no latency");
        assert!((live.latency_ms[2] - 37.0 * 1000.0 / 48_000.0).abs() < 0.01, "a group reads its recursive sum");
    }

    /// A real stereo delay of `lag` frames that reports no latency at all: the
    /// probe must find the delay by playing, not by asking.
    struct LagProbe {
        ring: Vec<f32>,
        w: usize,
        lag: usize,
    }

    impl LagProbe {
        fn new(lag: usize) -> Self {
            Self { ring: vec![0.0; (lag + 1) * 2], w: 0, lag }
        }
    }

    impl Effect for LagProbe {
        fn set(&mut self, _p: &[f32]) {}
        fn process(&mut self, buf: &mut [f32]) {
            let frames = self.ring.len() / 2;
            for fr in buf.chunks_exact_mut(2) {
                let w = self.w;
                self.ring[w * 2] = fr[0];
                self.ring[w * 2 + 1] = fr[1];
                let r = (w + frames - self.lag) % frames;
                fr[0] = self.ring[r * 2];
                fr[1] = self.ring[r * 2 + 1];
                self.w = (w + 1) % frames;
            }
        }
    }

    fn lag_slot(lag: usize, on: bool) -> Slot {
        Slot {
            id: String::new(),
            key: "lag".into(),
            kind: "lag".into(),
            fx: Some(Box::new(LagProbe::new(lag))),
            children: Vec::new(),
            instrument: false,
            on,
            level: 0.0,
            dry: Vec::new(),
            sc: Vec::new(),
            waited: 0,
            nap: Nap::default(),
        }
    }

    #[test]
    fn probe_measures_the_real_delay_not_the_report() {
        let mut c = Chain::new("Probe", 48_000, 2);
        c.slots = vec![lag_slot(37, true), lag_slot(0, true)];
        assert_eq!(c.probe_latency(2048, 2047), Some(37), "a played impulse finds the delay a report would miss");
        assert!(c.slots.iter().all(|s| s.level == 0.0), "the chain keeps its fade-in");
        // Groups add up, nested too.
        c.slots = vec![group_slot(true, vec![lag_slot(11, true), group_slot(true, vec![lag_slot(5, true)])])];
        assert_eq!(c.probe_latency(2048, 2047), Some(16));
        // An off step passes the sound at once.
        c.slots = vec![lag_slot(50, false)];
        assert_eq!(c.probe_latency(2048, 2047), Some(0));
        // Nothing to measure, and nothing is read as the whole window.
        c.slots = vec![];
        assert_eq!(c.probe_latency(2048, 2047), None, "an empty chain has no latency to find");
        // Past the bound: discarded, never read as an absurd delay.
        c.slots = vec![lag_slot(500, true)];
        assert_eq!(c.probe_latency(256, 200), None);
        // A chain with a plug-in step is never probed (the mixer checks this
        // before calling): running one just to measure it risks a hang.
        let seen: std::sync::Arc<std::sync::Mutex<Vec<usize>>> = Default::default();
        c.slots = vec![group_slot(true, vec![probe_slot("vst2", 0.0, &seen)])];
        assert!(c.has_plugins(), "a plug-in step, even nested, marks the chain");
        c.slots = vec![lag_slot(37, true)];
        assert!(!c.has_plugins());
    }

    #[test]
    fn midi_goes_to_the_first_plugin_step_only() {
        use crate::miditrack::{Ev, Timed};
        let bank = Bank::new(seed(), None);
        let mut c = Chain::new("Voice", 48_000, 2);
        // Keep the chain exactly as built here: `sync` sees the bank unchanged.
        c.version = bank.version();
        let first: std::sync::Arc<std::sync::Mutex<Vec<usize>>> = Default::default();
        let second: std::sync::Arc<std::sync::Mutex<Vec<usize>>> = Default::default();
        c.slots = vec![
            // A built-in effect before the plugins never takes notes.
            probe_slot("volume", 0.0, &second),
            probe_slot("plugin", 0.25, &first),
            probe_slot("plugin", 0.5, &second),
        ];
        let notes = [
            Timed { offset: 0, ev: Ev::NoteOn { ch: 0, pitch: 60, vel: 100 } },
            Timed { offset: 10, ev: Ev::NoteOff { ch: 0, pitch: 60, vel: 0 } },
        ];
        let mut buf = vec![0.0; 64 * 2];
        c.process_midi(&bank, &mut buf, &notes);
        assert_eq!(*first.lock().unwrap(), vec![2], "the instrument got both events");
        assert!(second.lock().unwrap().is_empty(), "nothing else heard them");
        assert!(buf.iter().all(|x| *x == 0.5), "the block then ran down the whole chain");
        assert!(c.has_instrument(&bank));
    }

    #[test]
    fn moving_an_effect_keeps_every_running_effect() {
        let c = Chain::new("Voice", 48_000, 2);
        let cfg = |k: &str| -> EffectCfg { serde_json::from_value(serde_json::json!({ "kind": k })).unwrap() };
        let addr = |s: &Slot| s.fx.as_ref().map(|b| &**b as *const dyn Effect as *const u8 as usize).unwrap();
        let first = c.build(&[cfg("reverb"), cfg("delay"), cfg("volume")], Vec::new(), &[], true);
        let (rv, dl, vo) = (addr(&first[0]), addr(&first[1]), addr(&first[2]));
        // Drag the volume to the front: nothing is rebuilt, each one just moves.
        let moved = c.build(&[cfg("volume"), cfg("reverb"), cfg("delay")], first, &[], true);
        assert_eq!(moved.iter().map(addr).collect::<Vec<_>>(), vec![vo, rv, dl]);
    }

    #[test]
    fn a_chain_without_a_plugin_has_no_instrument() {
        let bank = Bank::new(seed(), None);
        let mut c = Chain::new("Voice", 48_000, 2);
        assert!(!c.has_instrument(&bank), "the starter chain is built-in effects only");
        // Notes for it vanish and the block still runs.
        let mut buf = vec![0.0; 64 * 2];
        c.process_midi(&bank, &mut buf, &[]);
        assert!(buf.iter().all(|x| x.is_finite()));
    }

    #[test]
    fn midi_looks_inside_groups() {
        let bank = Bank::new(seed(), None);
        let mut c = Chain::new("Voice", 48_000, 2);
        c.version = bank.version();
        let seen: std::sync::Arc<std::sync::Mutex<Vec<usize>>> = Default::default();
        let mut group = probe_slot("group", 0.0, &seen);
        group.fx = None;
        group.children = vec![probe_slot("vst2", 0.1, &seen)];
        c.slots = vec![group];
        let mut buf = vec![0.0; 32 * 2];
        c.process_midi(&bank, &mut buf, &[]);
        assert_eq!(*seen.lock().unwrap(), vec![0], "a VST2 inside a group is still the instrument");
        // The same rack switched off: its instrument gets no notes.
        let mut off_group = probe_slot("group", 0.0, &seen);
        off_group.fx = None;
        off_group.on = false;
        off_group.children = vec![probe_slot("vst2", 0.1, &seen)];
        c.slots = vec![off_group];
        let mut buf = vec![0.0; 32 * 2];
        c.process_midi(&bank, &mut buf, &[]);
        assert_eq!(*seen.lock().unwrap(), vec![0], "notes do not go into a switched-off rack");
    }

    /// A plugin stand-in that is still loading until `loading` is cleared,
    /// and passes the sound through untouched, as a loading plugin does.
    struct Slow(std::sync::Arc<std::sync::atomic::AtomicBool>);

    impl Effect for Slow {
        fn set(&mut self, _p: &[f32]) {}
        fn process(&mut self, _buf: &mut [f32]) {}
        fn warming(&mut self) -> bool {
            self.0.load(Ordering::Relaxed)
        }
    }

    fn slow_chain(bank: &Bank, loading: &std::sync::Arc<std::sync::atomic::AtomicBool>, on: bool) -> Chain {
        let mut c = Chain::new("Voice", 48_000, 2);
        c.version = bank.version();
        c.slots = vec![Slot { id: String::new(), key: "plugin".into(), kind: "plugin".into(), fx: Some(Box::new(Slow(loading.clone()))), children: Vec::new(), instrument: false, on, level: if on { 1.0 } else { 0.0 }, dry: Vec::new(), sc: Vec::new(), waited: 0, nap: Nap::default() }];
        c
    }

    /// An instrument stand-in that reports itself warming until told not to.
    struct WarmProbe {
        seen: std::sync::Arc<std::sync::Mutex<Vec<usize>>>,
        warming: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    impl Effect for WarmProbe {
        fn set(&mut self, _p: &[f32]) {}
        fn process(&mut self, _buf: &mut [f32]) {}
        fn warming(&mut self) -> bool {
            self.warming.load(Ordering::Relaxed)
        }
        fn midi(&mut self, events: &[crate::miditrack::Timed]) {
            self.seen.lock().unwrap().push(events.len());
        }
    }

    #[test]
    fn notes_go_to_the_first_instrument_not_the_first_plugin() {
        use crate::miditrack::{Ev, Timed};
        let bank = Bank::new(seed(), None);
        let mut c = Chain::new("Voice", 48_000, 2);
        c.version = bank.version();
        let notes = [
            Timed { offset: 0, ev: Ev::NoteOn { ch: 0, pitch: 60, vel: 100 } },
            Timed { offset: 10, ev: Ev::NoteOff { ch: 0, pitch: 60, vel: 0 } },
        ];
        // A plain plugin first, an instrument second: the instrument plays.
        let plain: std::sync::Arc<std::sync::Mutex<Vec<usize>>> = Default::default();
        let inst: std::sync::Arc<std::sync::Mutex<Vec<usize>>> = Default::default();
        let mut inst_slot = probe_slot("vst2", 0.5, &inst);
        inst_slot.instrument = true;
        c.slots = vec![probe_slot("plugin", 0.25, &plain), inst_slot];
        let mut buf = vec![0.0; 64 * 2];
        c.process_midi(&bank, &mut buf, &notes);
        assert_eq!(*inst.lock().unwrap(), vec![2], "the instrument got the notes");
        assert!(plain.lock().unwrap().is_empty(), "the plain plugin ahead of it heard nothing");
        // The instrument switched off: notes fall back to the next
        // switched-on plugin, never to the off instrument.
        let plain2: std::sync::Arc<std::sync::Mutex<Vec<usize>>> = Default::default();
        let inst2: std::sync::Arc<std::sync::Mutex<Vec<usize>>> = Default::default();
        let mut off_inst = probe_slot("plugin", 0.5, &inst2);
        off_inst.instrument = true;
        off_inst.on = false;
        c.slots = vec![off_inst, probe_slot("plugin", 0.25, &plain2)];
        let mut buf = vec![0.0; 64 * 2];
        c.process_midi(&bank, &mut buf, &notes);
        assert_eq!(*plain2.lock().unwrap(), vec![2], "the switched-on plugin plays instead");
        assert!(inst2.lock().unwrap().is_empty(), "a switched-off instrument spends no notes");
    }

    #[test]
    fn a_warming_chain_gets_the_rescue_not_the_notes() {
        use crate::miditrack::{Ev, Timed};
        let bank = Bank::new(seed(), None);
        let mut c = Chain::new("Voice", 48_000, 2);
        c.version = bank.version();
        let seen: std::sync::Arc<std::sync::Mutex<Vec<usize>>> = Default::default();
        let warming = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        c.slots = vec![Slot {
            id: String::new(),
            key: "plugin".into(),
            kind: "plugin".into(),
            fx: Some(Box::new(WarmProbe { seen: seen.clone(), warming: warming.clone() })),
            children: Vec::new(),
            instrument: true,
            on: true,
            level: 1.0,
            dry: Vec::new(),
            sc: Vec::new(),
            waited: 0,
            nap: Nap::default(),
        }];
        let notes = [
            Timed { offset: 0, ev: Ev::NoteOn { ch: 0, pitch: 60, vel: 100 } },
            Timed { offset: 10, ev: Ev::NoteOff { ch: 0, pitch: 60, vel: 0 } },
        ];
        c.feed_midi(&bank, &notes);
        assert_eq!(*seen.lock().unwrap(), vec![32], "while warming, only the all-notes-off rescue goes in");
        warming.store(false, Ordering::Relaxed);
        c.feed_midi(&bank, &notes);
        assert_eq!(*seen.lock().unwrap(), vec![32, 2], "loaded, the notes themselves go in");
    }

    #[test]
    fn a_chain_change_rescues_a_kept_instrument() {
        use crate::miditrack::{Ev, Timed};
        let mut f = seed();
        let mut p = EffectCfg::new("plugin", true, "", &[]);
        p.uid = "ED57BD725C60467EA64DD2F400758B6F".into();
        p.name = "Probe".into();
        f.chains[0].effects = vec![p];
        let bank = Bank::new(f, None);
        let kept_id = bank.snapshot().chains[0].effects[0].id.clone();
        let mut c = Chain::new("Voice", 48_000, 2);
        c.version = bank.version();
        let seen: std::sync::Arc<std::sync::Mutex<Vec<usize>>> = Default::default();
        let mut slot = probe_slot("plugin", 0.0, &seen);
        slot.id = kept_id;
        slot.key = "plugin:ED57BD725C60467EA64DD2F400758B6F".into();
        c.slots = vec![slot];
        c.found = true;
        // Any change to the chain rebuilds it on the next sync; the kept
        // instrument hears the rescue first, then the block's own notes.
        bank.update(|f| {
            f.chains[0].about = "changed".into();
            Ok(())
        })
        .unwrap();
        let notes = [
            Timed { offset: 0, ev: Ev::NoteOn { ch: 0, pitch: 60, vel: 100 } },
            Timed { offset: 10, ev: Ev::NoteOff { ch: 0, pitch: 60, vel: 0 } },
        ];
        c.feed_midi(&bank, &notes);
        assert_eq!(*seen.lock().unwrap(), vec![32, 2], "the sync rescued the kept instrument, then fed it the notes");
    }

    #[test]
    fn a_poisoned_bank_still_reads_and_writes() {
        let bank = Bank::new(seed(), None);
        // A panic while an edit holds the write lock poisons it; the bank
        // must recover instead of every later read and write failing.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = bank.update(|_| panic!("boom"));
        }));
        assert_eq!(bank.snapshot().chains[0].name, "Voice", "a poisoned bank still reads");
        assert!(bank.chain("Voice").is_some());
        bank.update(|f| {
            f.chains[0].about = "after the poison".into();
            Ok(())
        })
        .unwrap();
        assert_eq!(bank.snapshot().chains[0].about, "after the poison", "and still writes");
    }

    #[test]
    fn a_fresh_chain_is_silent_until_its_plugins_load_then_fades_in() {
        let bank = Bank::new(seed(), None);
        let loading = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let mut c = slow_chain(&bank, &loading, true);
        let mut v = vec![0.5; 480 * 2];
        c.process(&bank, &mut v);
        assert!(v.iter().all(|x| *x == 0.0), "no bare sound while the plugin loads");
        loading.store(false, Ordering::Relaxed);
        // 0.25 s of fade at 48k is 12000 frames: 25 blocks of 480.
        let mut first = vec![0.5; 480 * 2];
        c.process(&bank, &mut first);
        assert!(first[0] > 0.0 && first[0] < 0.01, "the fade starts near silence: {}", first[0]);
        assert!(first.windows(2).all(|w| w[1] >= w[0]), "and only rises");
        for _ in 0..30 {
            let mut v = vec![0.5; 480 * 2];
            c.process(&bank, &mut v);
        }
        let mut v = vec![0.5; 480 * 2];
        c.process(&bank, &mut v);
        assert!(v.iter().all(|x| *x == 0.5), "then plays at full level");
        // Loading again later (a live edit) never mutes a running chain.
        loading.store(true, Ordering::Relaxed);
        let mut v = vec![0.5; 480 * 2];
        c.process(&bank, &mut v);
        assert!(v.iter().all(|x| *x == 0.5));
    }

    #[test]
    fn a_switched_off_plugin_or_bypass_never_holds_the_strip() {
        let bank = Bank::new(seed(), None);
        let loading = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let mut c = slow_chain(&bank, &loading, false);
        let mut v = vec![0.5; 480 * 2];
        c.process(&bank, &mut v);
        assert!(v.iter().all(|x| *x == 0.5), "an off step is not waited for");
        let mut c = slow_chain(&bank, &loading, true);
        let mut v = vec![0.5; 480 * 2];
        c.run(&mut v, true);
        assert!(v.iter().all(|x| *x == 0.5), "bypass plays the bare sound on purpose");
    }

    #[test]
    fn a_plugin_keeps_switches_moved_by_a_key() {
        let fx = |v: f32| -> EffectCfg {
            serde_json::from_value(serde_json::json!({"kind": "plugin", "name": "kHs Tape Stop", "uid": "3625D13E0062499B0008041B00A15772", "params": {"Play": v}})).unwrap()
        };
        assert!(check_effects("Mic", &[fx(0.0)], 0).is_ok());
        assert!(check_effects("Mic", &[fx(1.0)], 0).is_ok());
        assert!(check_effects("Mic", &[fx(2.0)], 0).is_err());
    }

    #[test]
    fn a_plugin_that_never_loads_is_given_up_on() {
        let bank = Bank::new(seed(), None);
        let loading = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let mut c = slow_chain(&bank, &loading, true);
        // Just past the limit in one go.
        let mut v = vec![0.5; (HOLD_MAX_S * 48_000.0) as usize * 2 + 2];
        c.process(&bank, &mut v);
        assert!(v.iter().all(|x| *x == 0.0));
        let mut v = vec![0.5; 480 * 2];
        c.process(&bank, &mut v);
        assert!(v[v.len() - 1] > 0.0, "it fades in without the plugin");
    }

    /// A running strip with one switched-off rack: a plugin still loading,
    /// then a step that turns everything to 0.25.
    fn parked_rack(bank: &Bank, loading: &std::sync::Arc<std::sync::atomic::AtomicBool>) -> Chain {
        let mut c = Chain::new("Voice", 48_000, 2);
        c.version = bank.version();
        c.warmed = true;
        let seen: std::sync::Arc<std::sync::Mutex<Vec<usize>>> = Default::default();
        let plugin = Slot { id: String::new(), key: "plugin".into(), kind: "plugin".into(), fx: Some(Box::new(Slow(loading.clone()))), children: Vec::new(), instrument: false, on: true, level: 1.0, dry: Vec::new(), sc: Vec::new(), waited: 0, nap: Nap::default() };
        c.slots = vec![group_slot(false, vec![plugin, probe_slot("reverb", 0.25, &seen)])];
        c
    }

    #[test]
    fn a_rack_switched_on_waits_for_its_plugins_then_fades_in() {
        // Loud SFX: switching a rack on faded it in while its noise plugin
        // was still loading, so the resonator and clipper after it played
        // on the bare sound. The rack now stays dry until it is ready.
        let bank = Bank::new(seed(), None);
        let loading = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let mut c = parked_rack(&bank, &loading);
        c.slots[0].on = true;
        for _ in 0..5 {
            let mut v = vec![0.5; 480 * 2];
            c.process(&bank, &mut v);
            assert!(v.iter().all(|x| *x == 0.5), "dry while its plugin loads, never half a rack");
        }
        loading.store(false, Ordering::Relaxed);
        let mut v = vec![0.5; 480 * 2];
        c.process(&bank, &mut v);
        assert!(v[0] < 0.5 && v[0] > 0.25, "then it fades in, without a click: {}", v[0]);
        assert!((v[v.len() - 1] - 0.25).abs() < 1e-3, "over 10 ms: {}", v[v.len() - 1]);
        let mut v = vec![0.5; 480 * 2];
        c.process(&bank, &mut v);
        assert!(v.iter().all(|x| *x == 0.25), "and plays the whole rack");
        // Off and on again with everything loaded is instant.
        c.slots[0].on = false;
        let mut v = vec![0.5; 480 * 2];
        c.process(&bank, &mut v);
        c.slots[0].on = true;
        let mut v = vec![0.5; 480 * 2];
        c.process(&bank, &mut v);
        assert!((v[v.len() - 1] - 0.25).abs() < 1e-3, "a loaded rack comes straight back");
    }

    #[test]
    fn a_rack_whose_plugin_never_loads_is_given_up_on() {
        let bank = Bank::new(seed(), None);
        let loading = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let mut c = parked_rack(&bank, &loading);
        c.slots[0].on = true;
        let mut v = vec![0.5; (READY_MAX_S * 48_000.0) as usize * 2 + 2];
        c.process(&bank, &mut v);
        assert!(v.iter().all(|x| *x == 0.5));
        let mut v = vec![0.5; 480 * 2];
        c.process(&bank, &mut v);
        assert!((v[v.len() - 1] - 0.25).abs() < 1e-3, "it fades in without the plugin");
        // Switched off, the wait starts over the next time.
        c.slots[0].on = false;
        let mut v = vec![0.5; 480 * 2];
        c.process(&bank, &mut v);
        assert_eq!(c.slots[0].waited, 0);
    }

    /// A chain "Nap" with one stand-in plugin (a delay with feedback).
    fn nap_bank() -> std::sync::Arc<Bank> {
        let mut f = seed();
        let e: EffectCfg = serde_json::from_value(serde_json::json!({ "kind": "plugin", "id": "p1", "name": "test-plug", "uid": "000000000000000000000000000000A1", "on": true })).unwrap();
        f.chains.push(ChainCfg { name: "Nap".into(), about: String::new(), effects: vec![e] });
        Bank::new(f, None)
    }

    fn nap_switch(bank: &Bank, on: bool) {
        bank.update(|f| {
            f.chains.iter_mut().find(|c| c.name == "Nap").unwrap().effects[0].on = on;
            Ok(())
        })
        .unwrap();
    }

    /// `secs` of a tone (or silence) in 256-frame blocks; returns the sound
    /// and how many blocks the plugin slept through.
    fn nap_play(c: &mut Chain, bank: &Bank, secs: f32, level: f32) -> (Vec<f32>, usize) {
        let (mut out, mut slept) = (Vec::new(), 0);
        for b in 0..(secs * 48_000.0 / 256.0) as usize {
            let mut v: Vec<f32> = (0..512).map(|i| ((b * 256 + i / 2) as f32 * 0.05).sin() * level).collect();
            c.process(bank, &mut v);
            slept += c.slots[0].nap.asleep as usize;
            out.extend(v);
        }
        (out, slept)
    }

    #[test]
    fn a_silent_plugin_sleeps_after_its_tail_and_wakes_without_a_click() {
        let run = |sleep: u32| {
            TEST_NAP.with(|t| t.set(Some((sleep, false))));
            let bank = nap_bank();
            let mut c = Chain::new("Nap", 48_000, 2);
            let (mut all, a) = nap_play(&mut c, &bank, 1.0, 0.5);
            let (tail, b) = nap_play(&mut c, &bank, 4.0, 0.0);
            let live = c.take_live();
            all.extend(&tail);
            let (back, d) = nap_play(&mut c, &bank, 1.0, 0.5);
            all.extend(&back);
            TEST_NAP.with(|t| t.set(None));
            (all, a, b, d, live)
        };
        let (awake, _, never, _, _) = run(0);
        let (nap, a, b, d, live) = run(1);
        assert_eq!((a, never, d), (0, 0, 0), "awake whenever there is sound, and always with the setting at 0");
        assert!(b > 100, "asleep for part of the quiet: {b} blocks");
        assert!(b < 560, "but only after the tail and a second of silence: {b} blocks");
        assert_eq!((live.asleep.as_slice(), live.cost_ms.as_slice()), (&[true][..], &[0.0][..]));
        let worst = awake.iter().zip(&nap).map(|(x, y)| (x - y).abs()).fold(0.0, f32::max);
        assert!(worst < 2.0 * SILENT, "the sound is the same as with it never asleep: {worst}");
    }

    #[test]
    fn a_sleeping_plugin_wakes_for_a_note_an_edit_and_its_sidechain() {
        TEST_NAP.with(|t| t.set(Some((1, false))));
        let bank = nap_bank();
        let mut c = Chain::new("Nap", 48_000, 2);
        let asleep = |c: &mut Chain| {
            nap_play(c, &bank, 1.5, 0.0);
            assert!(c.slots[0].nap.asleep);
        };
        let mut v = vec![0.0; 512];
        asleep(&mut c);
        c.process_midi(&bank, &mut v, &[]);
        assert!(c.slots[0].nap.asleep, "no notes, no reason to wake");
        c.process_midi(&bank, &mut v, &crate::miditrack::all_notes_off_events());
        assert!(!c.slots[0].nap.asleep);
        asleep(&mut c);
        c.arm_sidechain(&[0], &[0.5; 512]);
        c.process(&bank, &mut v);
        assert!(!c.slots[0].nap.asleep);
        asleep(&mut c);
        bank.update(|f| {
            f.chains.iter_mut().find(|c| c.name == "Nap").unwrap().effects[0].state = "AAAA".into();
            Ok(())
        })
        .unwrap();
        c.process(&bank, &mut v);
        assert!(!c.slots[0].nap.asleep);
        TEST_NAP.with(|t| t.set(None));
    }

    #[test]
    fn a_switched_off_plugin_unloads_only_when_asked() {
        for unload in [false, true] {
            TEST_NAP.with(|t| t.set(Some((30, unload))));
            let bank = nap_bank();
            let mut c = Chain::new("Nap", 48_000, 2);
            nap_play(&mut c, &bank, 0.1, 0.5);
            nap_switch(&bank, false);
            nap_play(&mut c, &bank, 0.1, 0.5);
            assert_eq!(c.slots[0].fx.is_some(), !unload, "unload: {unload}");
            if unload {
                // Setting back to normal: it is loaded again, ready to use.
                TEST_NAP.with(|t| t.set(Some((30, false))));
                nap_play(&mut c, &bank, 0.1, 0.5);
                assert!(c.slots[0].fx.is_some());
                TEST_NAP.with(|t| t.set(Some((30, true))));
                nap_play(&mut c, &bank, 0.1, 0.5);
                assert!(c.slots[0].fx.is_none());
            }
            nap_switch(&bank, true);
            nap_play(&mut c, &bank, 0.1, 0.5);
            assert!(c.slots[0].fx.is_some() && c.slots[0].level == 1.0, "and it plays again when switched on");
        }
        TEST_NAP.with(|t| t.set(None));
    }

    #[test]
    fn parked_plugins_load_once_the_strip_has_warmed() {
        let bank = Bank::new(seed(), None);
        let off: EffectCfg = serde_json::from_value(serde_json::json!({ "kind": "plugin", "id": "p1", "uid": "00", "on": false })).unwrap();
        let mut c = Chain::new("Voice", 48_000, 2);
        assert!(!c.loads(&off, true) && !c.loads(&off, false), "a start-up only loads what plays");
        c.sync(&bank);
        // Stand in for a chain that parked a plugin: Voice itself has none.
        c.parked = true;
        c.sync(&bank);
        assert!(!c.load_parked, "nothing wakes while the strip is still warming up");
        let mut v = vec![0.5; 480 * 2];
        c.run(&mut v, false);
        assert!(c.warmed);
        c.sync(&bank);
        assert!(c.load_parked, "warmed up, the parked plugins are woken with no edit");
        assert!(!c.parked, "and nothing is left parked");
        assert!(c.loads(&off, false), "a switched-off plugin, even in an off rack, now loads");
    }

    #[test]
    fn sidechain_fields_round_trip_and_old_files_stay_clean() {
        // A gate's new settings went on the end, so its old ones keep their places.
        let gate = catalogue::find("gate").unwrap();
        assert_eq!(gate.params.len(), 8);
        assert_eq!(gate.index("open"), Some(0));
        assert_eq!(gate.index("floor"), Some(5));
        assert_eq!(gate.index("lookahead"), Some(6));
        assert_eq!(gate.index("flip"), Some(7));
        // Old JSON with no sidechain fields loads and saves without them.
        let old = r#"{"chains":[{"name":"Voice","effects":[{"kind":"gate","on":true,"params":{"open":-40.0}}]}],"presets":[]}"#;
        let f: FxFile = serde_json::from_str(old).unwrap();
        f.check().unwrap();
        assert!(f.chains[0].effects[0].sc_src.is_empty() && f.chains[0].effects[0].sc_post);
        let j = serde_json::to_string(&f).unwrap();
        assert!(!j.contains("sc_src") && !j.contains("sc_post"), "{j}");
        // With a pick set, it round-trips; post-fader (the default) stays out.
        let picked = r#"{"chains":[{"name":"Voice","effects":[{"kind":"gate","on":true,"sc_src":"t3","sc_post":false}]}],"presets":[]}"#;
        let f: FxFile = serde_json::from_str(picked).unwrap();
        f.check().unwrap();
        let e = &f.chains[0].effects[0];
        assert_eq!(e.sc_src, "t3");
        assert!(!e.sc_post);
        let j = serde_json::to_string(&f).unwrap();
        assert!(j.contains("\"sc_src\":\"t3\"") && j.contains("\"sc_post\":false"), "{j}");
        assert_eq!(serde_json::from_str::<FxFile>(&j).unwrap(), f);
        let posted = r#"{"chains":[{"name":"Voice","effects":[{"kind":"tube-compressor","on":true,"sc_src":"mic"}]}],"presets":[]}"#;
        let f: FxFile = serde_json::from_str(posted).unwrap();
        assert!(f.chains[0].effects[0].sc_post, "post-fader is the default tap");
        let j = serde_json::to_string(&f).unwrap();
        assert!(j.contains("\"sc_src\":\"mic\"") && !j.contains("sc_post"), "{j}");
    }

    #[test]
    fn only_the_reverb_takes_a_recording() {
        let with = |kind: &str| {
            let mut e = EffectCfg::new(kind, true, "", &[]);
            e.path = "C:/Rooms/Hall.wav".into();
            check_effects("T", &[e], 0)
        };
        with("hybrid-reverb").unwrap();
        assert!(with("compressor").is_err());
        assert!(with("group").is_err());
    }

    #[test]
    fn a_room_recording_opens_at_the_engine_rate() {
        let p = std::env::temp_dir().join(format!("etcher-room-{}.wav", std::process::id()));
        // One second of 16-bit stereo at 24 kHz: left at half, right silent.
        let data: Vec<u8> = (0..24_000).flat_map(|_| [0u8, 0x40, 0, 0]).collect();
        let mut w = b"RIFF".to_vec();
        w.extend((36 + data.len() as u32).to_le_bytes());
        w.extend(b"WAVEfmt ");
        w.extend(16u32.to_le_bytes());
        w.extend([1, 0, 2, 0]);
        w.extend(24_000u32.to_le_bytes());
        w.extend(96_000u32.to_le_bytes());
        w.extend([4, 0, 16, 0]);
        w.extend(b"data");
        w.extend((data.len() as u32).to_le_bytes());
        w.extend(&data);
        std::fs::write(&p, w).unwrap();
        let got = open_room(&p.to_string_lossy(), 48_000);
        let _ = std::fs::remove_file(&p);
        let got = got.unwrap();
        assert!((got.len() as i64 - 48_000).abs() < 100, "{} frames", got.len());
        let mid = got[24_000];
        assert!((mid[0] - 0.5).abs() < 0.01 && mid[1].abs() < 0.001, "{mid:?}");
        assert!(open_room("C:/nowhere/at-all.wav", 48_000).is_err());
    }

    #[test]
    fn sidechain_only_on_compressor_and_gate() {
        let mut f = seed();
        f.chains[0].effects[0].sc_src = "voice".into();
        assert!(f.check().is_err(), "an equaliser cannot listen elsewhere");
        let mut f = seed();
        f.chains[0].effects[1].sc_src = "voice".into();
        f.check().unwrap();
        let mut f = seed();
        f.chains[0].effects[3].sc_src = "voice".into();
        f.check().unwrap();
        // A VST3 plugin can listen too (the host feeds its sidechain bus);
        // a VST2 plugin cannot, so its pick stays a file mistake.
        let mut p = EffectCfg::new("plugin", true, "", &[]);
        p.uid = "ED57BD725C60467EA64DD2F400758B6F".into();
        p.sc_src = "voice".into();
        assert!(check_effects("T", &[p], 0).is_ok(), "a VST3 plugin can take a sidechain pick");
        let mut p = EffectCfg::new("vst2", true, "", &[]);
        p.path = "C:/x.dll".into();
        p.sc_src = "voice".into();
        assert!(check_effects("T", &[p], 0).is_err(), "a VST2 plugin has no sidechain bus to feed");
        let mut f = seed();
        f.chains[0].effects[4].sc_post = false;
        assert!(f.check().is_err(), "a limiter cannot pick a tap either");
        // The rule reaches inside racks too.
        let j = r#"{"chains":[{"name":"Mic","effects":[{"kind":"group","label":"Rack","on":true,"effects":[{"kind":"volume","on":true,"sc_src":"voice"}]}]}],"presets":[]}"#;
        let f: FxFile = serde_json::from_str(j).unwrap();
        assert!(f.check().is_err(), "a volume inside a rack cannot listen elsewhere");
        let j = r#"{"chains":[{"name":"Mic","effects":[{"kind":"group","label":"Rack","on":true,"effects":[{"kind":"gate","on":true,"sc_src":"voice"}]}]}],"presets":[]}"#;
        let f: FxFile = serde_json::from_str(j).unwrap();
        f.check().unwrap();
    }

    #[test]
    fn arm_sidechain_reaches_the_effect() {
        let mut comp = EffectCfg::new("tube-compressor", true, "", &[("threshold", -20.0), ("ratio", 4.0), ("warmth", 0.0), ("makeup", 0.0), ("attack", 1.0)]);
        comp.sc_src = "voice".into();
        let f = FxFile { chains: vec![ChainCfg { name: "Duck".into(), about: String::new(), effects: vec![comp] }], presets: vec![], active: String::new() };
        f.check().unwrap();
        let bank = Bank::new(f, None);
        let mut c = Chain::new("Duck", 48_000, 2);
        let mut v = vec![0.01f32; 4800 * 2];
        c.process(&bank, &mut v);
        assert_eq!(c.sc_wants, vec![(vec![0], "voice".to_string(), true)], "sync cached the pick");
        c.arm_sidechain(&[0], &vec![1.0f32; 4800 * 2]);
        let mut v = vec![0.01f32; 4800 * 2];
        c.process(&bank, &mut v);
        let tail = v[v.len() / 2..].iter().fold(0f32, |m, x| m.max(x.abs()));
        assert!(tail < 0.005, "the armed loud sidechain ducked the quiet own sound to {tail}");
        // A change in the bank reaches the cached picks on the next sync.
        bank.update(|f| {
            f.chains[0].effects[0].sc_src = "other".into();
            Ok(())
        })
        .unwrap();
        let mut v = vec![0.01f32; 4800 * 2];
        c.process(&bank, &mut v);
        assert_eq!(c.sc_wants[0].1, "other");
    }

    #[test]
    fn unreadable_effects_file_is_an_error_not_a_seed() {
        let dir = std::env::temp_dir().join(format!("etcher-fx-test-{}-h1", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // A missing file still seeds, as it always has.
        let bank = Bank::load(dir.join("missing.json")).unwrap();
        assert_eq!(bank.snapshot().chains[0].name, "Voice");
        // A directory where the file should be cannot be read: that is an
        // error, not a seed, and the thing on disk is left untouched.
        let sub = dir.join("effects.json");
        std::fs::create_dir(&sub).unwrap();
        assert!(Bank::load(sub.clone()).is_err(), "an unreadable file must not seed over the real one");
        assert!(sub.is_dir(), "the unreadable file is left alone");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn cfg_with_id(kind: &str, id: &str) -> EffectCfg {
        let mut e = EffectCfg::new(kind, true, "", &[]);
        e.id = id.into();
        e
    }

    #[test]
    fn replacing_an_effect_does_not_steal_another_instances_state() {
        let c = Chain::new("Voice", 48_000, 2);
        let addr = |s: &Slot| s.fx.as_ref().map(|b| &**b as *const dyn Effect as *const u8 as usize).unwrap();
        let first = c.build(&[cfg_with_id("delay", "a"), cfg_with_id("reverb", "b")], Vec::new(), &[], true);
        let (dl, rv) = (addr(&first[0]), addr(&first[1]));
        // The Reverb is replaced by a new Delay: the first Delay keeps its
        // running instance, and the new Delay is a fresh one.
        let next = c.build(&[cfg_with_id("delay", "a"), cfg_with_id("delay", "c")], first, &[], true);
        assert_eq!(addr(&next[0]), dl, "the kept Delay is still the same running effect");
        assert_ne!(addr(&next[1]), dl);
        assert_ne!(addr(&next[1]), rv, "the replacement did not take the Reverb's slot");
        // Same place, same kind, new id: still a fresh instance.
        let first = c.build(&[cfg_with_id("delay", "a")], Vec::new(), &[], true);
        let dl = addr(&first[0]);
        let next = c.build(&[cfg_with_id("delay", "z")], first, &[], true);
        assert_ne!(addr(&next[0]), dl);
    }

    /// A rack "r" holding a volume "v" and a rack "in" with a delay "d".
    fn macro_rack(maps: &[(&str, &str, f32, f32)], value: f32) -> EffectCfg {
        let mut inner = cfg_with_id("group", "in");
        inner.effects = vec![cfg_with_id("delay", "d")];
        let mut g = cfg_with_id("group", "r");
        g.effects = vec![cfg_with_id("volume", "v"), inner];
        let maps = maps.iter().map(|(s, p, min, max)| MacroMap { step: s.to_string(), param: p.to_string(), min: *min, max: *max }).collect();
        g.macros = vec![MacroCfg { name: "Amount".into(), value, maps }];
        g
    }

    /// A number setting of `kind`, with its range.
    fn number_of(kind: &str) -> (&'static str, f32, f32) {
        let p = catalogue::find(kind).unwrap().params.iter().find(|p| p.kind == "number").unwrap();
        (p.id, p.min, p.max)
    }

    fn resolved(g: EffectCfg) -> EffectCfg {
        let mut l = vec![g];
        resolve_macros(&mut l);
        l.remove(0)
    }

    #[test]
    fn a_macro_moves_its_settings_between_their_ends() {
        let (vp, vmin, vmax) = number_of("volume");
        let (dp, dmin, dmax) = number_of("delay");
        for (value, share) in [(0.0, 0.0), (0.5, 0.5), (1.0, 1.0)] {
            // The second map is upside down and sits in a nested rack.
            let g = resolved(macro_rack(&[("v", vp, vmin, vmax), ("d", dp, dmax, dmin)], value));
            assert!((g.effects[0].params[vp] - (vmin + (vmax - vmin) * share)).abs() < 1e-3);
            assert!((g.effects[1].effects[0].params[dp] - (dmax + (dmin - dmax) * share)).abs() < 1e-3);
            assert_eq!(g.effects[0].params.len(), 1, "settings no macro moves stay as they were");
        }
        let untouched = macro_rack(&[], 1.0);
        assert_eq!(resolved(untouched.clone()), untouched);
    }

    #[test]
    fn an_outer_macro_wins_over_an_inner_one() {
        let (dp, dmin, dmax) = number_of("delay");
        let mut g = macro_rack(&[("d", dp, dmin, dmax)], 1.0);
        g.effects[1].macros = vec![MacroCfg { value: 0.0, maps: vec![MacroMap { step: "d".into(), param: dp.into(), min: dmin, max: dmax }], ..Default::default() }];
        assert_eq!(resolved(g).effects[1].effects[0].params[dp], dmax);
    }

    #[test]
    fn macros_are_checked() {
        let (vp, vmin, vmax) = number_of("volume");
        let ok = |g: &EffectCfg| check_effects("C", std::slice::from_ref(g), 0);
        let good = macro_rack(&[("v", vp, vmax, vmin)], 0.3);
        ok(&good).unwrap();
        for bad in [("gone", vp, vmin, vmax), ("in", vp, vmin, vmax), ("v", "nope", vmin, vmax), ("v", vp, vmin, vmax + 1.0), ("v", vp, f32::NAN, vmax)] {
            assert!(ok(&macro_rack(&[bad], 0.3)).is_err(), "{bad:?} must be refused");
        }
        for v in [-0.1, 1.1, f32::NAN] {
            assert!(ok(&macro_rack(&[], v)).is_err());
        }
        let mut g = good.clone();
        g.macros = vec![MacroCfg::default(); MAX_MACROS + 1];
        assert!(ok(&g).is_err());
        let mut v = cfg_with_id("volume", "v");
        v.macros = vec![MacroCfg::default()];
        assert!(ok(&v).is_err(), "only racks have macros");
        assert!(!macro_can_hold("looper", "play") && !macro_can_hold("looper", "clear") && macro_can_hold("volume", vp));
    }

    #[test]
    fn a_copied_rack_gets_its_own_macros_and_a_removed_device_lets_go() {
        let (vp, vmin, vmax) = number_of("volume");
        let (dp, dmin, dmax) = number_of("delay");
        let g = macro_rack(&[("v", vp, vmin, vmax), ("d", dp, dmin, dmax)], 0.5);
        let mut l = vec![g.clone(), g];
        assign_ids_in(&mut l, &mut Default::default());
        assert_eq!(l[0].macros[0].maps[0].step, "v", "the original keeps its ids");
        assert_eq!(l[1].macros[0].maps[0].step, l[1].effects[0].id);
        assert_eq!(l[1].macros[0].maps[1].step, l[1].effects[1].effects[0].id);
        assert_ne!(l[1].effects[0].id, "v");
        check_effects("C", &l, 0).unwrap();
        // A device copied inside the rack leaves the macro on the original.
        let copy = l[0].effects[0].clone();
        l[0].effects.push(copy);
        assign_ids_in(&mut l, &mut Default::default());
        assert_eq!(l[0].macros[0].maps[0].step, "v");
        // Swapping places changes nothing, taking the device out drops the map.
        l[0].effects.swap(0, 1);
        assign_ids_in(&mut l, &mut Default::default());
        assert_eq!(l[0].macros[0].maps.len(), 2);
        l[0].effects.retain(|e| e.id != "v");
        assign_ids_in(&mut l, &mut Default::default());
        assert_eq!(l[0].macros[0].maps.len(), 1);
        check_effects("C", &l, 0).unwrap();
    }

    /// An LFO "l" ahead of a volume "v" it moves.
    fn mover(min: f32, max: f32) -> Vec<EffectCfg> {
        let mut l = cfg_with_id("lfo", "l");
        l.params.insert("rate".into(), 5.0);
        l.params.insert("smooth".into(), 0.0);
        l.maps = vec![MacroMap { step: "v".into(), param: number_of("volume").0.into(), min, max }];
        vec![l, cfg_with_id("volume", "v")]
    }

    #[test]
    fn an_lfo_moves_a_setting_and_gives_it_back() {
        let (_, vmin, vmax) = number_of("volume");
        let mut c = Chain::new("Voice", 48_000, 2);
        let mut fx = mover(vmin, vmax);
        c.build_direct(&fx);
        let mut heard = |c: &mut Chain| -> (f32, f32) {
            let (mut lo, mut hi) = (f32::MAX, 0f32);
            for i in 0..400 {
                let mut b = vec![0.1; 256 * 2];
                c.run(&mut b, false);
                if i > 100 {
                    let top = b.iter().fold(0f32, |m, x| m.max(x.abs()));
                    (lo, hi) = (lo.min(top), hi.max(top));
                }
            }
            (lo, hi)
        };
        let (lo, hi) = heard(&mut c);
        assert!(hi > lo * 4.0 + 0.01, "the volume swings: {lo} to {hi}");
        fx[0].on = false;
        c.build_direct(&fx);
        let (lo, hi) = heard(&mut c);
        assert!((hi - lo).abs() < 1e-4 && (hi - 0.1).abs() < 0.01, "switched off, it is back where it was: {lo} to {hi}");
    }

    #[test]
    fn what_an_lfo_moves_is_checked_and_follows_copies() {
        let (vp, vmin, vmax) = number_of("volume");
        let check = |l: &[EffectCfg]| check_movers("C", l, l);
        check(&mover(vmin, vmax)).unwrap();
        assert!(check(&mover(vmin, vmax + 1.0)).is_err());
        assert!(check(&mover(vmin, vmax)[..1]).is_err(), "the device is not there");
        let mut v = cfg_with_id("volume", "v");
        v.maps = vec![MacroMap { step: "v".into(), param: vp.into(), min: vmin, max: vmax }];
        assert!(check(&[v]).is_err(), "a volume moves nothing");

        let mut g = cfg_with_id("group", "r");
        g.effects = mover(vmin, vmax);
        let mut c = ChainCfg { name: "C".into(), effects: vec![g.clone(), g], ..Default::default() };
        assign_chain_ids(&mut c);
        assert_eq!(c.effects[0].effects[0].maps[0].step, "v");
        assert_ne!(c.effects[1].effects[1].id, "v");
        assert_eq!(c.effects[1].effects[0].maps[0].step, c.effects[1].effects[1].id, "the copy moves its own volume");
        c.effects[0].effects.pop();
        assign_chain_ids(&mut c);
        assert!(c.effects[0].effects[0].maps.is_empty(), "a removed device is let go");
        assert!(serde_json::to_value(&c.effects[0].effects[0]).unwrap().get("maps").is_none());
    }

    #[test]
    fn old_racks_load_with_no_macros_and_save_without_the_field() {
        let e: EffectCfg = serde_json::from_value(serde_json::json!({ "kind": "group", "label": "Rack" })).unwrap();
        assert!(e.macros.is_empty());
        assert!(serde_json::to_value(&e).unwrap().get("macros").is_none());
    }

    #[test]
    fn two_groups_swapping_keep_their_own_children() {
        let c = Chain::new("Voice", 48_000, 2);
        let grp = |label: &str, gid: &str, kid_id: &str| {
            let mut g = cfg_with_id("group", gid);
            g.label = label.into();
            g.effects = vec![cfg_with_id("volume", kid_id)];
            g
        };
        let addr = |s: &Slot| s.children[0].fx.as_ref().map(|b| &**b as *const dyn Effect as *const u8 as usize).unwrap();
        let first = c.build(&[grp("One", "ga", "va"), grp("Two", "gb", "vb")], Vec::new(), &[], true);
        let (one, two) = (addr(&first[0]), addr(&first[1]));
        let swapped = c.build(&[grp("Two", "gb", "vb"), grp("One", "ga", "va")], first, &[], true);
        assert_eq!(addr(&swapped[0]), two, "the first rack's child travelled with its rack");
        assert_eq!(addr(&swapped[1]), one);
    }

    #[test]
    fn bank_gives_old_effects_stable_ids_that_stick() {
        let old = r#"{"chains":[{"name":"Voice","effects":[{"kind":"delay","on":true},{"kind":"delay","on":true}]}],"presets":[]}"#;
        let f: FxFile = serde_json::from_str(old).unwrap();
        let bank = Bank::new(f, None);
        let s = bank.snapshot();
        assert!(!s.chains[0].effects[0].id.is_empty() && !s.chains[0].effects[1].id.is_empty());
        assert_ne!(s.chains[0].effects[0].id, s.chains[0].effects[1].id, "two Delays are told apart");
        bank.update(|f| {
            f.chains[0].about = "edited elsewhere".into();
            Ok(())
        })
        .unwrap();
        let after = bank.snapshot();
        assert_eq!(after.chains[0].effects[0].id, s.chains[0].effects[0].id, "an edit elsewhere keeps the id");
        assert_eq!(after.chains[0].effects[1].id, s.chains[0].effects[1].id);
    }

    #[test]
    fn switched_off_group_children_still_listen() {
        let heard1: std::sync::Arc<std::sync::Mutex<usize>> = Default::default();
        let heard2: std::sync::Arc<std::sync::Mutex<usize>> = Default::default();
        let mut grp = group_slot(false, vec![listen_slot(&heard1), group_slot(false, vec![listen_slot(&heard2)])]);
        let mut buf = vec![0.0f32; 100];
        grp.run(&mut buf, 1, 0.01, false);
        assert_eq!(*heard1.lock().unwrap(), 100, "the child heard the block go past");
        assert_eq!(*heard2.lock().unwrap(), 100, "and so did the nested grandchild");
    }

    #[test]
    fn sidechain_removed_from_file_stops_ducking() {
        let mut comp = EffectCfg::new("tube-compressor", true, "", &[("threshold", -20.0), ("ratio", 4.0), ("warmth", 0.0), ("makeup", 0.0), ("attack", 1.0)]);
        comp.sc_src = "voice".into();
        let f = FxFile { chains: vec![ChainCfg { name: "Duck".into(), about: String::new(), effects: vec![comp] }], presets: vec![], active: String::new() };
        f.check().unwrap();
        let bank = Bank::new(f, None);
        let mut c = Chain::new("Duck", 48_000, 2);
        let mut v = vec![0.01f32; 4800 * 2];
        c.process(&bank, &mut v);
        c.arm_sidechain(&[0], &vec![1.0f32; 4800 * 2]);
        let mut v = vec![0.01f32; 4800 * 2];
        c.process(&bank, &mut v);
        let tail = v[v.len() / 2..].iter().fold(0f32, |m, x| m.max(x.abs()));
        assert!(tail < 0.005, "armed, the loud pick ducks to {tail}");
        assert!(c.slots[0].sc.is_empty(), "the pick is spent once handed over");
        // Take the pick out of the file. Nobody arms anything now, and the
        // old pick must not keep ducking.
        bank.update(|f| {
            f.chains[0].effects[0].sc_src = String::new();
            Ok(())
        })
        .unwrap();
        let mut v = vec![0.01f32; 4800 * 2];
        c.process(&bank, &mut v);
        assert!(c.slots[0].sc.is_empty());
        // The gain envelope still releases over the release time (150 ms
        // by default); a few blocks on, the own sound is back through.
        for _ in 0..4 {
            let mut v = vec![0.01f32; 4800 * 2];
            c.process(&bank, &mut v);
            if v[v.len() / 2..].iter().fold(0f32, |m, x| m.max(x.abs())) >= 0.005 {
                break;
            }
        }
        let mut v = vec![0.01f32; 4800 * 2];
        c.process(&bank, &mut v);
        let tail = v[v.len() / 2..].iter().fold(0f32, |m, x| m.max(x.abs()));
        assert!(tail >= 0.005, "with the pick gone the own sound passes at {tail}");
    }

    #[test]
    fn no_op_update_does_not_bump_the_version() {
        let bank = Bank::new(seed(), None);
        let v = bank.version();
        bank.update(|_| Ok(())).unwrap();
        assert_eq!(bank.version(), v, "nothing changed, so running chains need no resync");
        bank.update(|f| {
            f.chains[0].about = "a real change for this test".into();
            Ok(())
        })
        .unwrap();
        assert_eq!(bank.version(), v + 1);
    }

    #[test]
    fn latency_follows_the_crossfade_instead_of_the_switch() {
        let mut s = lat_slot(100, true);
        for (level, want) in [(0.0, 0), (0.25, 25), (0.5, 50), (0.75, 75), (1.0, 100)] {
            s.level = level;
            assert_eq!(s.latency_samples(), want, "level {level}");
        }
        // Fading out (switch already off, level still falling) still delays.
        let mut s = lat_slot(100, false);
        s.level = 0.5;
        assert_eq!(s.latency_samples(), 50);
    }

    #[test]
    fn the_watcher_runs_with_no_bank_lock_held() {
        // The watcher edits the bank itself (registers a new watcher and
        // reads a snapshot). With the watcher lock held this deadlocks.
        let bank = Bank::new(seed(), None);
        let b2 = Arc::clone(&bank);
        bank.on_change(Box::new(move |_, _| {
            let _ = b2.snapshot();
            b2.on_change(Box::new(|_, _| {}));
        }));
        bank.update(|f| {
            f.chains[0].about = "watcher test change".into();
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_kind_without_a_constructor_keeps_its_slot() {
        let c = Chain::new("Voice", 48_000, 2);
        let cfgs: Vec<EffectCfg> = ["reverb", "bogus-kind", "delay"].iter().map(|k| serde_json::from_value(serde_json::json!({ "kind": k })).unwrap()).collect();
        let slots = c.build(&cfgs, Vec::new(), &[], true);
        assert_eq!(slots.len(), 3, "no slot is dropped, so later places do not shift");
        assert_eq!(slots.iter().map(|s| s.kind.as_str()).collect::<Vec<_>>(), vec!["reverb", "bogus-kind", "delay"]);
    }

    #[test]
    fn switched_off_plugins_wait_to_load() {
        let c = Chain::new("Voice", 48_000, 2);
        let j = serde_json::json!([
            { "kind": "plugin", "id": "p1", "uid": "00", "on": false },
            { "kind": "group", "id": "g1", "on": false, "effects": [ { "kind": "vst2", "id": "p2", "on": true } ] },
            { "kind": "reverb", "id": "r1", "on": false }
        ]);
        let cfgs: Vec<EffectCfg> = serde_json::from_value(j).unwrap();
        let slots = c.build(&cfgs, Vec::new(), &[], true);
        assert!(slots[0].fx.is_none(), "an off plugin is not loaded");
        assert!(slots[1].children[0].fx.is_none(), "a plugin in an off group is not loaded");
        assert!(slots[2].fx.is_some(), "built-in effects are cheap and always made");
        assert!(any_parked(&slots), "the chain knows it has plugins to load later");
    }

    #[test]
    fn every_catalogue_kind_constructs() {
        for k in catalogue::KINDS {
            assert!(effects::make(k.id, 48_000.0, 2).is_some(), "{} is in the catalogue but has no constructor", k.id);
            assert_eq!(EffectCfg::new(k.id, true, "", &[]).values().len(), k.params.len(), "{}", k.id);
        }
    }

    #[test]
    fn plugin_settings_only_fit_plugins() {
        let mut e = EffectCfg::new("volume", true, "", &[]);
        e.uid = "ABCD".into();
        assert!(check_effects("T", &[e], 0).is_err(), "a built-in cannot carry a plugin id");
        let mut e = EffectCfg::new("group", true, "Rack", &[]);
        e.state = "AAEC".into();
        assert!(check_effects("T", &[e], 0).is_err(), "a group cannot carry saved plugin settings");
        let mut e = EffectCfg::new("plugin", true, "", &[]);
        e.uid = "ED57BD725C60467EA64DD2F400758B6F".into();
        e.path = "C:/x.dll".into();
        assert!(check_effects("T", &[e], 0).is_err(), "a VST3 step cannot carry a VST2 path");
        let mut e = EffectCfg::new("vst2", true, "", &[]);
        e.path = "C:/x.dll".into();
        e.ctrl = "AAEC".into();
        assert!(check_effects("T", &[e], 0).is_err(), "a VST2 step cannot carry ctrl settings");
    }

    #[test]
    fn group_nesting_limit_is_eight() {
        let nest = |n: usize| {
            let mut e = EffectCfg::new("volume", true, "", &[]);
            for _ in 0..n {
                let mut g = EffectCfg::new("group", true, "Rack", &[]);
                g.effects = vec![e];
                e = g;
            }
            FxFile { chains: vec![ChainCfg { name: "T".into(), about: String::new(), effects: vec![e] }], presets: vec![], active: String::new() }
        };
        nest(8).check().unwrap();
        assert!(nest(9).check().is_err());
    }

    #[test]
    fn sidechain_inside_a_group_is_armed_at_its_nested_place() {
        let mut comp = EffectCfg::new("tube-compressor", true, "", &[("threshold", -20.0), ("ratio", 4.0), ("warmth", 0.0), ("makeup", 0.0), ("attack", 1.0)]);
        comp.sc_src = "voice".into();
        let mut grp = EffectCfg::new("group", true, "Rack", &[]);
        grp.effects = vec![comp];
        let f = FxFile { chains: vec![ChainCfg { name: "Duck".into(), about: String::new(), effects: vec![grp] }], presets: vec![], active: String::new() };
        f.check().unwrap();
        let bank = Bank::new(f, None);
        let mut c = Chain::new("Duck", 48_000, 2);
        let mut v = vec![0.01f32; 4800 * 2];
        c.process(&bank, &mut v);
        assert_eq!(c.sc_wants, vec![(vec![0, 0], "voice".to_string(), true)], "sync cached the nested pick");
        c.arm_sidechain(&[0, 0], &vec![1.0f32; 4800 * 2]);
        let mut v = vec![0.01f32; 4800 * 2];
        c.process(&bank, &mut v);
        let tail = v[v.len() / 2..].iter().fold(0f32, |m, x| m.max(x.abs()));
        assert!(tail < 0.005, "the nested armed pick ducked the quiet own sound to {tail}");
    }

    #[test]
    fn values_clamp_switches_picks_and_ranges() {
        let e = EffectCfg::new("gate", true, "", &[("flip", 0.7), ("open", -200.0)]);
        let v = e.values();
        assert_eq!(v[7], 1.0, "a switch over half is on");
        assert_eq!(v[0], -90.0, "a number holds its end of the range");
        let e = EffectCfg::new("speaker", true, "", &[("type", 2.6)]);
        assert_eq!(e.values()[0], 3.0, "a pick lands on a whole choice");
    }

    #[test]
    fn unreadable_bytes_are_kept_aside_and_left_alone() {
        let dir = std::env::temp_dir().join(format!("etcher-fx-test-{}-h1bak", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("effects.json");
        let bytes = [0xffu8, 0xfe, 0x00, 0x61];
        std::fs::write(&path, bytes).unwrap();
        let err = Bank::load(path.clone()).err().expect("unreadable bytes are kept aside, not loaded");
        assert!(err.contains("Kept a copy"), "{err}");
        assert_eq!(std::fs::read(&path).unwrap(), bytes, "the original file is untouched");
        let kept: Vec<_> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).filter(|e| e.file_name().to_string_lossy().contains(".bak-")).collect();
        assert_eq!(kept.len(), 1, "one backup copy beside the file");
        assert_eq!(std::fs::read(kept[0].path()).unwrap(), bytes, "the copy holds the same bytes");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_no_op_update_does_not_rewrite_the_file() {
        let dir = std::env::temp_dir().join(format!("etcher-fx-test-{}-noop", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("effects.json");
        let raw = r#"{"chains":[{"name":"Voice","effects":[{"kind":"gate","on":true}]}],"presets":[]}"#;
        std::fs::write(&path, raw).unwrap();
        let bank = Bank::load(path.clone()).unwrap();
        let v = bank.version();
        bank.update(|_| Ok(())).unwrap();
        assert_eq!(bank.version(), v, "nothing changed, so no new version");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), raw, "and the file was not rewritten");
        bank.update(|f| {
            f.chains[0].about = "a real change".into();
            Ok(())
        })
        .unwrap();
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("a real change") && saved.contains("\"id\""), "a real change saves, ids and all: {saved}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preset_route_names_must_not_be_empty() {
        let mut f = seed();
        f.presets[0].routes = Some(BTreeMap::from([(String::new(), true)]));
        assert!(f.check().is_err(), "a nameless route would silently switch nothing");
        f.presets[0].routes = Some(BTreeMap::from([("Mic".to_string(), true)]));
        f.check().unwrap();
    }

    #[test]
    fn a_lowercase_ableton_name_is_still_pinned() {
        assert!(pinned("mic (ableton)"));
        assert!(pinned("Mic (ABLETON) "));
        assert!(!pinned("Mic (Ableton) extra"));
    }

    #[test]
    fn take_live_twice_refills_and_decays() {
        let bank = Bank::new(seed(), None);
        let mut c = Chain::new("Voice", 48_000, 2);
        let mut v = tone(4800, 2);
        c.process(&bank, &mut v);
        let first = c.take_live();
        assert!(first.input > 0.0, "the played block was metered");
        assert_eq!(first.reduction.len(), 5);
        assert_eq!(first.latency_ms.len(), 5);
        let second = c.take_live();
        assert!(second.input < first.input, "with nothing played since, the meter fell");
        assert!((second.input - first.input * 0.7).abs() < 1e-6, "{first:?} then {second:?}");
        assert_eq!(second.reduction.len(), 5, "and the per-step readings refill");
        assert_eq!(second.latency_ms.len(), 5);
    }

    #[test]
    fn a_missing_chain_is_found_when_the_bank_gains_it() {
        let bank = Bank::new(FxFile::default(), None);
        let mut c = Chain::new("Later", 48_000, 2);
        let mut v = tone(100, 2);
        c.process(&bank, &mut v);
        assert!(!c.found());
        bank.update(|f| {
            f.chains.push(ChainCfg { name: "Later".into(), about: String::new(), effects: vec![EffectCfg::new("volume", true, "", &[])] });
            Ok(())
        })
        .unwrap();
        let mut v = tone(100, 2);
        c.process(&bank, &mut v);
        assert!(c.found(), "the chain is there now");
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn the_denormal_guard_puts_the_flags_back() {
        fn csr() -> u32 {
            let mut v: u32 = 0;
            unsafe { std::arch::asm!("stmxcsr [{}]", in(reg) &mut v, options(nostack)); }
            v
        }
        let before = csr();
        {
            let _g = DenormalGuard::new();
            assert_eq!(csr() & 0x8040, 0x8040, "inside the guard both flags are set");
        }
        assert_eq!(csr(), before, "dropping the guard restores the saved flags exactly");
    }
}
