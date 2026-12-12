mod prompt_support;

#[compio::test]
async fn standalone_session_effective_prompt_uses_native_delegation_by_default() {
    let world = prompt_support::world().await;
    let text = prompt_support::effective_prompt(&world, "ses_other", "god").await;
    prompt_support::assert_swarm(&text);
    assert!(text.contains("Outside a Project, delegate through your own direct subagents."));
    assert!(!text.contains("Project role:"));
    println!("<<<standalone>>>\n{text}\n<<<end:standalone>>>");
}
