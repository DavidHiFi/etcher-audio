//! Drawing the keys. Every key is one small SVG in the Catppuccin Mocha
//! colours, sent to Stream Deck as a data URL. Glyphs are separate files in
//! imgs/glyphs so another helper can swap in the final icons without touching
//! this code.

pub const BASE: &str = "#1E1E2E";
pub const EDGE: &str = "#313244";
pub const TEXT: &str = "#CDD6F4";
pub const RED: &str = "#F38BA8";
pub const GREEN: &str = "#A6E3A1";
pub const BLUE: &str = "#89B4FA";
pub const MAUVE: &str = "#CBA6F7";
pub const DIM: &str = "#6C7086";
pub const YELLOW: &str = "#F9E2AF";

macro_rules! glyphs {
    ($($n:literal),* $(,)?) => {
        /// The raw SVG of a glyph, found by name.
        fn raw(name: &str) -> Option<&'static str> {
            match name {
                $($n => Some(include_str!(concat!("../plugin/com.davidhifi.etcher.sdPlugin/imgs/glyphs/", $n, ".svg"))),)*
                _ => None,
            }
        }
        /// Every glyph name the plugin knows.
        pub const GLYPH_NAMES: &[&str] = &[$($n),*];
    };
}

glyphs!(
    "etcher", "mixer", "track", "mute", "unmuted", "solo", "power", "volume-up", "volume-down", "pan", "send", "effect", "setting", "mic", "mic-off", "bypass", "record", "add-track", "back", "next", "prev", "clip", "censor", "looper", "loop-record", "overdub", "play", "stop", "undo", "clear", "speed-up", "speed-down", "reverse", "tape-stop", "app-volume", "headphones", "speakers", "window", "folder", "pitch-up", "pitch-down",
    "beat-repeat", "widener", "eq", "reverb", "pitch", "bitcrush", "radio", "phone", "laser", "sfx", "soundboard", "fx", "arm", "scene", "stop-all", "redo", "delay"
);

/// A glyph name from a key's settings, if we have that picture.
pub fn glyph_name(n: &str) -> Option<&'static str> {
    GLYPH_NAMES.iter().copied().find(|g| *g == n.trim())
}

/// What one key shows. Each action fills in the parts it needs.
#[derive(Clone, Default, PartialEq)]
pub struct Face {
    pub glyph: &'static str,
    pub glyph_color: &'static str,
    pub value: String,
    pub value_color: &'static str,
    pub label: String,
    pub label_color: &'static str,
    /// Fader bar: how full (0 to 1) and its colour.
    pub bar: Option<(f32, &'static str)>,
    /// A thin level meter under the bar (0 to 1).
    pub meter: Option<f32>,
    /// A small state dot in the corner.
    pub dot: Option<&'static str>,
    pub selected: bool,
    pub dim: bool,
    /// Track-style layout: the name goes on top.
    pub tall: bool,
}

pub fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Cut a name to what fits on a key, with an ellipsis.
pub fn fit(s: &str, max: usize) -> String {
    let c: Vec<char> = s.trim().chars().collect();
    if c.len() <= max {
        c.into_iter().collect()
    } else {
        c[..max.saturating_sub(1)].iter().collect::<String>() + "\u{2026}"
    }
}

fn glyph_group(name: &str, x: f32, y: f32, size: f32, color: &str) -> String {
    let Some(src) = raw(name) else { return String::new() };
    let inner = match (src.find('>'), src.rfind("</svg>")) {
        (Some(a), Some(b)) if a < b => &src[a + 1..b],
        _ => return String::new(),
    };
    let inner = inner.replace("currentColor", color);
    format!(r#"<g transform="translate({x:.1} {y:.1}) scale({:.3})" fill="none" stroke="{color}" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">{inner}</g>"#, size / 24.0)
}

fn text(x: f32, y: f32, size: u32, color: &str, weight: &str, s: &str) -> String {
    if s.is_empty() {
        return String::new();
    }
    format!(r#"<text x="{x}" y="{y}" font-size="{size}" font-weight="{weight}" fill="{color}" text-anchor="middle">{}</text>"#, esc(s))
}

fn value_size(s: &str) -> u32 {
    match s.chars().count() {
        0..=4 => 34,
        5..=6 => 28,
        7..=8 => 22,
        _ => 18,
    }
}

/// The picture for one key, as SVG text.
pub fn key_svg(f: &Face) -> String {
    let mut s = String::with_capacity(2048);
    s.push_str(r#"<svg xmlns="http://www.w3.org/2000/svg" width="144" height="144" viewBox="0 0 144 144" font-family="'FiraCode Nerd Font','FiraCode Nerd Font Mono','Segoe UI',sans-serif">"#);
    s.push_str(&format!(r#"<defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="{BLUE}"/><stop offset="1" stop-color="{MAUVE}"/></linearGradient></defs>"#));
    s.push_str(&format!(r#"<rect width="144" height="144" fill="{BASE}"/>"#));
    if f.selected {
        s.push_str(r#"<rect x="3" y="3" width="138" height="138" rx="20" fill="none" stroke="url(#g)" stroke-width="6" opacity="0.28"/>"#);
        s.push_str(r#"<rect x="4" y="4" width="136" height="136" rx="19" fill="none" stroke="url(#g)" stroke-width="3"/>"#);
    } else {
        s.push_str(&format!(r#"<rect x="2" y="2" width="140" height="140" rx="20" fill="none" stroke="{EDGE}" stroke-width="2"/>"#));
    }
    s.push_str(if f.dim { r#"<g opacity="0.45">"# } else { "<g>" });
    let lc = if f.label_color.is_empty() { TEXT } else { f.label_color };
    let vc = if f.value_color.is_empty() { TEXT } else { f.value_color };
    let gc = if f.glyph_color.is_empty() { TEXT } else { f.glyph_color };
    if f.tall {
        s.push_str(&text(72.0, 34.0, 22, lc, "700", &f.label));
        s.push_str(&text(72.0, 76.0, value_size(&f.value).min(30), vc, "700", &f.value));
        if let Some((frac, col)) = f.bar {
            s.push_str(&format!(r#"<rect x="18" y="92" width="108" height="12" rx="6" fill="{EDGE}"/><rect x="18" y="92" width="{:.1}" height="12" rx="6" fill="{col}"/>"#, (108.0 * frac.clamp(0.0, 1.0)).max(if frac > 0.0 { 12.0 } else { 0.0 })));
        }
        if let Some(m) = f.meter {
            let w = 108.0 * m.clamp(0.0, 1.0);
            s.push_str(&format!(r#"<rect x="18" y="114" width="108" height="6" rx="3" fill="{EDGE}"/><rect x="18" y="114" width="{w:.1}" height="6" rx="3" fill="{GREEN}"/>"#));
        }
    } else if f.value.is_empty() {
        s.push_str(&glyph_group(f.glyph, 36.0, 20.0, 72.0, gc));
        s.push_str(&text(72.0, 130.0, 20, lc, "600", &f.label));
    } else {
        s.push_str(&glyph_group(f.glyph, 52.0, 14.0, 40.0, gc));
        s.push_str(&text(72.0, 92.0, value_size(&f.value), vc, "700", &f.value));
        s.push_str(&text(72.0, 128.0, 19, lc, "600", &f.label));
    }
    if let Some(c) = f.dot {
        s.push_str(&format!(r#"<circle cx="124" cy="22" r="7" fill="{c}"/>"#));
    }
    s.push_str("</g></svg>");
    s
}

/// The data URL Stream Deck's setImage takes.
pub fn data_url(svg: &str) -> String {
    format!("data:image/svg+xml;base64,{}", crate::net::base64(svg.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_glyph_loads_and_draws() {
        for n in GLYPH_NAMES {
            let g = glyph_group(n, 0.0, 0.0, 24.0, GREEN);
            assert!(g.contains("<g"), "glyph {n} is missing or empty");
        }
    }

    #[test]
    fn key_is_valid_looking_svg() {
        let f = Face { glyph: "mute", value: "-6.0".into(), label: "A <b>".into(), ..Default::default() };
        let s = key_svg(&f);
        assert!(s.starts_with("<svg") && s.ends_with("</svg>") && s.contains("A &lt;b&gt;"));
    }

    #[test]
    fn fit_cuts_long_names() {
        assert_eq!(fit("Voice bender long name", 8), "Voice b\u{2026}");
        assert_eq!(fit("Mic", 8), "Mic");
    }
}
