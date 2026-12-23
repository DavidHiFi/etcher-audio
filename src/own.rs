//! Etcher's own Windows devices: the playback device of a track and the recording device of a return. The device
//! host keeps them in Windows; the sound goes through a piece of shared memory, with no Windows stream in between.

use etcher_devhost::ring::{self, Reader, Ring, Writer};
use etcher_devhost::{endpoints, serial, Kind};
use std::cell::{Cell, RefCell};

pub const RATE: u32 = ring::RATE;
pub const CHANNELS: u16 = ring::CHANNELS as u16;

/// What programs play into a track's device.
pub struct Listen {
    reader: RefCell<Reader>,
    gaps: Cell<u64>,
}

impl Listen {
    pub fn open(id: &str) -> Result<Listen, String> {
        let reader = ring::open_reader(id).map_err(|e| e.to_string())?;
        let gaps = Cell::new(reader.ring().counters().underruns);
        Ok(Listen { reader: RefCell::new(reader), gaps })
    }

    /// Fills `out`, silence at the end where nothing is playing. Returns the frames of sound.
    pub fn fill(&self, out: &mut [f32]) -> usize {
        self.reader.borrow_mut().fill(out)
    }

    /// Gaps in the sound since this was last asked.
    pub fn new_gaps(&self) -> u64 {
        let now = self.reader.borrow().ring().counters().underruns;
        now.saturating_sub(self.gaps.replace(now))
    }

    /// Frames waiting to be played.
    pub fn waiting(&self) -> usize {
        self.reader.borrow().ring().counters().fill as usize
    }
}

/// What programs record from a return's device.
pub struct Feed(RefCell<Writer>);

impl Feed {
    pub fn open(id: &str) -> Result<Feed, String> {
        ring::open_writer(id).map(|w| Feed(RefCell::new(w))).map_err(|e| e.to_string())
    }

    /// Never waits: what nobody records in time is dropped, so the whole block always counts as played.
    pub fn write(&self, data: &[f32]) -> usize {
        self.0.borrow_mut().write(data);
        data.len() / ring::CHANNELS
    }

    pub fn stop(&self) {
        self.0.borrow_mut().stop();
    }
}

/// The device's id in a saved route's key, "<id>:from" for a track's device and "<id>:to" for a return's.
pub fn id(key: &str, kind: Kind) -> Option<&str> {
    key.strip_suffix(if kind == Kind::Playback { ":from" } else { ":to" }).filter(|id| !id.is_empty())
}

/// Whether the device host has this device ready.
pub fn exists(key: &str, kind: Kind) -> bool {
    id(key, kind).is_some_and(|id| Ring::open(id, kind).is_ok())
}

/// The serial and name of every one of our devices Windows shows right now.
pub fn devices() -> Vec<(String, String)> {
    crate::wasapi::init_com();
    let found = endpoints::ours().unwrap_or_default();
    found.into_iter().map(|e| (e.serial, format!("{} ({})", e.name, e.maker))).collect()
}

/// The device's name as Windows shows it.
pub fn name(id: &str, kind: Kind) -> String {
    let serial = serial(id, kind);
    devices().into_iter().find(|d| d.0 == serial).map(|d| d.1).unwrap_or_else(|| format!("etcher:{id}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_names_a_device_and_its_side() {
        assert_eq!(id("Track:7:from", Kind::Playback), Some("Track:7"));
        assert_eq!(id("Track:7:from", Kind::Recording), None);
        assert_eq!(id("r1:to", Kind::Recording), Some("r1"));
        assert_eq!(id(":to", Kind::Recording), None);
        assert!(!exists("nobody made this:from", Kind::Playback));
    }
}
