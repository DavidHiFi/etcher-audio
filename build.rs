// The exe's own icon, the one Explorer and shortcuts show, and the page's style and code
// files, built into the exe so the app serves them with no files beside it.
use std::{env, fs, path::Path};

fn main() {
    embed_resource::compile("etcher.rc", embed_resource::NONE);

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui");
    let mut rows = String::from("pub static UI_FILES: &[(&str, &str, &str)] = &[\n");
    for (dir, ctype) in [("css", "text/css; charset=utf-8"), ("js", "application/javascript; charset=utf-8")] {
        let d = root.join(dir);
        println!("cargo:rerun-if-changed={}", d.display());
        let Ok(list) = fs::read_dir(&d) else { continue };
        let mut names: Vec<_> = list.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == dir)).collect();
        names.sort();
        for p in names {
            let name = p.file_name().unwrap().to_string_lossy();
            rows += &format!("    (\"/{dir}/{name}\", \"{ctype}\", include_str!(r\"{}\")),\n", p.display());
        }
    }
    rows += "];\n";
    fs::write(Path::new(&env::var("OUT_DIR").unwrap()).join("ui_files.rs"), rows).unwrap();
}
