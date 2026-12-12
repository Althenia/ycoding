fn write_if_changed(path: &std::path::Path, content: &str) {
    if std::fs::read_to_string(path).ok().as_deref() == Some(content) {
        return;
    }
    std::fs::write(path, content).expect("generated runtime source must be writable");
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    embed_antigravity_identity();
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

fn embed_antigravity_identity() {
    const NAMES: [&str; 4] = [
        "YCODING_ANTIGRAVITY_CLIENT_ID",
        "YCODING_ANTIGRAVITY_CLIENT_SECRET",
        "YCODING_ANTIGRAVITY_USER_AGENT",
        "YCODING_ANTIGRAVITY_X_GOOG_API_CLIENT",
    ];
    let root =
        std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    let dotenv = root.join(".env");
    if dotenv.exists() {
        println!("cargo:rerun-if-changed={}", dotenv.display());
    }
    let local = std::fs::read_to_string(dotenv).ok();
    let values = NAMES.map(|name| {
        println!("cargo:rerun-if-env-changed={name}");
        let value = std::env::var(name).ok().or_else(|| {
            local.as_deref()?.lines().find_map(|line| {
                let (key, value) = line
                    .trim()
                    .strip_prefix("export ")
                    .unwrap_or(line.trim())
                    .split_once('=')?;
                (key.trim() == name).then(|| value.trim().trim_matches(['\'', '"']).to_owned())
            })
        });
        (
            name,
            value.filter(|value| !value.is_empty() && !value.chars().any(char::is_control)),
        )
    });
    let source = values
        .iter()
        .map(|(name, value)| format!("({name:?}, {:?})", value.as_deref()))
        .collect::<Vec<_>>()
        .join(",");
    write_if_changed(
        &std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap())
            .join("antigravity_identity.rs"),
        &format!("const ANTIGRAVITY_IDENTITY: [(&str, Option<&str>); 4] = [{source}];"),
    );
}
