fn main() {
    embed_antigravity_identity();
    println!("cargo:rerun-if-env-changed=YCODING_BUNDLED_MODELS_PATH");
    let path = std::env::var_os("YCODING_BUNDLED_MODELS_PATH")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap())
                .join("assets/models-dev.snapshot.json")
        });
    println!("cargo:rerun-if-changed={}", path.display());
    let text = std::fs::read_to_string(path).expect("bundled model catalog must be readable UTF-8");
    std::fs::write(
        std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("bundled_models.rs"),
        format!("const BUNDLED_MODELS: &str = {text:?};"),
    )
    .expect("bundled model catalog source must be writable");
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
    println!("cargo:rerun-if-changed={}", dotenv.display());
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
    std::fs::write(
        std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap())
            .join("antigravity_identity.rs"),
        format!("const ANTIGRAVITY_IDENTITY: [(&str, Option<&str>); 4] = [{source}];"),
    )
    .expect("Antigravity identity source must be writable");
}
