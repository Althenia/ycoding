use std::{fs, path::Path};

pub fn previously_active(directory: &Path) {
    let path = directory.join("lessons.json");
    let mut book: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let entries = book["lessons"].as_array_mut().unwrap();
    assert!(!entries.is_empty());
    for entry in entries {
        assert_eq!(entry["state"], "candidate");
        entry["state"] = "active".into();
    }
    fs::write(path, serde_json::to_vec(&book).unwrap()).unwrap();
}
