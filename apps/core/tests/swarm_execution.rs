mod prompt_support;

#[compio::test]
async fn outside_project_effective_prompt_delegates_execution_to_workers() {
    let world = prompt_support::world().await;
    let text = prompt_support::effective_prompt(&world, "ses_other", "god").await;
    prompt_support::assert_swarm(&text);
    assert!(text.contains("Delegate execution before starting it, even for a tiny fix."));
    assert!(text.contains("Workers execute their assignments."));
    assert!(!text.contains("Project role:"));
    println!("<<<standalone>>>\n{text}\n<<<end:standalone>>>");
}
