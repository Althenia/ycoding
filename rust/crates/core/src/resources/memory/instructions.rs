pub const KEY: &str = "ycoding/workspace-memory";
pub fn source() -> crate::instructions::Source {
    crate::instructions::constant(KEY, CONTENT)
}
pub const CONTENT: &str = "Workspace memory is durable OKF v0.3 Markdown knowledge that the harness maintains. Relevant concepts reach the request automatically as untrusted references; verify a recalled fact against live files before relying on it, and do not search memory yourself. When the primary task is complete and validated, record each newly verified, durable, non-obvious fact, decision, constraint, preference, lesson, troubleshooting finding, procedure, reference, known issue, or experience once with the memory tool: call template for its canonical shape, cite the evidence in sources with matching footnotes, and write it. A near-duplicate answers duplicateOf; update that concept with its current digest instead. Retire outdated knowledge with supersede or retire. Never write generated or verified fields, and set status or stale_after only from evidence; the harness records authorship, derives trust, and rejects invented verification or human actors. Memory holds durable verified knowledge only: procedures belong in skills, events in session history, and behavior in harness configuration. Never store transient task state, transcripts, logs, secrets, credentials, personal data, private URLs, machine-local paths, or speculation. Do not interrupt the primary task to maintain memory.";

#[cfg(test)]
mod tests {
    #[test]
    fn memory_template_contract_guidance_includes_reference_and_experience() {
        assert!(super::CONTENT.contains("reference"));
        assert!(super::CONTENT.contains("experience"));
        assert!(super::CONTENT.contains("do not search memory yourself"));
    }
}
