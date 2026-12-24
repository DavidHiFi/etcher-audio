//! The list of devices, kept on disk.

use crate::Kind;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// pid.codes' id for private testing: legitimate on our own machines, but not in anything handed out. A public
/// release needs an id of its own, see the README. Each device keeps the id it was made with, so changing this
/// leaves existing devices as they are.
pub const VENDOR: u16 = 0x1209;
pub const PRODUCT: u16 = 0x0001;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub vendor: u16,
    pub product: u16,
    /// Windows has had it before, with its volume and choices already set.
    #[serde(default)]
    pub seen: bool,
    /// Taken away. Remembered so the same id comes back as the same device.
    #[serde(default)]
    pub removed: bool,
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct Contents {
    devices: Vec<Device>,
}

pub struct Store {
    path: PathBuf,
    contents: Contents,
}

impl Store {
    /// Reads the list. A damaged file is an error, never an empty list: that would take every device away.
    pub fn load(path: &Path) -> Result<Store, String> {
        let contents = match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| format!("{} is damaged: {e}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Contents::default(),
            Err(e) => return Err(format!("{} could not be read: {e}", path.display())),
        };
        Ok(Store { path: path.to_owned(), contents })
    }

    pub fn present(&self) -> impl Iterator<Item = &Device> {
        self.contents.devices.iter().filter(|d| !d.removed)
    }

    /// Makes a device or gives it a new name.
    pub fn put(&mut self, id: &str, name: &str, kind: Kind) -> Result<(), String> {
        if id.is_empty() || id.len() > 128 || id.chars().any(char::is_control) {
            return Err("A device needs an id of up to 128 characters".into());
        }
        let name = clean_name(name);
        if name.is_empty() {
            return Err("A device needs a name".into());
        }
        self.change(|devices| {
            match devices.iter_mut().find(|d| d.id == id) {
                Some(d) if d.kind != kind && !d.removed => {
                    return Err("That id already belongs to a device of the other kind".into());
                }
                Some(d) => {
                    if d.kind != kind {
                        (d.kind, d.seen) = (kind, false);
                    }
                    (d.name, d.removed) = (name, false);
                }
                None => devices.push(Device {
                    id: id.into(),
                    name,
                    kind,
                    vendor: VENDOR,
                    product: PRODUCT,
                    seen: false,
                    removed: false,
                }),
            }
            Ok(())
        })
    }

    pub fn remove(&mut self, id: &str) -> Result<(), String> {
        self.change(|devices| {
            let device = devices.iter_mut().find(|d| d.id == id && !d.removed).ok_or("There is no such device")?;
            device.removed = true;
            Ok(())
        })
    }

    pub fn mark_seen(&mut self, id: &str) -> Result<(), String> {
        self.change(|devices| {
            devices.iter_mut().filter(|d| d.id == id).for_each(|d| d.seen = true);
            Ok(())
        })
    }

    /// The USB ids ever given out here.
    pub fn usb_ids(&self) -> Vec<(u16, u16)> {
        let mut ids: Vec<_> = self.contents.devices.iter().map(|d| (d.vendor, d.product)).collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// Windows has forgotten every device.
    pub fn forget_seen(&mut self) -> Result<(), String> {
        self.change(|devices| {
            devices.iter_mut().for_each(|d| d.seen = false);
            Ok(())
        })
    }

    /// Changes the list on disk first, and in memory only once that worked.
    fn change(&mut self, edit: impl FnOnce(&mut Vec<Device>) -> Result<(), String>) -> Result<(), String> {
        let mut devices = self.contents.devices.clone();
        edit(&mut devices)?;
        if devices == self.contents.devices {
            return Ok(());
        }
        let contents = Contents { devices };
        let fail = |e: std::io::Error| format!("{} could not be saved: {e}", self.path.display());
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(fail)?;
        }
        let new = self.path.with_extension("new");
        std::fs::write(&new, serde_json::to_vec_pretty(&contents).unwrap()).map_err(fail)?;
        std::fs::rename(&new, &self.path).map_err(fail)?;
        self.contents = contents;
        Ok(())
    }
}

/// What Windows can show: no control characters, one space between words, up to 48 characters.
fn clean_name(name: &str) -> String {
    let plain: String = name.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let words = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    words.chars().take(48).collect::<String>().trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("etcher-devhost-{name}-{}", std::process::id())).join("devices.json")
    }

    #[test]
    fn devices_are_kept_renamed_and_brought_back() {
        let path = temp("store");
        let mut s = Store::load(&path).unwrap();
        s.put("a", "  Discord \n chat ", Kind::Playback).unwrap();
        s.put("b", "Mic", Kind::Recording).unwrap();
        s.mark_seen("a").unwrap();
        s.put("a", "Voice", Kind::Playback).unwrap();
        s.remove("b").unwrap();
        assert!(s.remove("b").is_err());
        assert!(s.put("a", "Voice", Kind::Recording).is_err());
        assert!(s.put("a", " \t", Kind::Playback).is_err());

        let s = Store::load(&path).unwrap();
        let all: Vec<_> = s.present().map(|d| (d.id.as_str(), d.name.as_str(), d.seen)).collect();
        assert_eq!(all, [("a", "Voice", true)]);
        assert_eq!(s.contents.devices.len(), 2);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_damaged_list_is_not_an_empty_one() {
        let path = temp("damaged");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{\"devices\":[{").unwrap();
        assert!(Store::load(&path).is_err());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn names_fit_windows() {
        assert_eq!(clean_name("\u{7}Bass\tand  drums "), "Bass and drums");
        assert_eq!(clean_name(&"é".repeat(60)).chars().count(), 48);
    }
}
