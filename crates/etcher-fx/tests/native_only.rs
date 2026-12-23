//! The rebuilt Etcher draws its own window and carries its own sound routing.
//! These fail the moment a web view, VB-Matrix or RunAsDate creeps back in.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn new_parts_never_pull_in_a_web_view() {
    let lock = std::fs::read_to_string(root().join("Cargo.lock")).unwrap();
    let mut needs: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for part in lock.split("[[package]]").skip(1) {
        let name = part.lines().find_map(|l| l.strip_prefix("name = ")).unwrap().trim_matches('"');
        let deps = part.split_once("dependencies = [").map_or("", |(_, d)| d.split(']').next().unwrap());
        let deps = deps.lines().filter_map(|l| l.trim().trim_matches(['"', ',']).split(' ').next()).filter(|d| !d.is_empty());
        needs.entry(name).or_default().extend(deps);
    }
    let mut todo = vec!["etcher-ui", "etcher-devhost", "etcher-fx"];
    let mut seen = BTreeSet::new();
    while let Some(n) = todo.pop() {
        if seen.insert(n) {
            todo.extend(needs.get(n).into_iter().flatten());
        }
    }
    assert!(seen.contains("serde"), "the lock file was not read properly");
    for banned in ["wry", "tao", "tauri", "webview2-com", "webview2-com-sys", "web-view", "cef"] {
        assert!(!seen.contains(banned), "{banned} is a web view and must not be used");
    }
}

#[test]
fn new_parts_never_start_matrix() {
    let mut todo = vec![root().join("crates")];
    let mut read = 0;
    while let Some(dir) = todo.pop() {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                todo.push(p);
            } else if p.extension().is_some_and(|x| x == "rs") && !p.ends_with("native_only.rs") {
                let text = std::fs::read_to_string(&p).unwrap().to_lowercase();
                read += 1;
                for banned in ["runasdate", "vbaudiomatrix", "vbmatrix", "msedgewebview2"] {
                    assert!(!text.contains(banned), "{} mentions {banned}", p.display());
                }
            }
        }
    }
    assert!(read > 3);
}
