//! The VST 2.4 plugin interface, written out from the public layout of the
//! format (no Steinberg files). Sizes and offsets are for 64-bit Windows and
//! are checked in the tests below.

#![allow(non_snake_case, non_upper_case_globals, dead_code)]

use std::ffi::c_void;

/// 'VstP': the first four bytes of every AEffect.
pub const MAGIC: i32 = 0x5673_7450;

pub type Dispatcher = unsafe extern "C" fn(*mut AEffect, i32, i32, isize, *mut c_void, f32) -> isize;
pub type Process = unsafe extern "C" fn(*mut AEffect, *mut *mut f32, *mut *mut f32, i32);
pub type SetParameter = unsafe extern "C" fn(*mut AEffect, i32, f32);
pub type GetParameter = unsafe extern "C" fn(*mut AEffect, i32) -> f32;
pub type HostCallback = unsafe extern "C" fn(*mut AEffect, i32, i32, isize, *mut c_void, f32) -> isize;
pub type PluginMain = unsafe extern "C" fn(HostCallback) -> *mut AEffect;

#[repr(C)]
pub struct AEffect {
    pub magic: i32,
    pub dispatcher: Option<Dispatcher>,
    /// Old accumulating process call.
    pub process: Option<Process>,
    pub setParameter: Option<SetParameter>,
    pub getParameter: Option<GetParameter>,
    pub numPrograms: i32,
    pub numParams: i32,
    pub numInputs: i32,
    pub numOutputs: i32,
    pub flags: i32,
    pub resvd1: isize,
    pub resvd2: isize,
    pub initialDelay: i32,
    pub realQualities: i32,
    pub offQualities: i32,
    pub ioRatio: f32,
    pub object: *mut c_void,
    /// Left for the host's own use; Etcher keeps its per-plugin context here.
    pub user: *mut c_void,
    pub uniqueID: i32,
    pub version: i32,
    pub processReplacing: Option<Process>,
    pub processDoubleReplacing: Option<Process>,
    pub future: [u8; 56],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ERect {
    pub top: i16,
    pub left: i16,
    pub bottom: i16,
    pub right: i16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VstTimeInfo {
    pub samplePos: f64,
    pub sampleRate: f64,
    pub nanoSeconds: f64,
    pub ppqPos: f64,
    pub tempo: f64,
    pub barStartPos: f64,
    pub cycleStartPos: f64,
    pub cycleEndPos: f64,
    pub timeSigNumerator: i32,
    pub timeSigDenominator: i32,
    pub smpteOffset: i32,
    pub smpteFrameRate: i32,
    pub samplesToNextClock: i32,
    pub flags: i32,
}

/// One MIDI message for a plugin (VstMidiEvent, 32 bytes). `deltaFrames` is
/// where in the block it lands.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct VstMidiEvent {
    /// `kVstMidiType`.
    pub kind: i32,
    /// `size_of::<VstMidiEvent>()`.
    pub byteSize: i32,
    pub deltaFrames: i32,
    pub flags: i32,
    pub noteLength: i32,
    pub noteOffset: i32,
    pub midiData: [u8; 4],
    pub detune: i8,
    pub noteOffVelocity: u8,
    pub reserved1: u8,
    pub reserved2: u8,
}

/// The most events one block hands to a VST2 plugin.
pub const MAX_VST_EVENTS: usize = 512;

/// VstEvents with room for `MAX_VST_EVENTS` pointers. The format declares two
/// and every host allocates what it needs; a plugin reads `numEvents` of them.
#[repr(C)]
pub struct VstEvents {
    pub numEvents: i32,
    pub reserved: isize,
    pub events: [*mut VstMidiEvent; MAX_VST_EVENTS],
}

// ---------------------------------------------------------------- AEffect flags
pub const effFlagsHasEditor: i32 = 1;
pub const effFlagsCanReplacing: i32 = 1 << 4;
pub const effFlagsProgramChunks: i32 = 1 << 5;
pub const effFlagsIsSynth: i32 = 1 << 8;
pub const effFlagsNoSoundInStop: i32 = 1 << 9;
pub const effFlagsCanDoubleReplacing: i32 = 1 << 12;

// ---------------------------------------------------------------- host to plugin
pub const effOpen: i32 = 0;
pub const effClose: i32 = 1;
pub const effSetProgram: i32 = 2;
pub const effGetProgram: i32 = 3;
pub const effGetProgramName: i32 = 5;
pub const effGetParamLabel: i32 = 6;
pub const effGetParamDisplay: i32 = 7;
pub const effGetParamName: i32 = 8;
pub const effSetSampleRate: i32 = 10;
pub const effSetBlockSize: i32 = 11;
pub const effMainsChanged: i32 = 12;
pub const effEditGetRect: i32 = 13;
pub const effEditOpen: i32 = 14;
pub const effEditClose: i32 = 15;
pub const effEditIdle: i32 = 19;
pub const effGetChunk: i32 = 23;
pub const effSetChunk: i32 = 24;
pub const effProcessEvents: i32 = 25;
pub const effGetPlugCategory: i32 = 35;
pub const effGetEffectName: i32 = 45;
pub const effGetVendorString: i32 = 47;
pub const effGetProductString: i32 = 48;
pub const effGetVendorVersion: i32 = 49;
pub const effCanDo: i32 = 51;
pub const effGetVstVersion: i32 = 58;
pub const effStartProcess: i32 = 71;
pub const effStopProcess: i32 = 72;

// ---------------------------------------------------------------- events
pub const kVstMidiType: i32 = 1;
pub const kVstMidiEventIsRealtime: i32 = 1;

// ---------------------------------------------------------------- plugin categories
pub const kPlugCategEffect: isize = 1;
pub const kPlugCategSynth: isize = 2;
pub const kPlugCategShell: isize = 10;

// ---------------------------------------------------------------- plugin to host
pub const audioMasterAutomate: i32 = 0;
pub const audioMasterVersion: i32 = 1;
pub const audioMasterCurrentId: i32 = 2;
pub const audioMasterIdle: i32 = 3;
pub const audioMasterGetTime: i32 = 7;
pub const audioMasterProcessEvents: i32 = 8;
pub const audioMasterIOChanged: i32 = 13;
pub const audioMasterNeedIdle: i32 = 14;
pub const audioMasterSizeWindow: i32 = 15;
pub const audioMasterGetSampleRate: i32 = 16;
pub const audioMasterGetBlockSize: i32 = 17;
pub const audioMasterGetInputLatency: i32 = 18;
pub const audioMasterGetOutputLatency: i32 = 19;
pub const audioMasterGetCurrentProcessLevel: i32 = 23;
pub const audioMasterGetAutomationState: i32 = 24;
pub const audioMasterGetVendorString: i32 = 32;
pub const audioMasterGetProductString: i32 = 33;
pub const audioMasterGetVendorVersion: i32 = 34;
pub const audioMasterCanDo: i32 = 37;
pub const audioMasterGetLanguage: i32 = 38;
pub const audioMasterUpdateDisplay: i32 = 42;
pub const audioMasterBeginEdit: i32 = 43;
pub const audioMasterEndEdit: i32 = 44;

// ---------------------------------------------------------------- VstTimeInfo flags
pub const kVstTransportChanged: i32 = 1;
pub const kVstTransportPlaying: i32 = 1 << 1;
pub const kVstPpqPosValid: i32 = 1 << 9;
pub const kVstTempoValid: i32 = 1 << 10;
pub const kVstBarsValid: i32 = 1 << 11;
pub const kVstTimeSigValid: i32 = 1 << 13;

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    #[test]
    fn aeffect_matches_the_vst24_x64_layout() {
        assert_eq!(size_of::<AEffect>(), 192);
        assert_eq!(offset_of!(AEffect, magic), 0);
        assert_eq!(offset_of!(AEffect, dispatcher), 8);
        assert_eq!(offset_of!(AEffect, process), 16);
        assert_eq!(offset_of!(AEffect, setParameter), 24);
        assert_eq!(offset_of!(AEffect, getParameter), 32);
        assert_eq!(offset_of!(AEffect, numPrograms), 40);
        assert_eq!(offset_of!(AEffect, numParams), 44);
        assert_eq!(offset_of!(AEffect, numInputs), 48);
        assert_eq!(offset_of!(AEffect, numOutputs), 52);
        assert_eq!(offset_of!(AEffect, flags), 56);
        assert_eq!(offset_of!(AEffect, resvd1), 64);
        assert_eq!(offset_of!(AEffect, resvd2), 72);
        assert_eq!(offset_of!(AEffect, initialDelay), 80);
        assert_eq!(offset_of!(AEffect, realQualities), 84);
        assert_eq!(offset_of!(AEffect, offQualities), 88);
        assert_eq!(offset_of!(AEffect, ioRatio), 92);
        assert_eq!(offset_of!(AEffect, object), 96);
        assert_eq!(offset_of!(AEffect, user), 104);
        assert_eq!(offset_of!(AEffect, uniqueID), 112);
        assert_eq!(offset_of!(AEffect, version), 116);
        assert_eq!(offset_of!(AEffect, processReplacing), 120);
        assert_eq!(offset_of!(AEffect, processDoubleReplacing), 128);
        assert_eq!(offset_of!(AEffect, future), 136);
    }

    #[test]
    fn time_info_and_rect_match_the_format() {
        assert_eq!(size_of::<VstTimeInfo>(), 88);
        assert_eq!(offset_of!(VstTimeInfo, sampleRate), 8);
        assert_eq!(offset_of!(VstTimeInfo, ppqPos), 24);
        assert_eq!(offset_of!(VstTimeInfo, tempo), 32);
        assert_eq!(offset_of!(VstTimeInfo, barStartPos), 40);
        assert_eq!(offset_of!(VstTimeInfo, timeSigNumerator), 64);
        assert_eq!(offset_of!(VstTimeInfo, flags), 84);
        assert_eq!(size_of::<ERect>(), 8);
        assert_eq!(offset_of!(ERect, left), 2);
        assert_eq!(offset_of!(ERect, bottom), 4);
    }

    #[test]
    fn midi_events_match_the_format() {
        assert_eq!(size_of::<VstMidiEvent>(), 32);
        assert_eq!(offset_of!(VstMidiEvent, kind), 0);
        assert_eq!(offset_of!(VstMidiEvent, byteSize), 4);
        assert_eq!(offset_of!(VstMidiEvent, deltaFrames), 8);
        assert_eq!(offset_of!(VstMidiEvent, flags), 12);
        assert_eq!(offset_of!(VstMidiEvent, noteLength), 16);
        assert_eq!(offset_of!(VstMidiEvent, noteOffset), 20);
        assert_eq!(offset_of!(VstMidiEvent, midiData), 24);
        assert_eq!(offset_of!(VstMidiEvent, detune), 28);
        assert_eq!(offset_of!(VstMidiEvent, noteOffVelocity), 29);
        // The pointer list starts after the count and the reserved word.
        assert_eq!(offset_of!(VstEvents, numEvents), 0);
        assert_eq!(offset_of!(VstEvents, reserved), 8);
        assert_eq!(offset_of!(VstEvents, events), 16);
    }

    #[test]
    fn magic_spells_vstp() {
        assert_eq!(MAGIC.to_be_bytes(), *b"VstP");
    }
}
