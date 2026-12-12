mod prompt_support;

#[compio::test]
async fn outside_project_effective_prompt_reserves_delegation_for_independent_work() {
    let world = prompt_support::world().await;
    let text = prompt_support::effective_prompt(&world, "ses_other", "god").await;
    prompt_support::assert_swarm(&text);
    assert!(text.contains("Outside a Project, work directly unless native subagents can save time on independent assignments."));
    assert!(!text.contains("Project role:"));
    println!("<<<standalone>>>\n{text}\n<<<end:standalone>>>");
}
