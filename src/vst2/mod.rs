//! VST 2.4 plugin hosting: the old plugin format many people still own, such
//! as Pitchproof. A plugin is a .dll that is loaded into Etcher, set up the
//! way a DAW does it, fed the route's sound, and asked for its saved settings
//! (the "chunk") when the chain is stored.
//!
//! Threads follow the VST3 side: loading, settings and windows run on the
//! shared plugin thread (`crate::vst3::post_ui`), the router thread only
//! calls `Runner::process`.

pub mod abi;
pub mod editor;
pub mod host;
pub mod live;
pub mod scan;

pub use crate::vst3::{b64, unb64};

/// A plugin number (its UniqueId) as saved in a chain: decimal digits. Plugins
/// write it as a signed or unsigned 32-bit number, so both spellings load.
pub fn parse_uid(s: &str) -> Option<i32> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    s.parse::<u32>().map(|v| v as i32).ok().or_else(|| s.parse::<i32>().ok())
}

/// The way a plugin number is written in chains and caches.
pub fn uid_string(id: i32) -> String {
    (id as u32).to_string()
}

/// The four-letter name most plugin numbers spell, for display.
pub fn uid_chars(id: i32) -> String {
    let b = (id as u32).to_be_bytes();
    if b.iter().all(|c| c.is_ascii_graphic()) {
        String::from_utf8_lossy(&b).to_string()
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_numbers_read_both_ways() {
        assert_eq!(parse_uid("1886417519"), Some(1886417519));
        // Above i32::MAX the same bits come back as a negative number.
        assert_eq!(parse_uid("4294967295"), Some(-1));
        assert_eq!(parse_uid("-1"), Some(-1));
        assert_eq!(parse_uid(" "), None);
        assert_eq!(parse_uid("pitc"), None);
        assert_eq!(uid_string(-1), "4294967295");
        assert_eq!(uid_string(1886417519), "1886417519");
    }

    #[test]
    fn four_letter_names() {
        assert_eq!(uid_chars(0x7069_7463), "pitc");
        assert_eq!(uid_chars(0), "");
    }

    #[test]
    fn chunk_survives_base64() {
        let chunk: Vec<u8> = (0..=255u8).chain([0, 0, 7, 255]).collect();
        let text = b64(&chunk);
        assert_eq!(unb64(&text).unwrap(), chunk);
        assert!(unb64("not base64 !!").is_err());
    }
}
