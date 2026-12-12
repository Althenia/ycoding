import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { UpdateNotice } from "./update-notice"
import { createAppUpdate } from "./update"

const waiting = () => {
  const posted: unknown[] = []
  const update = createAppUpdate()
  update.start({ waiting: { state: "installed", postMessage: (message) => posted.push(message), addEventListener: () => {} }, update: () => Promise.resolve(), addEventListener: () => {} }, {
    container: { controller: {}, addEventListener: () => {} }, reload: () => {}, every: () => () => {}, onResume: () => () => {}, unsaved: () => true, now: () => 0,
  })
  return { update, posted }
}

test("nothing renders while no newer build waits", () => {
  expect(renderToString(() => <UpdateNotice update={createAppUpdate()} />)).toBe("")
})

test("a waiting build shows the offer with Later and Update, and says connected machines keep running", () => {
  const html = renderToString(() => <UpdateNotice update={waiting().update} />)
  expect(html).toContain('aria-label="App update"')
  expect(html).toContain("A new version of YCoding is ready.")
  expect(html).toContain("your connected machines keep running")
  expect(html).toMatch(/>Later<\/button>/)
  expect(html).toMatch(/>Update<\/button>/)
})

test("unsent work holds the update and says what to do, and Later hides the offer", () => {
  const { update, posted } = waiting()
  update.apply()
  expect(posted).toEqual([])
  expect(renderToString(() => <UpdateNotice update={update} />)).toContain("Send or clear your unsent work, then update.")
  update.dismiss()
  expect(renderToString(() => <UpdateNotice update={update} />)).toBe("")
})
