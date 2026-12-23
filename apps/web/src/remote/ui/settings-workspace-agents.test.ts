import { expect, test } from "bun:test"

const read = (name: string) => Bun.file(new URL(name, import.meta.url)).text()

test("Workspace (50) exposes tool grouping, long paste handling, distinct scope labels, and lifted goal drafts", async () => {
  const [tsx, css, conversation, composer] = await Promise.all([
    read("settings-page.tsx"),
    read("settings-page.css"),
    read("conversation.tsx"),
    read("composer.tsx"),
  ])
  expect(tsx).toContain("goalDrafts")
  expect(tsx).toContain('label="Tool calls"')
  expect(tsx).toContain('label="Collapse long pastes"')
  expect(tsx).toContain('aria-label="Collapse long pastes"')
  expect(tsx).toContain("Live session")
  expect(tsx).toContain("Workspace defaults")
  expect(tsx).toContain("remote.store.setGoal")
  expect(tsx).toContain("remote.store.stopGoal")
  expect(tsx).toContain("drillTo(settingsPages[5]!")
  expect(css).toContain(".preferences__goal")
  expect(css).toContain(".preferences__scope")
  expect(conversation).toContain("workspaceDisplay().toolCalls")
  expect(conversation).toContain("groupAssistantParts")
  expect(composer).toContain("workspaceDisplay().collapsePastes")
  expect(composer).toContain("shouldCollapsePaste")
})

test("Agents & skills (55) scopes defaultAgent with owner ID, removes disconnected fake toggles, and shows real backend status", async () => {
  const tsx = await read("settings-page.tsx")
  expect(tsx).toContain("agents-skills-prefs")
  expect(tsx).toContain("agentsSkillsScopeKey(remote.state().activeDeviceID, workspaceID(), remote.state().owner?.id)")
  expect(tsx).toContain('agent.mode !== "subagent"')
  expect(await read("agent-settings.tsx")).toContain('label="Default agent"')
  expect(tsx).toContain('label="Workspace agent for new chats"')
  expect(tsx).toContain("<AgentSettingsRows")
  expect(tsx).not.toContain("skillActivationModes")
  expect(tsx).toContain("remote.state().view?.recall")
  expect(tsx).toContain('label="Team tree"')
  expect(tsx).toContain("navigateWorkspace(8)")
  expect(tsx).toContain("drillTo(settingsPages[1]!")
  expect(tsx).toContain("readSkillConflicts")
  expect(tsx).toContain("activateSkill")
  expect(tsx).not.toContain('"Architect"')
  expect(tsx).not.toContain('"Builder"')
  expect(tsx).not.toContain('"Reviewer"')
})

test("the Team rows are link rows with a chevron, not boxed buttons", async () => {
  const source = await Bun.file(new URL("./settings-page.tsx", import.meta.url)).text()
  expect(source).toContain('<SettingsLink label="Team tree"')
  expect(source).toContain('<SettingsLink label="Workspace"')
})
