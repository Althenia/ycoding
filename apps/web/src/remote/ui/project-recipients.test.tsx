import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { ProjectRecipientsView, readRecipients } from "./project-recipients"

const everyone = { scope: "all", categories: ["question", "permission", "completion", "failure"], machine: true, master: true, excludedSubscriptionIDs: [] } as const
const id = "AAAAAAAAAAAAAAAAAAAAAA"
const owned = [{ id, name: "Safari on iPhone", lastUsedAt: 0, current: true }, { id: "BBBBBBBBBBBBBBBBBBBBBB", name: "Chrome on Mac", lastUsedAt: 0, current: false }]

test("a Project with default recipients lists every browser of the owner by name, with the Master on", () => {
  const html = renderToString(() => <ProjectRecipientsView value={everyone} browsers={owned} busy={false} onChange={() => undefined} />)
  for (const label of ["Safari on iPhone (this one)", "Chrome on Mac", "Terminal on this machine", "Master", "Delivery scope"]) expect(html).toContain(label)
  expect(html.match(/<input type="checkbox" checked/g)).toHaveLength(8)
})

test("a browser that was turned off shows off and an unreadable answer is not shown as a setting", () => {
  const html = renderToString(() => <ProjectRecipientsView value={{ ...everyone, excludedSubscriptionIDs: [id] }} browsers={owned} busy={false} onChange={() => undefined} />)
  expect(html.match(/<input type="checkbox" checked/g)).toHaveLength(7)
  expect(readRecipients({ data: { scope: "nobody" } })).toBeUndefined()
})
