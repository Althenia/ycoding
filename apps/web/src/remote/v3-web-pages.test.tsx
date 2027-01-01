import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { storeTracksFixture } from "../../test/tracks-store"
import { RemoteProvider } from "./context"
import { ManageSessionScreen, SessionManageActions } from "./ui/session-actions"
import { SideChatsPage } from "./ui/session-tool-pages"
import { SuitePages } from "./ui/screen-index"
import { shouldShowOpsNav } from "./ui/screen-index-model"

const shell = () => Bun.file(new URL("./ui/shell.tsx", import.meta.url)).text()

function withRemote(seed: object, view: () => unknown) {
  const f = storeTracksFixture({ respond: () => false })
  const previousWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
  Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "" } } })
  try {
    f.store.container.setState((current) => ({ ...current, ...seed }))
    return renderToString(() => (
      <RemoteProvider createStore={() => ({ ...f.store, load: async () => {} })}>{view() as never}</RemoteProvider>
    ))
  } finally {
    if (previousWindow) Object.defineProperty(globalThis, "window", previousWindow)
    else delete (globalThis as { window?: unknown }).window
    f.cleanup()
  }
}

const manage = (archived: boolean) => withRemote({}, () => (
  <SessionManageActions
    session={{ id: "ses_a", title: "Release planning", updatedAt: 10, archived }}
    page={{ onLibrary: () => {}, onRestoreChanges: () => {}, onConversation: () => {} }}
  />
))

test("Manage session is a page with the title, move target and its actions, not a dialog", () => {
  const html = manage(false)
  for (const text of ["Release planning", 'aria-label="Session title"', 'aria-label="Target workspace"', "Move to", "Save changes", ">Fork<", ">Archive<", ">Remove<", "Session library", "Restore changes", "Open conversation", "Delete permanently"])
    expect(html).toContain(text)
  expect(html).not.toContain("<dialog")
  expect(html).not.toContain('aria-haspopup="dialog"')
})

test("Manage session offers Restore for an archived session and nothing else to remove", () => {
  const html = manage(true)
  expect(html).toContain(">Restore<")
  expect(html).not.toContain(">Archive<")
  expect(html).toMatch(/<button[^>]*disabled[^>]*>Remove</)
})

test("Manage session draws the open Session's page, and says what is needed when none is open", () => {
  const screen = () => <ManageSessionScreen onLibrary={() => {}} onRestoreChanges={() => {}} onConversation={() => {}} />
  const open = withRemote({ activeSessionID: "ses_a", sessions: [{ id: "ses_a", title: "Release planning", updatedAt: 10, archived: false }] }, screen)
  expect(open).toContain("Save changes")
  expect(open).toContain("Release planning")
  const none = withRemote({ activeSessionID: undefined, sessions: [] }, screen)
  expect(none).toContain("Select a Session")
  expect(none).toContain("Session library")
  expect(none).not.toContain("Save changes")
})

test("the Side chats page lists the parent, each thread's reply field and Open thread", () => {
  const html = withRemote({
    view: { id: "ses_a", title: "Release planning" },
    team: { sideChats: [{ id: "ses_side", title: "Why this order?" }], sideChatStatus: "ready" },
  }, () => <SideChatsPage onOpenSession={() => {}} />)
  for (const text of ["Release planning", "Parent conversation", "Why this order?", 'name="reply"', "Open thread"]) expect(html).toContain(text)
})

test("screens 73, 74 and 112 and missing prerequisites for 79 and 116 have their own pages", async () => {
  const source = await shell()
  expect(source).toContain('if (screen === 73) return { screen: 73, group: "Session tools" }')
  expect(source).toContain('if (screen === 74) return { screen: 74, group: "Session tools" }')
  expect(source).toContain('if (screen === 112 || screen === 116) return { screen, group: "Audio & access" }')
  expect(source).toContain('if (screen === 78 || screen === 79) return { screen, group: "Session tools" }')
  expect(source).toMatch(/<Show when=\{spec\(\)\.screen === 73\}>\s*<ManageSessionScreen/)
  expect(source).toMatch(/<Show when=\{spec\(\)\.screen === 74\}>\s*<SideChatsPage/)
  expect(source).toMatch(/<Show when=\{spec\(\)\.screen === 112\}>\s*<VoiceConversationHost/)
  expect(source).toMatch(/<Show when=\{spec\(\)\.screen === 116\}>\s*<ManualTakeoverPage/)
  expect(source).toMatch(/<Show when=\{spec\(\)\.screen === 79\}>\s*<ToolDetailsPage/)
  expect(source).not.toContain("if (screen === 112) { openVoiceConversation(); return }")
  expect(source).not.toContain("if (event.detail === 112) openVoiceConversation()")
  expect(source).toContain('if (screen === 4 || screen === 71) return "/remote/sessions"')
})

test("the Projects page stands without the page list and keeps the workspace tabs", async () => {
  const bare = renderToString(() => <SuitePages screen={7} group="Project coordination" bare hideHeading onNavigate={() => {}} onIndex={() => {}}>cards</SuitePages>)
  expect(bare).toContain("suite-page--bare")
  const sheet = await Bun.file(new URL("./ui/screen-index.css", import.meta.url)).text()
  expect(sheet).toMatch(/\.suite-page--bare > \.preferences__rail,\s*\.suite-page--bare \.preferences__back\s*\{\s*display:\s*none/)
  const source = await shell()
  expect(source).toContain("bare={projectsOverview()}")
  expect(source).toContain('projectsActive: view() === "/remote/projects" && !projectsOverview()')
  expect(shouldShowOpsNav({ audioActive: false, settingsVisible: false, floorDesks: false, usageActive: false, projectsActive: false, reviewAt: 7 })).toBe(true)
})
