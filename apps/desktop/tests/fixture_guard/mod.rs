mod require;

pub fn scene() -> std::path::PathBuf {
    require::require().expect("Refusing to launch visual_scene");
    std::env::current_exe()
        .expect("test executable")
        .ancestors()
        .nth(2)
        .map(|directory| directory.join("examples/visual_scene"))
        .filter(|path| path.is_file())
        .expect("build the fixture first: cargo build --locked -p ycoding-desktop --features visual-fixture --example visual_scene")
}
