//! Gives every Etcher track its own playback device in Windows, and every return its own recording device.
//!
//! The engine only needs [`ring`]: open a device's ring by its id, then read or write float32 sound.

/// Adds a line to the host's log file.
#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => { $crate::win::log_line(&format!($($arg)*)) };
}

pub mod driver;
pub mod endpoints;
pub mod host;
pub mod http;
pub mod programs;
pub mod ring;
mod sound;
mod steer;
pub mod store;
// taken over whole, including parts not used yet
#[allow(dead_code)]
mod usb;
pub mod win;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Playback,
    Recording,
}

/// A device's USB serial number. Windows knows a device by its USB id and serial alone, so the same track is the
/// same Windows device for ever, whatever it is called.
pub fn serial(id: &str, kind: Kind) -> String {
    let hash = Sha256::digest(format!("{}:{id}", if kind == Kind::Playback { "playback" } else { "recording" }));
    let hex: String = hash[..8].iter().map(|b| format!("{b:02X}")).collect();
    format!("ET{hex}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Changing this changes every device Windows remembers.
    #[test]
    fn serials_never_change() {
        assert_eq!(serial("discord", Kind::Playback), "ETB1538BD7FF4DFD13");
        assert_eq!(serial("discord", Kind::Recording), "ETD7546436BFE995AA");
    }
}
