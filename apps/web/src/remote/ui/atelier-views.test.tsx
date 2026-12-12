import { expect, test } from "bun:test"
import type { JSX } from "solid-js"
import { renderToString } from "solid-js/web"
import { RemoteProvider } from "../context"
import { createRemoteHttp } from "../http"
import { createRemoteStore } from "../store"
import { AtelierViewTabs } from "./board"
import { SessionBoard } from "./session-board"

const source = (name: string) => Bun.file(new URL(name, import.meta.url)).text()

function withRemote(render: () => JSX.Element): string {
  const previousWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
  Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "" } } })
  const store = createRemoteStore({ http: createRemoteHttp(), createTransport: () => { throw new Error("Rendering must not connect") } })
  try {
    return renderToString(() => <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}>{render()}</RemoteProvider>)
  } finally {
    store.dispose()
    if (previousWindow) Object.defineProperty(globalThis, "window", previousWindow)
    else Reflect.deleteProperty(globalThis, "window")
  }
}

const board = (mode: "board" | "timeline") => withRemote(() =>
  <SessionBoard mode={mode} sessionID="ses_a" zoom={1} onZoom={() => {}} onPick={() => {}} scrollTop={() => undefined} scroller={() => undefined}
    decisions={[]} renderDecision={() => null} onOpenUnit={() => {}} onOpenSession={() => {}} onOpenTeam={() => {}} onReturned={() => {}} />)

test("the Canvas mounts alone: no Timeline view exists in its DOM", () => {
  const html = board("board")
  expect(html).toContain('class="canvas"')
  expect(html).not.toContain("timeline-view")
  expect(html).not.toContain("swimlanes")
})

test("the Timeline mounts alone: no Canvas lanes, zoom or minimap exist in its DOM", () => {
  const html = board("timeline")
  expect(html).toContain("timeline-view")
  expect(html).not.toContain('class="canvas"')
  expect(html).not.toContain("canvas__plane")
  expect(html).not.toContain("board-zoom")
})

test("the view tabs are one tablist with the active tab selected, roving focus and a shortcut on every tab", () => {
  const html = renderToString(() => <AtelierViewTabs value="focus" onChange={() => {}} />)
  expect(html).toContain('role="tablist"')
  expect(html).toContain('aria-label="Session view"')
  expect(html.match(/role="tab"/g)).toHaveLength(3)
  expect(html).not.toContain('role="radio"')
  const tabs = [...html.matchAll(/<button[^>]*role="tab"[^>]*>/g)].map((match) => match[0])
  expect(tabs.map((tab) => tab.includes('aria-selected="true"'))).toEqual([false, true, false])
  expect(tabs.map((tab) => tab.includes('tabindex="0"'))).toEqual([false, true, false])
  expect(tabs.map((tab) => /aria-keyshortcuts="Alt\+[123]"/.test(tab))).toEqual([true, true, true])
  expect(tabs.map((tab) => tab.includes('aria-controls="atelier-view-panel"'))).toEqual([false, true, false])
  expect(html).toMatch(/Board[\s\S]*Focus[\s\S]*Timeline/)
})

test("the shell renders the top bar once, keeps no inert copy of it, and mounts only the active route and view", async () => {
  const shell = await source("./shell.tsx")
  expect(shell.match(/<AtelierTopBar/g)).toHaveLength(1)
  const bar = shell.slice(shell.indexOf("function AtelierTopBar("), shell.indexOf("function useNavigationAttention("))
  expect(bar).not.toContain("inert")
  expect(bar).not.toContain("aria-hidden={")
  expect(shell).not.toContain(".top-bar:not([inert])")
  expect(shell).toContain('<RoutePanel active={!conversationHidden()} class="remote-conversation-view">')
  expect(shell).not.toMatch(/<RoutePanel[^>]*class="remote-conversation-view"[^>]*preserve|<RoutePanel[^>]*preserve[^>]*class="remote-conversation-view"/)
  const conversation = shell.slice(shell.indexOf("function ConversationView("), shell.indexOf("const presentations"))
  expect(conversation).not.toMatch(/\b(hidden|inert)=/)
  expect(conversation).toContain('<Show when={sessionView() === "focus"} fallback={')
})

test("the view tabs and shortcuts are wired from the shell", async () => {
  const shell = await source("./shell.tsx")
  expect(shell).toContain("<AtelierViewTabs value={atelier.view()} onChange={atelier.set} />")
  expect(shell).toContain("runAtelierShortcut(event, atelier.view(), atelier.set)")
})
