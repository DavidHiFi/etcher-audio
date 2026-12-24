//! Racks kept as files: one file holds a rack, everything inside it and all of its settings.

use crate::app::{App, At};
use crate::devices::fresh;
use crate::model::{Chain, PluginInfo, Step};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub const EXT: &str = "etcherrack";
/// The devices with every open plug-in window read first. Older engines answer as usual.
pub const WHOLE: &str = "/app/fx?whole=1";
/// The engine takes 16 MB of devices at once, so a bigger file could never be added.
const MOST: u64 = 12 << 20;

#[derive(Serialize, Deserialize)]
struct Doc {
    etcher_rack: u32,
    step: Step,
}

#[derive(Clone)]
pub struct Rack {
    pub name: String,
    pub path: PathBuf,
    pub step: Rc<Step>,
}

pub fn is(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case(EXT))
}

fn dir(app: &App) -> Option<PathBuf> {
    Some(app.path.as_ref()?.parent()?.join("racks"))
}

/// A name Windows takes as a file name.
fn file_name(s: &str) -> String {
    let t: String = s.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { ' ' } else { c }).take(80).collect();
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    let t = t.trim_matches(['.', ' ']);
    let stem = t.split('.').next().unwrap_or("").trim().to_ascii_uppercase();
    let taken = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str()) || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")));
    if t.is_empty() || taken { format!("Rack {t}").trim().to_string() } else { t.to_string() }
}

pub fn read(p: &Path) -> Result<Step, String> {
    let said = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let size = std::fs::metadata(p).map_err(|_| format!("{said} could not be opened"))?.len();
    if size > MOST {
        return Err(format!("{said} is too big to be a rack"));
    }
    let bytes = std::fs::read(p).map_err(|_| format!("{said} could not be opened"))?;
    let doc: Doc = serde_json::from_slice(&bytes).map_err(|_| format!("{said} is not a rack from Etcher"))?;
    if doc.etcher_rack != 1 {
        return Err(format!("{said} was saved by a newer Etcher"));
    }
    Ok(doc.step)
}

/// Looks in the folder again. Only called when it may have changed, never each frame.
pub fn refresh(app: &mut App) {
    let Some(d) = dir(app) else { return };
    let mut v: Vec<Rack> = std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| is(p)).filter_map(|p| {
        let step = Rc::new(read(&p).ok()?);
        Some(Rack { name: p.file_stem()?.to_string_lossy().into_owned(), path: p, step })
    }).collect();
    v.sort_by_key(|r| r.name.to_lowercase());
    app.racks = v;
}

/// Saves a device. Plug-in windows still open are read first, so nothing just changed is missed.
pub fn save(app: &mut App, at: &At) {
    let Some(id) = app.fx.chain(&at.0).and_then(|c| c.at(&at.1)).map(|s| s.id.clone()) else { return };
    app.saving = Some((at.clone(), id));
    app.fetch(WHOLE);
}

/// The answer to `save`.
pub fn saved(app: &mut App, v: &Value) {
    let Some((at, id)) = app.saving.take() else { return };
    let chains: Vec<Chain> = serde_json::from_value(v["chains"].clone()).unwrap_or_default();
    let step = chains.iter().find(|c| c.name == at.0).and_then(|c| c.at(&at.1)).filter(|s| s.id == id);
    match step.map(|s| write(app, s)) {
        Some(Ok(name)) => {
            app.saved.browser = true;
            app.saved.browser_tab = "devices".into();
            app.saved.open.insert("racks".into());
            app.save();
            app.toast(&format!("{name} saved to your racks"), false);
        }
        Some(Err(e)) => app.toast(&e, true),
        None => app.toast("That device moved before it was saved. Try again.", true),
    }
}

fn write(app: &mut App, step: &Step) -> Result<String, String> {
    let d = dir(app).ok_or("There is no folder to save racks in")?;
    let base = file_name(step.title(&app.fx.kinds));
    let bytes = serde_json::to_vec(&Doc { etcher_rack: 1, step: step.clone() }).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MOST {
        return Err("That rack holds too much to save as one file".into());
    }
    std::fs::create_dir_all(&d).map_err(|e| format!("The racks folder could not be made: {e}"))?;
    let name = (1..).map(|i| if i == 1 { base.clone() } else { format!("{base} {i}") }).find(|n| !d.join(format!("{n}.{EXT}")).exists()).unwrap();
    // Written beside and renamed, so a crash never leaves half a rack.
    let (tmp, to) = (d.join(format!("{name}.new")), d.join(format!("{name}.{EXT}")));
    std::fs::write(&tmp, bytes).and_then(|_| std::fs::rename(&tmp, &to)).map_err(|e| format!("The rack could not be saved: {e}"))?;
    refresh(app);
    Ok(name)
}

/// A copy ready for this set, and the plug-ins it needs that are not on this PC.
pub fn ready(app: &App, step: &Step) -> (Step, Vec<String>) {
    fn walk(app: &App, s: &mut Step, missing: &mut Vec<String>) {
        if s.is_plugin() {
            let old = s.kind == "vst2";
            let list: &[PluginInfo] = if old { &app.plugins.vst2.plugins } else { &app.plugins.plugins };
            let here = list.iter().find(|p| p.uid == s.uid);
            if old {
                // The file says where the plug-in sat on the PC that saved it. A rack from someone else
                // must never choose which program file gets loaded here, so only our own list decides.
                s.extra.remove("path");
                if let Some(p) = here {
                    s.extra.insert("path".into(), p.path.clone().into());
                }
            }
            if here.is_none() && !missing.contains(&s.name) {
                missing.push(s.name.clone());
            }
        }
        let gone = s.extra.get("sc_src").and_then(Value::as_str).is_some_and(|id| app.ses.strip(id).is_none());
        if gone {
            s.extra.remove("sc_src");
        }
        s.effects.iter_mut().for_each(|e| walk(app, e, missing));
    }
    let mut s = fresh(step.clone());
    let mut missing = vec![];
    walk(app, &mut s, &mut missing);
    (s, missing)
}

pub fn add(app: &mut App, strip: &str, step: &Step) {
    if app.plugins.busy() && app.plugins.plugins.is_empty() {
        return app.toast("Your plug-ins are still being listed. Try again in a moment.", true);
    }
    let (s, missing) = ready(app, step);
    app.add_step(strip, s, None);
    if !missing.is_empty() {
        app.toast(&format!("Not on this PC, so silent for now: {}", missing.join(", ")), true);
    }
}

/// A rack file let go over the window: kept with the others and added to the chosen track.
pub fn dropped(app: &mut App, p: &Path) {
    match read(p) {
        Ok(step) => {
            let ours = dir(app).is_some_and(|d| p.parent() == Some(d.as_path()));
            if !ours && dir(app).is_some() {
                if let Err(e) = write(app, &step) {
                    app.toast(&e, true);
                }
            }
            crate::browser::put_rack(app, &step);
        }
        Err(e) => app.toast(&e, true),
    }
}

pub fn remove(app: &mut App, r: &Rack) {
    let Ok(bytes) = std::fs::read(&r.path) else { return refresh(app) };
    if let Err(e) = std::fs::remove_file(&r.path) {
        return app.toast(&format!("{} could not be removed: {e}", r.name), true);
    }
    refresh(app);
    let path = r.path.clone();
    app.toast_with(&format!("{} removed from your racks", r.name), "Undo", move |a| {
        if std::fs::write(&path, &bytes).is_err() {
            a.toast("The rack could not be put back", true);
        }
        refresh(a);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;
    use crate::model::{Macro, MacroMap};
    use serde_json::json;

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("etcher-racks-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn app(name: &str) -> (App, PathBuf) {
        let d = folder(name);
        let (mut a, _) = App::demo_on(Fake::new());
        a.path = Some(d.join("window.json"));
        (a, d)
    }

    fn rack() -> Step {
        let mut inner = Step { kind: "eq".into(), on: true, id: "old".into(), ..Default::default() };
        inner.params.insert("gain".into(), 3.0);
        let mut plug = Step { kind: "plugin".into(), on: true, id: "p".into(), uid: "not-here".into(), name: "Far Away".into(), ..Default::default() };
        plug.extra.insert("state".into(), json!("QUJD"));
        let mut old = Step { kind: "vst2".into(), on: true, id: "v".into(), uid: "77".into(), name: "Stranger".into(), ..Default::default() };
        old.extra.insert("path".into(), json!("//somewhere/else.dll"));
        old.extra.insert("sc_src".into(), json!("no-such-track"));
        Step {
            kind: "group".into(),
            on: true,
            id: "rack".into(),
            name: "My: voice/rack".into(),
            effects: vec![inner, plug, old],
            macros: vec![Macro { name: "Warmth".into(), value: 0.4, maps: vec![MacroMap { step: "old".into(), param: "gain".into(), min: 0.0, max: 1.0 }] }],
            ..Default::default()
        }
    }

    #[test]
    fn a_rack_comes_back_from_its_file_whole() {
        let (mut a, d) = app("whole");
        assert_eq!(write(&mut a, &rack()).unwrap(), "My voice rack");
        assert_eq!(write(&mut a, &rack()).unwrap(), "My voice rack 2");
        assert_eq!(a.racks.len(), 2);
        assert_eq!(*a.racks[0].step, rack());
        let first = a.racks[0].clone();
        remove(&mut a, &first);
        assert_eq!(a.racks.len(), 1);
        let undo = a.toasts.last().unwrap().action.clone().unwrap().1;
        undo(&mut a);
        assert_eq!(*a.racks[0].step, rack());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_strangers_rack_never_picks_the_program_file() {
        let (a, _) = app("stranger");
        let (s, missing) = ready(&a, &rack());
        assert!(!s.effects[2].extra.contains_key("path") && !s.effects[2].extra.contains_key("sc_src"));
        assert_eq!(missing, ["Far Away", "Stranger"]);
        assert_eq!(s.effects[1].extra["state"], "QUJD");
        assert_ne!(s.effects[0].id, "old");
        assert_eq!(s.macros[0].maps[0].step, s.effects[0].id);
    }

    #[test]
    fn a_dropped_rack_lands_on_the_chosen_track() {
        let (mut a, d) = app("drop");
        write(&mut a, &rack()).unwrap();
        let p = a.racks[0].path.clone();
        let id = a.ses.tracks[0].id.clone();
        a.pick(&id, false, false);
        dropped(&mut a, &p);
        a.replies();
        let chain = a.chain_of(&id).unwrap();
        let last = a.fx.chain(&chain).unwrap().effects.last().unwrap().clone();
        assert_eq!((last.name.as_str(), last.effects.len()), ("My: voice/rack", 3));
        assert_eq!(a.racks.len(), 1, "our own file is not copied again");
        std::fs::write(d.join("racks/bad.etcherrack"), b"nonsense").unwrap();
        dropped(&mut a, &d.join("racks/bad.etcherrack"));
        assert!(a.toasts.last().unwrap().text.contains("not a rack"));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn saving_from_the_menu_writes_the_file() {
        let (mut a, d) = app("menu");
        let chain = a.fx.chains.iter().find(|c| !c.effects.is_empty()).unwrap().name.clone();
        save(&mut a, &(chain, vec![0]));
        a.replies();
        assert!(a.saving.is_none());
        assert_eq!(a.racks.len(), 1);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn names_are_safe_for_windows() {
        assert_eq!(file_name("a<b>:c?."), "a b c");
        assert_eq!(file_name("con"), "Rack con");
        assert_eq!(file_name("..."), "Rack");
    }
}
