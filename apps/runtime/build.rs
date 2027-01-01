fn write_if_changed(path: &std::path::Path, content: &str) {
    if std::fs::read_to_string(path).ok().as_deref() == Some(content) {
        return;
    }
    std::fs::write(path, content).expect("generated runtime source must be writable");
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=YCODING_BUNDLED_MODELS_PATH");
    let path = std::env::var_os("YCODING_BUNDLED_MODELS_PATH")
        .map(std::path::PathBuf::from)
        .map(|path| {
            if path.is_absolute() {
                path
            } else {
                std::env::current_dir().unwrap().join(path)
            }
        })
        .unwrap_or_else(|| {
            std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap())
                .join("assets/models-dev.snapshot.json")
        });
    println!("cargo:rerun-if-changed={}", path.display());
    let path_str = path
        .to_str()
        .expect("bundled model catalog path must be valid UTF-8");
    write_if_changed(
        &std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("bundled_models.rs"),
        &format!("const BUNDLED_MODELS: &str = include_str!({path_str:?});"),
    );
}
