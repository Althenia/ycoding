#[test]
fn standard_runtime_installs_conversational_voice() {
    let runtime = include_str!("../src/production.rs");
    assert!(
        runtime.contains(".register_voice_handler(")
            && runtime.contains("voice::Coordinator::new("),
        "standard runtime has no conversational voice handler"
    );
}
