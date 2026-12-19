//! Every /app/... address the page, the command line and the assistant tools
//! call must be one the server answers, so a rename can never leave a button
//! talking to nothing.

use std::collections::BTreeSet;

fn read(rel: &str) -> String {
    std::fs::read_to_string(format!("{}/{rel}", env!("CARGO_MANIFEST_DIR"))).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

/// Every quoted "/app/..." literal in a file, cut at a query string.
fn paths(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for q in ['"', '\'', '`'] {
        let pat = format!("{q}/app/");
        let mut rest = text;
        while let Some(i) = rest.find(&pat) {
            let tail = &rest[i + 1..];
            let end = tail.find(|c: char| c == q || c == '?' || c == '$' || c == '{' || c.is_whitespace()).unwrap_or(tail.len());
            out.insert(tail[..end].to_string());
            rest = &tail[end..];
        }
    }
    out
}

/// The page is a shell plus ui/js/*.js, so every script counts, not just the shell.
fn page_files() -> Vec<String> {
    let mut page = vec!["ui/index.html".to_string()];
    let js_dir = format!("{}/ui/js", env!("CARGO_MANIFEST_DIR"));
    for e in std::fs::read_dir(&js_dir).unwrap_or_else(|e| panic!("{js_dir}: {e}")) {
        let name = e.expect("ui/js entry").file_name().to_string_lossy().into_owned();
        if name.ends_with(".js") {
            page.push(format!("ui/js/{name}"));
        }
    }
    assert!(page.len() > 1, "found no ui/js scripts");
    page
}

#[test]
fn every_called_address_is_served() {
    let serve = read("src/serve.rs");
    let mut served: BTreeSet<String> = serve
        .lines()
        .filter_map(|l| l.trim().strip_prefix("(\""))
        .filter_map(|l| l.split_once("\", \"").map(|(_, p)| p.split('"').next().unwrap_or("").to_string()))
        .collect();
    // These are handled before the match, aliases, or a path built from a prefix.
    served.insert("/app/meters".into());
    served.insert("/app/sets/save_default".into());
    served.insert("/app/vdev/".into());
    served.insert("/app/vdev/icon".into());
    assert!(served.len() > 20, "found only {} server routes", served.len());
    let page = page_files();
    let mut missing = Vec::new();
    for f in page.iter().map(String::as_str).chain(["src/main.rs", "src/mcp.rs", "src/bin/app.rs"]) {
        for p in paths(&read(f)) {
            if !served.contains(&p) {
                missing.push(format!("{f} calls {p}"));
            }
        }
    }
    assert!(missing.is_empty(), "addresses nobody answers:\n{}", missing.join("\n"));
}

#[test]
fn no_old_names_left() {
    let page = page_files();
    let mut files: Vec<String> = page;
    files.extend(["src/serve.rs", "src/main.rs", "src/mcp.rs", "src/bin/app.rs", "src/settings.rs"].map(String::from));
    for f in files.iter().map(String::as_str) {
        let t = read(f);
        for old in ["DirectPipe", "Mocha Audio", "X-Mocha", "__mocha", "mocha-audio", "MOCHA_AUDIO"] {
            let hits: Vec<_> = t.lines().filter(|l| l.contains(old) && !l.contains("old name")).collect();
            assert!(hits.is_empty(), "{f} still says {old}: {hits:?}");
        }
    }
}
