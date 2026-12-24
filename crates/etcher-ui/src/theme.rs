//! Colours, fonts and the one set of measurements every panel uses.

use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, FontId, Stroke};
use std::cell::Cell;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pal {
    pub crust: Color32,
    pub mantle: Color32,
    pub base: Color32,
    pub s0: Color32,
    pub s1: Color32,
    pub s2: Color32,
    pub dim: Color32,
    pub text: Color32,
    pub blue: Color32,
    pub mauve: Color32,
    pub lavender: Color32,
    pub green: Color32,
    pub yellow: Color32,
    pub peach: Color32,
    pub red: Color32,
    pub teal: Color32,
    pub sky: Color32,
    pub pink: Color32,
    /// Main accent and the far end of the hover edge.
    pub accent: Color32,
    pub accent2: Color32,
    pub dark: bool,
    /// Corner of a card; rows and fields derive from it.
    pub radius: u8,
    pub text_scale: f32,
    pub row_gap: f32,
}

pub const fn hex(u: u32) -> Color32 {
    Color32::from_rgb((u >> 16) as u8, (u >> 8) as u8, u as u8)
}

#[allow(clippy::too_many_arguments)]
const fn flavour(c: [u32; 18], dark: bool) -> Pal {
    Pal {
        crust: hex(c[0]),
        mantle: hex(c[1]),
        base: hex(c[2]),
        s0: hex(c[3]),
        s1: hex(c[4]),
        s2: hex(c[5]),
        dim: hex(c[6]),
        text: hex(c[7]),
        blue: hex(c[8]),
        mauve: hex(c[9]),
        lavender: hex(c[10]),
        green: hex(c[11]),
        yellow: hex(c[12]),
        peach: hex(c[13]),
        red: hex(c[14]),
        teal: hex(c[15]),
        sky: hex(c[16]),
        pink: hex(c[17]),
        accent: hex(c[8]),
        accent2: hex(c[9]),
        dark,
        radius: 12,
        text_scale: 1.0,
        row_gap: 4.0,
    }
}

pub const MOCHA: Pal = flavour(
    [
        0x11111B, 0x181825, 0x1E1E2E, 0x313244, 0x45475A, 0x585B70, 0xA6ADC8, 0xCDD6F4, 0x89B4FA, 0xCBA6F7, 0xB4BEFE,
        0xA6E3A1, 0xF9E2AF, 0xFAB387, 0xF38BA8, 0x94E2D5, 0x89DCEB, 0xF5C2E7,
    ],
    true,
);
pub const MACCHIATO: Pal = flavour(
    [
        0x181926, 0x1E2030, 0x24273A, 0x363A4F, 0x494D64, 0x5B6078, 0xA5ADCB, 0xCAD3F5, 0x8AADF4, 0xC6A0F6, 0xB7BDF8,
        0xA6DA95, 0xEED49F, 0xF5A97F, 0xED8796, 0x8BD5CA, 0x91D7E3, 0xF5BDE6,
    ],
    true,
);
pub const FRAPPE: Pal = flavour(
    [
        0x232634, 0x292C3C, 0x303446, 0x414559, 0x51576D, 0x626880, 0xB5BFE2, 0xC6D0F5, 0x8CAAEE, 0xCA9EE6, 0xBABBF1,
        0xA6D189, 0xE5C890, 0xEF9F76, 0xE78284, 0x81C8BE, 0x99D1DB, 0xF4B8E4,
    ],
    true,
);
pub const LATTE: Pal = flavour(
    [
        0xDCE0E8, 0xE6E9EF, 0xEFF1F5, 0xCCD0DA, 0xBCC0CC, 0xACB0BE, 0x5C5F77, 0x4C4F69, 0x1E66F5, 0x8839EF, 0x5A6CD8,
        0x2F7A1F, 0x9A5F0B, 0xB84A05, 0xD20F39, 0x127A80, 0x04759B, 0xB03A93,
    ],
    false,
);

pub const DARK_THEMES: [(&str, &str); 3] = [("mocha", "Mocha"), ("macchiato", "Macchiato"), ("frappe", "Frappé")];

pub fn by_name(n: &str) -> Pal {
    match n {
        "macchiato" => MACCHIATO,
        "frappe" => FRAPPE,
        "latte" => LATTE,
        _ => MOCHA,
    }
}

/// Moves `c` towards black or white until it stands out from `bg` by at least `least`.
fn stand_out(c: Color32, bg: Color32, least: f32) -> Color32 {
    let to = ink_on(bg);
    (0..=20).map(|i| mix(c, to, i as f32 / 20.0)).find(|&c| contrast(c, bg) >= least).unwrap_or(to)
}

/// The colours of an Ableton theme file (`.ask`). Its greys are often too close to read, so every
/// colour that carries words is moved until it can be read on this theme's own background.
pub fn from_ask(file: &str) -> Option<Pal> {
    let get = |tag: &str| {
        let at = file.split_once(&format!("<{tag} Value=\"#"))?.1;
        u32::from_str_radix(at.get(..6)?, 16).ok().map(hex)
    };
    if !file.contains("<Ableton") {
        return None;
    }
    let base = get("SurfaceBackground")?;
    let fore = get("ControlForeground")?;
    let dark = contrast(base, Color32::WHITE) >= contrast(base, Color32::BLACK);
    let back = |by: f32| mix(base, if dark { Color32::BLACK } else { Color32::WHITE }, by);
    let mut p = if dark { MOCHA } else { LATTE };
    p.base = base;
    p.mantle = back(0.18);
    p.crust = back(0.36);
    p.text = stand_out(fore, base, 7.0);
    p.dim = stand_out(get("TextDisabled").unwrap_or(fore), base, 4.6);
    p.s0 = mix(base, p.text, 0.10);
    p.s1 = mix(base, p.text, 0.20);
    p.s2 = mix(base, p.text, 0.30);
    let tint = |tag: &str, own: Color32| stand_out(get(tag).unwrap_or(own), base, 3.2);
    p.blue = tint("ChosenDefault", p.blue);
    p.mauve = tint("SelectionBackground", p.mauve);
    p.yellow = tint("ChosenAlternative", p.yellow);
    p.green = tint("ChosenPlay", p.green);
    p.red = tint("ChosenRecord", p.red);
    p.lavender = mix(p.blue, p.mauve, 0.5);
    (p.accent, p.accent2) = (p.blue, p.mauve);
    Some(p)
}

/// Every Ableton theme on this PC: (name, file), by name.
pub fn ask_files() -> Vec<(String, std::path::PathBuf)> {
    let list = |d: std::path::PathBuf| std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path());
    let mut v: Vec<_> = std::env::var_os("ProgramData")
        .into_iter()
        .flat_map(|d| list(std::path::Path::new(&d).join("Ableton")))
        .flat_map(|live| list(live.join("Resources").join("Themes")))
        .filter(|f| f.extension().is_some_and(|e| e.eq_ignore_ascii_case("ask")))
        .filter_map(|f| Some((f.file_stem()?.to_str()?.to_string(), f)))
        .collect();
    v.sort_by_key(|x| x.0.to_lowercase());
    v
}

thread_local! {
    static PAL: Cell<Pal> = const { Cell::new(MOCHA) };
}

/// The colours in use on this thread.
pub fn pal() -> Pal {
    PAL.with(|p| p.get())
}

pub fn set_pal(p: Pal) {
    PAL.with(|c| c.set(p));
}

/// "#89B4FA", "89b4fa", or a palette name such as "mauve".
pub fn parse_colour(s: &str) -> Option<Color32> {
    let p = pal();
    let s = s.trim();
    let named = match s.to_ascii_lowercase().as_str() {
        "blue" | "sapphire" => p.blue,
        "mauve" => p.mauve,
        "lavender" => p.lavender,
        "green" => p.green,
        "yellow" => p.yellow,
        "peach" => p.peach,
        "red" | "maroon" => p.red,
        "teal" => p.teal,
        "sky" => p.sky,
        "pink" | "flamingo" | "rosewater" => p.pink,
        _ => {
            let h = s.strip_prefix('#').unwrap_or(s);
            if h.len() != 6 {
                return None;
            }
            return u32::from_str_radix(h, 16).ok().map(hex);
        }
    };
    Some(named)
}

pub const STRIP_COLOURS: [(&str, &str); 10] = [
    ("blue", "Blue"),
    ("mauve", "Mauve"),
    ("lavender", "Lavender"),
    ("pink", "Pink"),
    ("red", "Red"),
    ("peach", "Peach"),
    ("yellow", "Yellow"),
    ("green", "Green"),
    ("teal", "Teal"),
    ("sky", "Sky"),
];

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t.clamp(0.0, 1.0)).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

fn lum(c: Color32) -> f32 {
    let f = |v: u8| {
        let v = v as f32 / 255.0;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
}

/// WCAG contrast ratio, 1 to 21.
pub fn contrast(a: Color32, b: Color32) -> f32 {
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

impl Pal {
    /// Words and icons on a control that can't be used just now.
    pub fn off_ink(&self) -> Color32 {
        mix(self.s0, self.dim, 0.85)
    }
}

/// Black-ish or white-ish text, whichever reads better on `bg`.
pub fn ink_on(bg: Color32) -> Color32 {
    let (d, l) = (hex(0x11111B), hex(0xF5F6FC));
    if contrast(bg, d) >= contrast(bg, l) { d } else { l }
}

pub fn f(size: f32) -> FontId {
    FontId::new(size * pal().text_scale, FontFamily::Proportional)
}

pub fn fb(size: f32) -> FontId {
    FontId::new(size * pal().text_scale, FontFamily::Name("bold".into()))
}

pub fn edge(c: Color32) -> Stroke {
    Stroke::new(2.0, c)
}

/// Nerd Font glyphs, one name each so no panel invents its own.
pub mod ic {
    pub const PLAY: &str = "\u{f040a}";
    pub const STOP: &str = "\u{f04db}";
    pub const REC: &str = "\u{f044a}";
    pub const BROWSER: &str = "\u{f0645}";
    pub const OPEN: &str = "\u{f0770}";
    pub const SAVE: &str = "\u{f0193}";
    pub const UNDO: &str = "\u{f054c}";
    pub const REDO: &str = "\u{f044e}";
    pub const COG: &str = "\u{f0493}";
    pub const DOWN: &str = "\u{f0140}";
    pub const RIGHT: &str = "\u{f0142}";
    pub const LEFT: &str = "\u{f0141}";
    pub const PLUS: &str = "\u{f0415}";
    pub const CLOSE: &str = "\u{f0156}";
    pub const CHECK: &str = "\u{f012c}";
    pub const SEARCH: &str = "\u{f0349}";
    pub const POWER: &str = "\u{f0425}";
    pub const WINDOW: &str = "\u{f05b1}";
    pub const MIC: &str = "\u{f036c}";
    pub const APP: &str = "\u{f08c6}";
    pub const MUSIC: &str = "\u{f075a}";
    pub const SPEAKER: &str = "\u{f04c3}";
    pub const HEADPHONES: &str = "\u{f02cb}";
    pub const GAME: &str = "\u{f0297}";
    pub const CHAT: &str = "\u{f0361}";
    pub const VIDEO: &str = "\u{f0567}";
    pub const DEVICE: &str = "\u{f066a}";
    pub const PLUG: &str = "\u{f06a5}";
    pub const WAVE: &str = "\u{f147d}";
    pub const PIANO: &str = "\u{f067d}";
    pub const WARN: &str = "\u{f0026}";
    pub const INFO: &str = "\u{f02fd}";
    pub const REFRESH: &str = "\u{f0450}";
    pub const TRASH: &str = "\u{f01b4}";
    pub const EDIT: &str = "\u{f03eb}";
    pub const FOLDER: &str = "\u{f024b}";
    pub const GRID: &str = "\u{f0570}";
    pub const LOOP: &str = "\u{f0456}";
    pub const MUTE: &str = "\u{f075f}";
    pub const DOT: &str = "\u{f09de}";
    pub const DEVICES: &str = "\u{f0e10}";
    pub const MORE: &str = "\u{f01d8}";
    pub const MOON: &str = "\u{f050e}";
    pub const PALETTE: &str = "\u{f03d8}";
    pub const CORNER: &str = "\u{f0607}";
    pub const FONT: &str = "\u{f06d6}";
    pub const SIZE: &str = "\u{f027f}";
    pub const TIMER: &str = "\u{f051b}";
    pub const BELL: &str = "\u{f009c}";
    pub const MOTION: &str = "\u{f05d8}";
    pub const BARS: &str = "\u{f0128}";
    pub const SENDS: &str = "\u{f00fb}";
    pub const TUNE: &str = "\u{f062e}";
    pub const GAUGE: &str = "\u{f029a}";
    pub const EYE: &str = "\u{f06d0}";
    pub const CHIP: &str = "\u{f061a}";
    pub const MEMORY: &str = "\u{f035b}";
    pub const SLEEP: &str = "\u{f04b2}";
    pub const LOCK: &str = "\u{f033e}";
    pub const TEMPO: &str = "\u{f07da}";
    pub const LOUD: &str = "\u{f057e}";
}

pub fn strip_icon(name: &str) -> &'static str {
    match name {
        "mic" => ic::MIC,
        "app" => ic::APP,
        "music" => ic::MUSIC,
        "speaker" => ic::SPEAKER,
        "headphones" => ic::HEADPHONES,
        "game" => ic::GAME,
        "chat" => ic::CHAT,
        "video" => ic::VIDEO,
        "midi" => ic::PIANO,
        "wave" => ic::WAVE,
        _ => "",
    }
}

pub const STRIP_ICONS: [(&str, &str); 11] = [
    ("", "No icon"),
    ("mic", "Microphone"),
    ("app", "App"),
    ("music", "Music"),
    ("speaker", "Speaker"),
    ("headphones", "Headphones"),
    ("game", "Game"),
    ("chat", "Chat"),
    ("video", "Video"),
    ("midi", "Keyboard"),
    ("wave", "Sound wave"),
];

/// `choice` is the saved setting: "mono", "sans" or "custom" with a file name in `custom`.
pub fn install_fonts(ctx: &egui::Context, choice: &str, custom: &str) {
    let mut defs = FontDefinitions::default();
    // Fonts put in by one person live beside their settings, not in the Windows folder.
    let own = std::env::var_os("LOCALAPPDATA").map(|d| std::path::PathBuf::from(d).join(r"Microsoft\Windows\Fonts"));
    let dirs: Vec<_> = [Some(std::path::PathBuf::from(r"C:\Windows\Fonts")), own].into_iter().flatten().collect();
    let read = |n: &str| dirs.iter().find_map(|d| std::fs::read(d.join(n)).ok()).map(FontData::from_owned);
    let icons = Some(FontData::from_static(include_bytes!("../assets/fonts/FiraCodeNerdFont-Regular.ttf")));
    let (reg, bold) = match choice {
        "sans" => (read("segoeui.ttf"), read("seguisb.ttf")),
        "custom" => {
            let f = custom.trim();
            let named = (!f.is_empty()).then(|| read(f).or_else(|| read(&format!("{f}.ttf")))).flatten();
            (named.clone(), named)
        }
        _ => (None, Some(FontData::from_static(include_bytes!("../assets/fonts/FiraCodeNerdFont-SemiBold.ttf")))),
    };
    let mut plain: Vec<String> = Vec::new();
    let mut strong: Vec<String> = Vec::new();
    let add = |defs: &mut FontDefinitions, name: &str, data: Option<FontData>, to: &mut Vec<String>| {
        if let Some(d) = data {
            defs.font_data.insert(name.into(), Arc::new(d));
            to.push(name.into());
        }
    };
    add(&mut defs, "text", reg, &mut plain);
    add(&mut defs, "text-bold", bold, &mut strong);
    add(&mut defs, "icons", icons, &mut plain);
    strong.extend(plain.iter().cloned());
    let fallback = defs.families[&FontFamily::Proportional].clone();
    plain.extend(fallback.iter().cloned());
    strong.extend(fallback);
    defs.families.insert(FontFamily::Proportional, plain.clone());
    defs.families.insert(FontFamily::Monospace, plain);
    defs.families.insert(FontFamily::Name("bold".into()), strong);
    ctx.set_fonts(defs);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_text_reads_on_every_surface() {
        for p in [MOCHA, MACCHIATO, FRAPPE, LATTE] {
            for bg in [p.crust, p.mantle, p.base, p.s0] {
                assert!(contrast(p.text, bg) >= 4.5, "text {:?} on {:?}", p.text, bg);
                assert!(contrast(p.dim, bg) >= 3.9, "quiet text {:?} on {bg:?} is {}", p.dim, contrast(p.dim, bg));
            }
            for c in [p.blue, p.mauve, p.green, p.yellow, p.red, p.peach, p.teal] {
                assert!(contrast(ink_on(c), c) >= 4.5, "ink on {c:?} is {}", contrast(ink_on(c), c));
            }
        }
    }

    #[test]
    fn a_control_that_is_off_still_reads() {
        for p in [MOCHA, MACCHIATO, FRAPPE, LATTE] {
            for bg in [p.base, p.s0] {
                assert!(contrast(p.off_ink(), bg) >= 3.0, "off {:?} on {bg:?} is {}", p.off_ink(), contrast(p.off_ink(), bg));
                assert!(contrast(p.off_ink(), bg) < contrast(p.text, bg));
            }
        }
    }

    #[test]
    fn colours_parse() {
        assert_eq!(parse_colour("#89B4FA"), Some(MOCHA.blue));
        assert_eq!(parse_colour("mauve"), Some(MOCHA.mauve));
        assert_eq!(parse_colour("nope"), None);
    }

    #[test]
    fn an_ableton_theme_stays_readable() {
        let ask = |bg: &str, fg: &str| format!("<Ableton><Theme><ControlForeground Value=\"{fg}\" /><TextDisabled Value=\"{bg}\" /><SurfaceBackground Value=\"{bg}\" /><ChosenDefault Value=\"{bg}\" /></Theme></Ableton>");
        for (bg, fg, dark) in [("#372c6d", "#e5e6e8", true), ("#d0d0d0", "#808080", false), ("#000000", "#101010", true), ("#8a8a8a", "#8b8b8b", false)] {
            let p = from_ask(&ask(bg, fg)).unwrap();
            assert_eq!(p.dark, dark, "{bg}");
            assert!(contrast(p.dim, p.base) >= 4.4 && contrast(p.text, p.base) >= 4.4, "{bg}");
            assert!(contrast(p.accent, p.base) >= 3.0, "{bg}");
        }
        assert!(from_ask("<Ableton></Ableton>").is_none());
        assert!(from_ask("SurfaceBackground").is_none());
    }
}
