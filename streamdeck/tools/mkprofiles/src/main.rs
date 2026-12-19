//! Builds the three bundled Stream Deck profiles (Etcher Mixer, Etcher Track,
//! Etcher Fx) as .streamDeckProfile files, from code. Nothing here is a
//! hand-made profile: the ids are fixed, so a rebuild gives the same bytes.
//!
//!   mkprofiles <path to com.davidhifi.etcher.sdPlugin>
//!
//! The files land in <plugin>/profiles. The key layout must match what
//! src/actions.rs expects on each page.

use serde_json::{json, Map, Value};
use std::{fs, path::PathBuf};

const PLUGIN_UUID: &str = "com.davidhifi.etcher";
/// 15-key Stream Deck, which is also what profiles for a Stream Deck MK.2 use.
const MODEL: &str = "20GBA9901";

struct Key {
    col: u8,
    row: u8,
    action: &'static str,
    settings: Value,
}

fn k(col: u8, row: u8, action: &'static str, settings: Value) -> Key {
    Key { col, row, action, settings }
}

/// Back at the top left, Previous and Next at the bottom right, and 12 keys of
/// `slot_action` between them in reading order.
fn paged(slot_action: &'static str, prev: &'static str, next: &'static str) -> Vec<Key> {
    let mut v = vec![k(0, 0, "back", json!({})), k(3, 2, prev, json!({})), k(4, 2, next, json!({}))];
    let mut i = 0;
    for row in 0..3u8 {
        for col in 0..5u8 {
            if (col, row) == (0, 0) || (col, row) == (3, 2) || (col, row) == (4, 2) {
                continue;
            }
            v.push(k(col, row, slot_action, json!({"i": i})));
            i += 1;
        }
    }
    v
}

fn track_page() -> Vec<Key> {
    let mut v = vec![
        k(0, 0, "back", json!({})),
        k(1, 0, "tktile", json!({})),
        k(2, 0, "tkmute", json!({})),
        k(3, 0, "tksolo", json!({})),
        k(4, 0, "tkpan", json!({})),
        k(0, 1, "tkminus", json!({})),
        k(1, 1, "tkplus", json!({})),
        k(2, 1, "tkfx", json!({})),
        k(3, 2, "tkprev", json!({})),
        k(4, 2, "tknext", json!({})),
    ];
    let send_cells = [(3, 1), (4, 1), (0, 2), (1, 2), (2, 2)];
    for (i, (c, r)) in send_cells.iter().enumerate() {
        v.push(k(*c, *r, "tksend", json!({"i": i})));
    }
    v
}

/// A repeatable 128-bit id in GUID form, from a name.
fn guid(name: &str) -> String {
    let mut h: [u64; 2] = [0xcbf29ce484222325, 0x84222325cbf29ce4];
    for (n, b) in name.bytes().enumerate() {
        let i = n % 2;
        h[i] ^= b as u64;
        h[i] = h[i].wrapping_mul(0x100000001b3);
        h[1 - i] = h[1 - i].rotate_left(5) ^ h[i];
    }
    let (a, b) = (h[0], h[1]);
    format!(
        "{:08X}-{:04X}-4{:03X}-A{:03X}-{:012X}",
        (a >> 32) as u32,
        (a >> 16) as u16,
        (a & 0xfff) as u16,
        ((b >> 48) & 0xfff) as u16,
        b & 0xffff_ffff_ffff
    )
}

// A small zip writer: stored (no compression), UTF-8 names, fixed time.

fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (i, t) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB88320 ^ (c >> 1) } else { c >> 1 };
        }
        *t = c;
    }
    let mut c = !0u32;
    for b in data {
        c = table[((c ^ *b as u32) & 0xff) as usize] ^ (c >> 8);
    }
    !c
}

fn zip(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    const DATE: u16 = 0x0021; // 1980-01-01, so the bytes never change
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in files {
        let is_dir = name.ends_with('/');
        let crc = crc32(data);
        let off = out.len() as u32;
        let n = name.as_bytes();
        let common = |v: &mut Vec<u8>| {
            v.extend_from_slice(&20u16.to_le_bytes()); // version needed
            v.extend_from_slice(&0x0800u16.to_le_bytes()); // names are UTF-8
            v.extend_from_slice(&0u16.to_le_bytes()); // stored
            v.extend_from_slice(&0u16.to_le_bytes()); // time
            v.extend_from_slice(&DATE.to_le_bytes());
            v.extend_from_slice(&crc.to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&(n.len() as u16).to_le_bytes());
            v.extend_from_slice(&0u16.to_le_bytes()); // extra
        };
        out.extend_from_slice(&0x04034b50u32.to_le_bytes());
        common(&mut out);
        out.extend_from_slice(n);
        out.extend_from_slice(data);

        central.extend_from_slice(&0x02014b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // made by
        common(&mut central);
        central.extend_from_slice(&0u16.to_le_bytes()); // comment
        central.extend_from_slice(&0u16.to_le_bytes()); // disk
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&(if is_dir { 0x10u32 } else { 0 }).to_le_bytes());
        central.extend_from_slice(&off.to_le_bytes());
        central.extend_from_slice(n);
    }
    let cd_off = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x06054b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&cd_off.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn pretty(v: &Value) -> Vec<u8> {
    serde_json::to_vec_pretty(v).unwrap()
}

fn build(file: &str, title: &str, keys: &[Key], manifest: &Value) -> Result<Vec<(String, Vec<u8>)>, String> {
    let version = manifest["Version"].as_str().unwrap_or("1.0.0.0").to_string();
    let plugin_name = manifest["Name"].as_str().unwrap_or("Etcher").to_string();
    let name_of = |uuid: &str| -> Option<String> {
        manifest["Actions"].as_array()?.iter().find(|a| a["UUID"] == uuid).map(|a| a["Name"].as_str().unwrap_or("").to_string())
    };
    let profile = guid(&format!("profile/{file}"));
    let page = guid(&format!("page/{file}"));
    let root = format!("{profile}.sdProfile");

    let mut actions = Map::new();
    for key in keys {
        let uuid = format!("{PLUGIN_UUID}.{}", key.action);
        let name = name_of(&uuid).ok_or_else(|| format!("manifest has no action {uuid}"))?;
        let at = format!("{},{}", key.col, key.row);
        if actions.contains_key(&at) {
            return Err(format!("{file}: two keys at {at}"));
        }
        actions.insert(
            at.clone(),
            json!({
                "ActionID": guid(&format!("action/{file}/{at}")),
                "LinkedTitle": false,
                "Name": name,
                "Plugin": {"Name": plugin_name, "UUID": PLUGIN_UUID, "Version": version},
                "Resources": null,
                "Settings": key.settings,
                "State": 0,
                "States": [{}],
                "UUID": uuid,
            }),
        );
    }
    if actions.len() != 15 {
        return Err(format!("{file}: {} keys, wanted 15", actions.len()));
    }
    let page_manifest = json!({"Controllers": [{"Type": "Keypad", "Actions": Value::Object(actions)}], "Icon": "", "Name": ""});
    let top = json!({
        "Device": {"Model": MODEL, "UUID": ""},
        "InstalledByPluginUUID": PLUGIN_UUID,
        "Name": title,
        "PreconfiguredName": title,
        "Pages": {"Current": page, "Default": page, "Pages": [page]},
        "Version": "3.0",
    });
    Ok(vec![
        (format!("{root}/"), vec![]),
        (format!("{root}/manifest.json"), pretty(&top)),
        (format!("{root}/Images/"), vec![]),
        (format!("{root}/Profiles/"), vec![]),
        (format!("{root}/Profiles/{page}/"), vec![]),
        (format!("{root}/Profiles/{page}/manifest.json"), pretty(&page_manifest)),
        (format!("{root}/Profiles/{page}/Images/"), vec![]),
    ])
}

fn main() {
    let Some(plugin) = std::env::args().nth(1).map(PathBuf::from) else {
        eprintln!("usage: mkprofiles <path to com.davidhifi.etcher.sdPlugin>");
        std::process::exit(2);
    };
    let manifest: Value = serde_json::from_slice(&fs::read(plugin.join("manifest.json")).expect("manifest.json")).expect("manifest json");
    let pages: [(&str, &str, Vec<Key>); 3] = [
        ("EtcherMixer", "Etcher Mixer", paged("mslot", "mprev", "mnext")),
        ("EtcherTrack", "Etcher Track", track_page()),
        ("EtcherFx", "Etcher Fx", paged("fxslot", "fxprev", "fxnext")),
    ];
    let dir = plugin.join("profiles");
    fs::create_dir_all(&dir).unwrap();
    for (file, title, keys) in &pages {
        match build(file, title, keys, &manifest) {
            Ok(files) => {
                let bytes = zip(&files);
                fs::write(dir.join(format!("{file}.streamDeckProfile")), &bytes).unwrap();
                println!("{file}.streamDeckProfile  {} bytes", bytes.len());
            }
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
    }
}
