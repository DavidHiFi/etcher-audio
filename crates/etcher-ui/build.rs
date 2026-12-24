// The icon and name Windows shows for the exe in Explorer, the taskbar and Task Manager.
fn main() {
    println!("cargo:rerun-if-changed=exe.rc");
    println!("cargo:rerun-if-changed=../../etcher.ico");
    embed_resource::compile("exe.rc", embed_resource::NONE);
}
