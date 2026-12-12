import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { RunningSessions } from "./running-sessions"

test("RunningSessions renders a Dots origin badge only for dots-executor Sessions", () => {
  const html = renderToString(() => (
    <RunningSessions
      sessions={[
        { id: "ses_exec", title: "Thread task", workspaceName: "ycoding", updatedAt: 20, running: true, archived: false, origin: "dots-executor" },
        { id: "ses_plain", title: "Ordinary work", workspaceName: "ycoding", updatedAt: 10, running: false, archived: false },
      ]}
      onSelectSession={() => {}}
    />
  ))
  expect(html).toContain('class="chip" data-origin="dots-executor">Dots</span>')
  expect(html.match(/data-origin="dots-executor"/g)?.length).toBe(1)
  expect(html).toContain('<span class="running-sessions__title">Thread task</span>')
  expect(html).toContain('<span class="running-sessions__title">Ordinary work</span>')
})
