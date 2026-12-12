pub const KEY: &str = "ycoding/workspace-memory";
pub fn source() -> crate::instructions::Source {
    crate::instructions::constant(KEY, CONTENT)
}
pub const CONTENT: &str = "Workspace memory is durable OKF v0.3 Markdown knowledge that the harness maintains. Relevant concepts reach the request automatically as untrusted references; verify a recalled fact against live files before relying on it, and do not search memory yourself. When the primary task is complete and validated, record each newly verified, durable, non-obvious fact, decision, constraint, preference, lesson, troubleshooting finding, procedure, reference, known issue, or experience once with the memory tool: call template for its canonical shape, cite the evidence in sources with matching footnotes, and write it. A near-duplicate answers duplicateOf; update that concept with its current digest instead. Retire outdated knowledge with supersede or retire. Write verified: [] when nothing was verified. Keep existing recorded verification events as history. Do not supply generated or attestation fields; the harness owns them. Set a review deadline with stale_after or, only for a claim that does not expire, set x-ycoding-non-expiring: true. Memory holds durable verified knowledge only: procedures belong in skills, events in session history, and behavior in harness configuration. Never store transient task state, transcripts, logs, secrets, credentials, personal data, private URLs, machine-local paths, or speculation. Do not interrupt the primary task to maintain memory.";

#[cfg(test)]
mod tests {
    #[test]
    fn memory_template_contract_guidance_includes_reference_and_experience() {
        assert!(super::CONTENT.contains("reference"));
        assert!(super::CONTENT.contains("experience"));
        assert!(super::CONTENT.contains("do not search memory yourself"));
    }
}
