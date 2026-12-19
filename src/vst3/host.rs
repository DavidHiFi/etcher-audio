//! The objects Etcher hands to a plugin: who the host is, messages between the
//! plugin's two halves, a memory stream for saving and loading its state, the
//! edit handler its window reports knob moves to, the parameter-change lists
//! the audio side reads, and the frame its window asks to resize through.

#![allow(non_snake_case)]

use std::collections::HashMap;
use std::ffi::{c_void, CStr, CString};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use vst3::Steinberg::Vst::IAttributeList_::AttrID;
use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{Class, ComWrapper, Interface};

fn same(t: *const TUID, g: &[u8; 16]) -> bool {
    !t.is_null() && unsafe { (*t).map(|x| x as u8) } == *g
}

fn key(id: AttrID) -> Option<String> {
    (!id.is_null()).then(|| unsafe { CStr::from_ptr(id) }.to_string_lossy().into_owned())
}

// ---------------------------------------------------------------- host app

pub struct HostApp;

impl Class for HostApp {
    type Interfaces = (IHostApplication,);
}

impl IHostApplicationTrait for HostApp {
    unsafe fn getName(&self, name: *mut String128) -> tresult {
        if name.is_null() {
            return kInvalidArgument;
        }
        let n = &mut *name;
        n.fill(0);
        for (d, s) in n.iter_mut().zip("Etcher".encode_utf16()) {
            *d = s as TChar;
        }
        kResultOk
    }

    unsafe fn createInstance(&self, cid: *mut TUID, iid: *mut TUID, obj: *mut *mut c_void) -> tresult {
        if obj.is_null() {
            return kInvalidArgument;
        }
        *obj = std::ptr::null_mut();
        let msg = <IMessage as Interface>::IID;
        let list = <IAttributeList as Interface>::IID;
        if same(cid, &msg) && same(iid, &msg) {
            if let Some(p) = ComWrapper::new(Message::default()).to_com_ptr::<IMessage>() {
                *obj = p.into_raw() as *mut c_void;
                return kResultOk;
            }
        }
        if same(cid, &list) && same(iid, &list) {
            if let Some(p) = ComWrapper::new(AttrList::default()).to_com_ptr::<IAttributeList>() {
                *obj = p.into_raw() as *mut c_void;
                return kResultOk;
            }
        }
        kResultFalse
    }
}

// ---------------------------------------------------------------- messages

#[derive(Default)]
pub struct Message {
    id: Mutex<Option<CString>>,
    attrs: Mutex<Option<vst3::ComPtr<IAttributeList>>>,
}

unsafe impl Send for Message {}
unsafe impl Sync for Message {}

impl Class for Message {
    type Interfaces = (IMessage,);
}

impl IMessageTrait for Message {
    unsafe fn getMessageID(&self) -> FIDString {
        match &*self.id.lock().unwrap() {
            Some(c) => c.as_ptr(),
            None => std::ptr::null(),
        }
    }

    unsafe fn setMessageID(&self, id: FIDString) {
        *self.id.lock().unwrap() = (!id.is_null()).then(|| CStr::from_ptr(id).to_owned());
    }

    unsafe fn getAttributes(&self) -> *mut IAttributeList {
        let mut g = self.attrs.lock().unwrap();
        if g.is_none() {
            *g = ComWrapper::new(AttrList::default()).to_com_ptr::<IAttributeList>();
        }
        g.as_ref().map(|p| p.as_ptr()).unwrap_or(std::ptr::null_mut())
    }
}

enum Attr {
    Int(i64),
    Float(f64),
    Str(Vec<u16>),
    Bin(Vec<u8>),
}

#[derive(Default)]
pub struct AttrList {
    map: Mutex<HashMap<String, Attr>>,
}

impl Class for AttrList {
    type Interfaces = (IAttributeList,);
}

impl IAttributeListTrait for AttrList {
    unsafe fn setInt(&self, id: AttrID, value: int64) -> tresult {
        let Some(k) = key(id) else { return kInvalidArgument };
        self.map.lock().unwrap().insert(k, Attr::Int(value));
        kResultOk
    }

    unsafe fn getInt(&self, id: AttrID, value: *mut int64) -> tresult {
        let g = self.map.lock().unwrap();
        match (key(id).and_then(|k| g.get(&k)), value.is_null()) {
            (Some(Attr::Int(v)), false) => {
                *value = *v;
                kResultOk
            }
            _ => kResultFalse,
        }
    }

    unsafe fn setFloat(&self, id: AttrID, value: f64) -> tresult {
        let Some(k) = key(id) else { return kInvalidArgument };
        self.map.lock().unwrap().insert(k, Attr::Float(value));
        kResultOk
    }

    unsafe fn getFloat(&self, id: AttrID, value: *mut f64) -> tresult {
        let g = self.map.lock().unwrap();
        match (key(id).and_then(|k| g.get(&k)), value.is_null()) {
            (Some(Attr::Float(v)), false) => {
                *value = *v;
                kResultOk
            }
            _ => kResultFalse,
        }
    }

    unsafe fn setString(&self, id: AttrID, string: *const TChar) -> tresult {
        let Some(k) = key(id) else { return kInvalidArgument };
        let mut v = Vec::new();
        if !string.is_null() {
            let mut i = 0;
            while *string.add(i) != 0 {
                v.push(*string.add(i) as u16);
                i += 1;
            }
        }
        self.map.lock().unwrap().insert(k, Attr::Str(v));
        kResultOk
    }

    unsafe fn getString(&self, id: AttrID, string: *mut TChar, sizeInBytes: uint32) -> tresult {
        let g = self.map.lock().unwrap();
        let (Some(Attr::Str(v)), false) = (key(id).and_then(|k| g.get(&k)), string.is_null()) else { return kResultFalse };
        let cap = (sizeInBytes as usize / 2).saturating_sub(1);
        let n = v.len().min(cap);
        for (i, c) in v[..n].iter().enumerate() {
            *string.add(i) = *c as TChar;
        }
        if sizeInBytes >= 2 {
            *string.add(n) = 0;
        }
        kResultOk
    }

    unsafe fn setBinary(&self, id: AttrID, data: *const c_void, sizeInBytes: uint32) -> tresult {
        let Some(k) = key(id) else { return kInvalidArgument };
        let v = if data.is_null() { Vec::new() } else { std::slice::from_raw_parts(data as *const u8, sizeInBytes as usize).to_vec() };
        self.map.lock().unwrap().insert(k, Attr::Bin(v));
        kResultOk
    }

    unsafe fn getBinary(&self, id: AttrID, data: *mut *const c_void, sizeInBytes: *mut uint32) -> tresult {
        let g = self.map.lock().unwrap();
        match (key(id).and_then(|k| g.get(&k)), data.is_null() || sizeInBytes.is_null()) {
            (Some(Attr::Bin(v)), false) => {
                // The bytes stay put until the attribute is set again.
                *data = v.as_ptr() as *const c_void;
                *sizeInBytes = v.len() as u32;
                kResultOk
            }
            _ => kResultFalse,
        }
    }
}

// ---------------------------------------------------------------- memory stream

/// The most a plugin's saved state may grow to in memory. Past this the
/// stream refuses the write instead of letting a corrupt or hostile plugin
/// eat the whole machine from the plugin thread.
pub const MAX_STREAM: usize = 256 * 1024 * 1024;

/// A growable byte buffer the plugin reads its state from or writes it into.
#[derive(Default)]
pub struct MemStream {
    inner: Mutex<(Vec<u8>, usize)>,
}

impl MemStream {
    pub fn with(bytes: Vec<u8>) -> Self {
        Self { inner: Mutex::new((bytes, 0)) }
    }

    pub fn bytes(&self) -> Vec<u8> {
        self.inner.lock().unwrap().0.clone()
    }
}

impl Class for MemStream {
    type Interfaces = (IBStream,);
}

impl IBStreamTrait for MemStream {
    unsafe fn read(&self, buffer: *mut c_void, numBytes: int32, numBytesRead: *mut int32) -> tresult {
        let mut g = self.inner.lock().unwrap();
        let (data, pos) = &mut *g;
        let n = (numBytes.max(0) as usize).min(data.len().saturating_sub(*pos));
        if n > 0 && !buffer.is_null() {
            std::ptr::copy_nonoverlapping(data.as_ptr().add(*pos), buffer as *mut u8, n);
        }
        *pos += n;
        if !numBytesRead.is_null() {
            *numBytesRead = n as i32;
        }
        // Nothing read (end of the stream, or a zero-length ask): say so.
        // Reporting success with 0 bytes can spin a plugin that loops
        // expecting an eventual failure.
        if n == 0 {
            kResultFalse
        } else {
            kResultOk
        }
    }

    unsafe fn write(&self, buffer: *mut c_void, numBytes: int32, numBytesWritten: *mut int32) -> tresult {
        if buffer.is_null() || numBytes < 0 {
            return kInvalidArgument;
        }
        let mut g = self.inner.lock().unwrap();
        let (data, pos) = &mut *g;
        let n = numBytes as usize;
        if pos.saturating_add(n) > MAX_STREAM {
            return kResultFalse;
        }
        if data.len() < *pos + n {
            data.resize(*pos + n, 0);
        }
        std::ptr::copy_nonoverlapping(buffer as *const u8, data.as_mut_ptr().add(*pos), n);
        *pos += n;
        if !numBytesWritten.is_null() {
            *numBytesWritten = numBytes;
        }
        kResultOk
    }

    unsafe fn seek(&self, pos: int64, mode: int32, result: *mut int64) -> tresult {
        let mut g = self.inner.lock().unwrap();
        let len = g.0.len() as i64;
        let base = match mode {
            IBStream_::IStreamSeekMode_::kIBSeekSet => 0,
            IBStream_::IStreamSeekMode_::kIBSeekCur => g.1 as i64,
            IBStream_::IStreamSeekMode_::kIBSeekEnd => len,
            _ => return kInvalidArgument,
        };
        // Never seek past the end: a plugin that trusts the reported
        // position would then read unwritten zeros as if they were state.
        let p = (base + pos).clamp(0, len);
        g.1 = p as usize;
        if !result.is_null() {
            *result = p;
        }
        kResultOk
    }

    unsafe fn tell(&self, pos: *mut int64) -> tresult {
        if pos.is_null() {
            return kInvalidArgument;
        }
        *pos = self.inner.lock().unwrap().1 as i64;
        kResultOk
    }
}

// ---------------------------------------------------------------- edit handler

/// What the plugin's window and controller tell the host.
#[derive(Default)]
pub struct Edits {
    /// Knob moves waiting for the next audio block: (parameter, 0-1 value).
    pub queue: Mutex<Vec<(u32, f64)>>,
    /// The plugin asked for its latency to be read again.
    pub latency_changed: AtomicBool,
    /// Something changed that the saved state should pick up.
    pub dirty: AtomicBool,
    pub touched: AtomicU32,
    /// Every `restartComponent` flag raised since the last reconcile, ORed
    /// together (`RestartFlags_` bits). The audio side posts one plugin-thread
    /// reconcile job when this is non-zero; the job takes the bits with
    /// `take_restart` and re-reads buses, controllers and parameters.
    pub restart: AtomicU32,
    /// How often the plugin asked the host to open its editor
    /// (`requestOpenEditor`). Counted (and logged once) because Etcher has
    /// no bank/chain context in the handler to open one with yet.
    pub editor_requests: AtomicU32,
    /// Window knob moves dropped because the queue was already full.
    pub dropped_edits: AtomicU32,
}

impl Edits {
    pub fn restart_flags(&self) -> u32 {
        self.restart.load(Ordering::Relaxed)
    }

    /// Take every restart flag raised so far, leaving none behind.
    pub fn take_restart(&self) -> u32 {
        self.restart.swap(0, Ordering::Relaxed)
    }
}

pub struct Handler {
    pub edits: Arc<Edits>,
}

impl Class for Handler {
    type Interfaces = (IComponentHandler, IComponentHandler2);
}

impl IComponentHandlerTrait for Handler {
    unsafe fn beginEdit(&self, _id: ParamID) -> tresult {
        kResultOk
    }

    unsafe fn performEdit(&self, id: ParamID, valueNormalized: ParamValue) -> tresult {
        let mut q = self.edits.queue.lock().unwrap();
        // Keep the queue short if audio is not running: newest value wins.
        if let Some(e) = q.iter_mut().find(|e| e.0 == id) {
            e.1 = valueNormalized;
        } else if q.len() < 4096 {
            q.push((id, valueNormalized));
        } else if self.edits.dropped_edits.fetch_add(1, Ordering::Relaxed) == 0 {
            crate::applog::warn("plugins", "a plugin window is moving knobs faster than audio blocks can take them; some moves were dropped");
        }
        self.edits.dirty.store(true, Ordering::Relaxed);
        self.edits.touched.fetch_add(1, Ordering::Relaxed);
        kResultOk
    }

    unsafe fn endEdit(&self, _id: ParamID) -> tresult {
        kResultOk
    }

    unsafe fn restartComponent(&self, flags: int32) -> tresult {
        // Every flag is kept, not just latency: the reconciler (plugin.rs)
        // re-reads buses, arrangements, the controller map and parameter
        // metadata for the IO/routing/reload/mapping bits, so a change made
        // in the plugin's own window lands in the running chain.
        self.edits.restart.fetch_or(flags as u32, Ordering::Relaxed);
        if flags & RestartFlags_::kLatencyChanged as i32 != 0 {
            self.edits.latency_changed.store(true, Ordering::Relaxed);
        }
        self.edits.dirty.store(true, Ordering::Relaxed);
        kResultOk
    }
}

impl IComponentHandler2Trait for Handler {
    unsafe fn setDirty(&self, state: TBool) -> tresult {
        if state != 0 {
            self.edits.dirty.store(true, Ordering::Relaxed);
        }
        kResultOk
    }

    unsafe fn requestOpenEditor(&self, _name: FIDString) -> tresult {
        // Counted and said once rather than silently refused: opening the
        // window for real needs the bank/chain/on-close wiring that lives
        // in `live.rs`, which the handler cannot reach from here (F19).
        if self.edits.editor_requests.fetch_add(1, Ordering::Relaxed) == 0 {
            crate::applog::warn("plugins", "a plugin asked the host to open its editor; Etcher cannot open it from there yet (open the plugin window from the plugin list instead)");
        }
        kNotImplemented
    }

    unsafe fn startGroupEdit(&self) -> tresult {
        kResultOk
    }

    unsafe fn finishGroupEdit(&self) -> tresult {
        kResultOk
    }
}

// ---------------------------------------------------------------- parameter changes

/// One parameter's points for one block. Only the audio thread touches these,
/// so the lock never waits.
pub struct Queue {
    pub inner: Mutex<(u32, Vec<(i32, f64)>)>,
}

impl Class for Queue {
    type Interfaces = (IParamValueQueue,);
}

impl IParamValueQueueTrait for Queue {
    unsafe fn getParameterId(&self) -> ParamID {
        self.inner.lock().unwrap().0
    }

    unsafe fn getPointCount(&self) -> int32 {
        self.inner.lock().unwrap().1.len() as i32
    }

    unsafe fn getPoint(&self, index: int32, sampleOffset: *mut int32, value: *mut ParamValue) -> tresult {
        let g = self.inner.lock().unwrap();
        let Some(&(o, v)) = g.1.get(index.max(0) as usize) else { return kResultFalse };
        if !sampleOffset.is_null() {
            *sampleOffset = o;
        }
        if !value.is_null() {
            *value = v;
        }
        kResultOk
    }

    unsafe fn addPoint(&self, sampleOffset: int32, value: ParamValue, index: *mut int32) -> tresult {
        let mut g = self.inner.lock().unwrap();
        if g.1.len() >= 64 {
            return kResultFalse;
        }
        g.1.push((sampleOffset, value));
        if !index.is_null() {
            *index = g.1.len() as i32 - 1;
        }
        kResultOk
    }
}

/// The list of parameter queues for one block. Queues are made up front so
/// the audio thread never allocates a COM object.
pub struct Changes {
    queues: Vec<ComWrapper<Queue>>,
    used: Mutex<usize>,
    /// Points and queues dropped because the caps were full, this block and
    /// counting. The audio side can log it instead of losing moves silently.
    dropped: AtomicU32,
}

pub const MAX_CHANGES: usize = 128;

impl Default for Changes {
    fn default() -> Self {
        let mut queues = Vec::with_capacity(MAX_CHANGES);
        for _ in 0..MAX_CHANGES {
            queues.push(ComWrapper::new(Queue { inner: Mutex::new((0, Vec::with_capacity(64))) }));
        }
        Self { queues, used: Mutex::new(0), dropped: AtomicU32::new(0) }
    }
}

unsafe impl Send for Changes {}
unsafe impl Sync for Changes {}

impl Changes {
    pub fn clear(&self) {
        let mut u = self.used.lock().unwrap();
        for q in &self.queues[..*u] {
            q.inner.lock().unwrap().1.clear();
        }
        *u = 0;
    }

    pub fn push(&self, id: u32, value: f64) {
        let mut u = self.used.lock().unwrap();
        if let Some(q) = self.queues[..*u].iter().find(|q| q.inner.lock().unwrap().0 == id) {
            let mut g = q.inner.lock().unwrap();
            g.1.clear();
            g.1.push((0, value));
            return;
        }
        if *u < self.queues.len() {
            let mut g = self.queues[*u].inner.lock().unwrap();
            g.0 = id;
            g.1.clear();
            g.1.push((0, value));
            *u += 1;
        } else {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Add one point `offset` frames into the block, after any already there
    /// (a queue's points must run in time order). A full queue keeps its last
    /// point and takes the newest value, so the final position always wins.
    pub fn add(&self, id: u32, offset: i32, value: f64) {
        let mut u = self.used.lock().unwrap();
        let at = match self.queues[..*u].iter().position(|q| q.inner.lock().unwrap().0 == id) {
            Some(p) => p,
            None if *u < self.queues.len() => {
                let mut g = self.queues[*u].inner.lock().unwrap();
                g.0 = id;
                g.1.clear();
                *u += 1;
                *u - 1
            }
            None => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                return;
            }
        };
        let mut g = self.queues[at].inner.lock().unwrap();
        let last = g.1.last().map_or(0, |p| p.0);
        let point = (offset.max(last), value);
        if g.1.len() < 64 {
            g.1.push(point);
        } else if let Some(p) = g.1.last_mut() {
            *p = point;
        }
    }

    pub fn len(&self) -> usize {
        *self.used.lock().unwrap()
    }

    /// Parameter moves dropped because every queue was already in use.
    pub fn dropped(&self) -> u32 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Every (parameter, last value) the plugin wrote this block.
    pub fn drain_last(&self, out: &mut Vec<(u32, f64)>) {
        let u = *self.used.lock().unwrap();
        for q in &self.queues[..u] {
            let g = q.inner.lock().unwrap();
            if let Some(&(_, v)) = g.1.last() {
                out.push((g.0, v));
            }
        }
    }
}

impl Class for Changes {
    type Interfaces = (IParameterChanges,);
}

impl IParameterChangesTrait for Changes {
    unsafe fn getParameterCount(&self) -> int32 {
        *self.used.lock().unwrap() as i32
    }

    unsafe fn getParameterData(&self, index: int32) -> *mut IParamValueQueue {
        let u = *self.used.lock().unwrap();
        match (index >= 0 && (index as usize) < u).then(|| &self.queues[index as usize]) {
            Some(q) => q.as_com_ref::<IParamValueQueue>().map(|r| r.as_ptr()).unwrap_or(std::ptr::null_mut()),
            None => std::ptr::null_mut(),
        }
    }

    unsafe fn addParameterData(&self, id: *const ParamID, index: *mut int32) -> *mut IParamValueQueue {
        if id.is_null() {
            return std::ptr::null_mut();
        }
        let id = *id;
        let mut u = self.used.lock().unwrap();
        let pos = match self.queues[..*u].iter().position(|q| q.inner.lock().unwrap().0 == id) {
            Some(p) => p,
            None if *u < self.queues.len() => {
                let mut g = self.queues[*u].inner.lock().unwrap();
                g.0 = id;
                g.1.clear();
                *u += 1;
                *u - 1
            }
            None => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                return std::ptr::null_mut();
            }
        };
        if !index.is_null() {
            *index = pos as i32;
        }
        self.queues[pos].as_com_ref::<IParamValueQueue>().map(|r| r.as_ptr()).unwrap_or(std::ptr::null_mut())
    }
}

// ---------------------------------------------------------------- note events

/// The notes one block plays, as the plugin reads them. Room for the most a
/// block can hold is made up front, so the audio thread never allocates.
pub struct EventList {
    events: Mutex<Vec<Event>>,
    /// True for a plugin's output list, which the plugin itself fills through
    /// `addEvent`; false for the input list the host fills for it.
    writable: AtomicBool,
}

impl Default for EventList {
    fn default() -> Self {
        Self { events: Mutex::new(Vec::with_capacity(crate::miditrack::MAX_EVENTS)), writable: AtomicBool::new(false) }
    }
}

impl EventList {
    pub fn clear(&self) {
        self.events.lock().unwrap().clear();
    }

    /// False when the block is already full and the event was dropped. A
    /// note-off is never the event a full block drops while its note-on
    /// sounded: it takes the oldest non-off event's place instead (the
    /// same rule the MIDI track applies before events reach the host).
    pub fn push(&self, e: Event) -> bool {
        let mut g = self.events.lock().unwrap();
        if g.len() >= crate::miditrack::MAX_EVENTS {
            let off = Event_::EventTypes_::kNoteOffEvent as u16;
            if e.r#type != off {
                return false;
            }
            match g.iter().position(|x| x.r#type != off) {
                Some(at) => {
                    g.remove(at);
                }
                None => return false,
            }
        }
        g.push(e);
        true
    }

    pub fn len(&self) -> usize {
        self.events.lock().unwrap().len()
    }

    pub fn get(&self, index: usize) -> Option<Event> {
        self.events.lock().unwrap().get(index).copied()
    }

    /// Allow the plugin to add events to this list (its output list).
    pub fn set_writable(&self, on: bool) {
        self.writable.store(on, Ordering::Relaxed);
    }

    /// Take every event the plugin wrote, leaving the list empty.
    pub fn drain_into(&self, out: &mut Vec<Event>) {
        out.append(&mut *self.events.lock().unwrap());
    }
}

impl Class for EventList {
    type Interfaces = (IEventList,);
}

impl IEventListTrait for EventList {
    unsafe fn getEventCount(&self) -> int32 {
        self.len() as i32
    }

    unsafe fn getEvent(&self, index: int32, e: *mut Event) -> tresult {
        if e.is_null() {
            return kInvalidArgument;
        }
        match usize::try_from(index).ok().and_then(|i| self.get(i)) {
            Some(v) => {
                *e = v;
                kResultOk
            }
            None => kResultFalse,
        }
    }

    unsafe fn addEvent(&self, e: *mut Event) -> tresult {
        if e.is_null() {
            return kInvalidArgument;
        }
        // The input list is the host's; only a plugin's output list takes
        // events from the plugin itself.
        if !self.writable.load(Ordering::Relaxed) {
            return kResultFalse;
        }
        if self.push(*e) {
            kResultOk
        } else {
            kResultFalse
        }
    }
}

/// A note on or off as the plugin reads it, `offset` frames into its block.
/// None for anything else: controllers and bend reach a plugin as settings.
/// The note carries no id (`-1`): see `note_event_with_id`.
pub fn note_event(ev: crate::miditrack::Ev, offset: i32) -> Option<Event> {
    note_event_with_id(ev, offset, -1)
}

/// Like `note_event`, carrying the id the runner gave this note-on, so an
/// MPE or note-expression plugin can tie the off (and any expression) to the
/// on. The off must carry the same id.
pub fn note_event_with_id(ev: crate::miditrack::Ev, offset: i32, note_id: i16) -> Option<Event> {
    use crate::miditrack::Ev;
    let mut e: Event = unsafe { std::mem::zeroed() };
    e.busIndex = 0;
    e.sampleOffset = offset.max(0);
    e.flags = Event_::EventFlags_::kIsLive as u16;
    match ev {
        Ev::NoteOn { ch, pitch, vel } => {
            e.r#type = Event_::EventTypes_::kNoteOnEvent as u16;
            e.__field0.noteOn = NoteOnEvent { channel: ch as i16, pitch: pitch as i16, tuning: 0.0, velocity: vel as f32 / 127.0, length: 0, noteId: note_id as i32 };
        }
        Ev::NoteOff { ch, pitch, vel } => {
            e.r#type = Event_::EventTypes_::kNoteOffEvent as u16;
            e.__field0.noteOff = NoteOffEvent { channel: ch as i16, pitch: pitch as i16, velocity: vel as f32 / 127.0, noteId: note_id as i32, tuning: 0.0 };
        }
        _ => return None,
    }
    Some(e)
}

#[cfg(test)]
mod note_tests {
    use super::*;
    use crate::miditrack::Ev;

    #[test]
    fn a_note_on_becomes_a_vst3_note_on() {
        let e = note_event(Ev::NoteOn { ch: 2, pitch: 60, vel: 127 }, 37).unwrap();
        assert_eq!(e.r#type, Event_::EventTypes_::kNoteOnEvent as u16);
        assert_eq!(e.sampleOffset, 37);
        assert_eq!(e.busIndex, 0);
        let n = unsafe { e.__field0.noteOn };
        assert_eq!((n.channel, n.pitch, n.noteId), (2, 60, -1));
        assert!((n.velocity - 1.0).abs() < 1e-6);
    }

    #[test]
    fn a_note_off_becomes_a_vst3_note_off() {
        let e = note_event(Ev::NoteOff { ch: 0, pitch: 72, vel: 64 }, 0).unwrap();
        assert_eq!(e.r#type, Event_::EventTypes_::kNoteOffEvent as u16);
        let n = unsafe { e.__field0.noteOff };
        assert_eq!((n.channel, n.pitch), (0, 72));
        assert!((n.velocity - 64.0 / 127.0).abs() < 1e-6);
    }

    #[test]
    fn controllers_are_not_note_events() {
        assert!(note_event(Ev::Cc { ch: 0, num: 1, val: 5 }, 0).is_none());
        assert!(note_event(Ev::Bend { ch: 0, val: 8192 }, 0).is_none());
    }

    #[test]
    fn the_plugin_reads_the_list_through_its_own_calls() {
        let l = EventList::default();
        assert!(l.push(note_event(Ev::NoteOn { ch: 0, pitch: 60, vel: 100 }, 5).unwrap()));
        assert!(l.push(note_event(Ev::NoteOff { ch: 0, pitch: 60, vel: 0 }, 9).unwrap()));
        unsafe {
            assert_eq!(l.getEventCount(), 2);
            let mut e: Event = std::mem::zeroed();
            assert_eq!(l.getEvent(1, &mut e), kResultOk);
            assert_eq!(e.sampleOffset, 9);
            assert_eq!(e.r#type, Event_::EventTypes_::kNoteOffEvent as u16);
            assert_eq!(l.getEvent(2, &mut e), kResultFalse);
            assert_eq!(l.getEvent(-1, &mut e), kResultFalse);
            assert_eq!(l.getEvent(0, std::ptr::null_mut()), kInvalidArgument);
        }
        l.clear();
        assert_eq!(l.len(), 0);
    }

    #[test]
    fn a_block_never_holds_more_than_its_room() {
        let l = EventList::default();
        let e = note_event(Ev::NoteOn { ch: 0, pitch: 60, vel: 100 }, 0).unwrap();
        for _ in 0..crate::miditrack::MAX_EVENTS {
            assert!(l.push(e));
        }
        assert!(!l.push(e));
        assert_eq!(l.len(), crate::miditrack::MAX_EVENTS);
    }

    #[test]
    fn a_full_list_drops_a_note_on_before_a_note_off() {
        let l = EventList::default();
        let on = note_event(Ev::NoteOn { ch: 0, pitch: 60, vel: 100 }, 0).unwrap();
        for _ in 0..crate::miditrack::MAX_EVENTS {
            assert!(l.push(on));
        }
        // Full: another note-on is refused, but a note-off makes room.
        assert!(!l.push(on));
        let off = note_event(Ev::NoteOff { ch: 0, pitch: 60, vel: 0 }, 9).unwrap();
        assert!(l.push(off), "the off gets in by taking a note-on's place");
        assert_eq!(l.len(), crate::miditrack::MAX_EVENTS);
        let offs = (0..l.len()).filter(|&i| {
            let e = l.get(i).unwrap();
            e.r#type == Event_::EventTypes_::kNoteOffEvent as u16
        }).count();
        assert_eq!(offs, 1, "exactly the off displaced one on");
        assert_eq!(l.get(l.len() - 1).unwrap().sampleOffset, 9, "the off is last, in time order");
    }

    #[test]
    fn controller_points_stay_in_time_order() {
        let c = Changes::default();
        c.add(7, 10, 0.25);
        c.add(7, 4, 0.5); // earlier than the last one: held at its time
        c.add(9, 3, 1.0);
        assert_eq!(c.len(), 2);
        unsafe {
            let q = c.getParameterData(0);
            assert!(!q.is_null());
        }
        let mut last = Vec::new();
        c.drain_last(&mut last);
        assert_eq!(last, vec![(7, 0.5), (9, 1.0)]);
        let pts: Vec<(i32, f64)> = c.queues[0].inner.lock().unwrap().1.clone();
        assert_eq!(pts, vec![(10, 0.25), (10, 0.5)]);
    }

    #[test]
    fn restart_component_keeps_every_flag() {
        let edits = Arc::new(Edits::default());
        let h = Handler { edits: Arc::clone(&edits) };
        unsafe {
            assert_eq!(h.restartComponent(RestartFlags_::kIoChanged as i32), kResultOk);
            assert_eq!(h.restartComponent(RestartFlags_::kMidiCCAssignmentChanged as i32 | RestartFlags_::kLatencyChanged as i32), kResultOk);
        }
        // Latency keeps its own flag for the cheap path, and every bit is
        // kept for the reconciler.
        assert!(edits.latency_changed.load(Ordering::Relaxed));
        let want = (RestartFlags_::kIoChanged | RestartFlags_::kMidiCCAssignmentChanged | RestartFlags_::kLatencyChanged) as u32;
        assert_eq!(edits.restart_flags(), want);
        assert_eq!(edits.take_restart(), want);
        assert_eq!(edits.restart_flags(), 0);
    }

    #[test]
    fn a_note_can_carry_its_id() {
        let e = note_event_with_id(Ev::NoteOn { ch: 1, pitch: 60, vel: 90 }, 3, 41).unwrap();
        assert_eq!(unsafe { e.__field0.noteOn.noteId }, 41);
        let e = note_event_with_id(Ev::NoteOff { ch: 1, pitch: 60, vel: 0 }, 3, 41).unwrap();
        assert_eq!(unsafe { e.__field0.noteOff.noteId }, 41);
        // The plain helper keeps the old no-id behaviour.
        let e = note_event(Ev::NoteOn { ch: 1, pitch: 60, vel: 90 }, 3).unwrap();
        assert_eq!(unsafe { e.__field0.noteOn.noteId }, -1);
    }

    #[test]
    fn a_plugin_output_list_takes_its_events() {
        use vst3::Steinberg::Vst::IEventListTrait;
        let l = EventList::default();
        let e = note_event(Ev::NoteOn { ch: 0, pitch: 60, vel: 100 }, 5).unwrap();
        unsafe {
            // The host's input list refuses plugin writes.
            assert_eq!(l.addEvent(&e as *const Event as *mut Event), kResultFalse);
            l.set_writable(true);
            assert_eq!(l.addEvent(&e as *const Event as *mut Event), kResultOk);
        }
        assert_eq!(l.len(), 1);
        let mut out = Vec::new();
        l.drain_into(&mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(l.len(), 0);
    }

    #[test]
    fn the_stream_clamps_seeks_and_fails_at_the_end() {
        use vst3::Steinberg::IBStreamTrait;
        let s = MemStream::with(vec![1, 2, 3]);
        unsafe {
            let mut at: i64 = -1;
            assert_eq!(s.seek(99, IBStream_::IStreamSeekMode_::kIBSeekSet as i32, &mut at), kResultOk);
            assert_eq!(at, 3);
            let mut buf = [0u8; 4];
            let mut read: i32 = -1;
            assert_eq!(s.read(buf.as_mut_ptr() as *mut c_void, 4, &mut read), kResultFalse);
            assert_eq!(read, 0);
            assert_eq!(s.seek(0, IBStream_::IStreamSeekMode_::kIBSeekSet as i32, &mut at), kResultOk);
            assert_eq!(s.read(buf.as_mut_ptr() as *mut c_void, 2, &mut read), kResultOk);
            assert_eq!((read, &buf[..2]), (2, &[1u8, 2][..]));
        }
    }

    #[test]
    fn a_full_queue_keeps_the_final_value() {
        let c = Changes::default();
        for i in 0..100 {
            c.add(1, i, i as f64 / 100.0);
        }
        let g = c.queues[0].inner.lock().unwrap();
        assert_eq!(g.1.len(), 64);
        assert_eq!(g.1.last().unwrap().1, 0.99);
    }
}
