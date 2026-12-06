#[path = "../src/contract_hash.rs"]
mod contract_hash;

#[test]
fn generated_contract_digest_matches_current_protocol_sources() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../protocol");
    let mut files = std::fs::read_dir(root.join("ycoding/v5"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|file| {
            file.extension()
                .is_some_and(|extension| extension == "proto")
        })
        .collect::<Vec<_>>();
    files.sort();
    let mut canonical = Vec::new();
    for file in files {
        canonical.extend(
            file.strip_prefix(&root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/")
                .as_bytes(),
        );
        canonical.push(0);
        canonical.extend(std::fs::read(file).unwrap());
    }
    assert_eq!(
        contract_hash::sha256(&canonical)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>(),
        ycoding_protocol::CONTRACT_DIGEST
    );
}
