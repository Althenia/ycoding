import { expect, test } from "bun:test"
import { runInNewContext } from "node:vm"

const scripts = await Bun.file(new URL("../../../apps/core/src/platform/interaction/scripts.json", import.meta.url)).json()
const uuid = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/
const stranger = "11111111-1111-4111-8111-111111111111"

function isolatedPage() {
  const nodes = []
  const location = new URL("https://example.test/form")
  const document = {
    querySelector: () => null,
    querySelectorAll: (selector) => selector.startsWith("button,") ? nodes.filter((node) => node.isConnected) : [],
  }
  class Node {
    isConnected = true
    ownerDocument = document
    visible = true
    constructor(label, { kind = "button", value = "4", autocomplete = null, id = null, testId = null, name = null } = {}) {
      Object.assign(this, { label, kind, value, autocomplete, id, testId, name })
      nodes.push(this)
    }
    get tagName() { return this.kind.toUpperCase() }
    getAttribute(attr) {
      if (attr === "aria-label") return this.label
      if (attr === "autocomplete") return this.autocomplete
      if (attr === "id") return this.id
      if (attr === "data-testid") return this.testId
      if (attr === "name") return this.name
      return null
    }
    closest() { return null }
    matches(selector) { return selector === "textarea,input,[contenteditable]" && this.kind === "input" }
    checkVisibility() { return this.visible }
    getBoundingClientRect() { return { width: 1, height: 1 } }
  }
  let next = 0
  const context = {
    location, document, window: { frames: [] }, TextEncoder,
    crypto: { getRandomValues(bytes) { bytes[15] = ++next; return bytes } },
  }
  const operate = runInNewContext(`(${scripts.page})`, context)
  return {
    Node,
    observe: (check) => operate({ origin: location.origin, pathname: location.pathname, operation: "observe", isolated: true, ...(check ? { check } : {}) }),
  }
}

test("an isolated value check follows the written field through a rotated handle and returns only a verdict", () => {
  const page = isolatedPage()
  const jobs = new page.Node("Parallel jobs", { kind: "input" })
  const [before] = page.observe().elements
  expect(before.anchor).toMatch(uuid)
  jobs.value = "8"
  const after = page.observe({ anchor: before.anchor, value: "8" })
  expect(after.check).toEqual({ verified: true })
  expect(after.elements[0].id).not.toBe(before.id)
  expect(after.elements[0].anchor).toBe(before.anchor)
  expect(after.elements.every((row) => !("value" in row))).toBe(true)
  expect(page.observe({ anchor: before.anchor, value: "4" }).check).toEqual({ verified: false })
  expect(page.observe({ anchor: stranger, value: "8" }).check).toEqual({ verified: false })
  expect(page.observe().check).toBeUndefined()
})

test("an isolated removal needs the retained node to be detached and refuses any replacement, hidden or not", () => {
  const page = isolatedPage()
  const row = new page.Node("Row A")
  const other = new page.Node("Row B")
  const [anchored] = page.observe().elements
  row.isConnected = false
  expect(page.observe({ anchor: anchored.anchor, absent: true }).check).toEqual({ verified: true })
  expect(page.observe({ anchor: anchored.anchor, absent: true }).check).toEqual({ verified: false })

  const [kept] = page.observe().elements
  expect(kept.label).toBe("Row B")
  other.isConnected = false
  const replacement = new page.Node("Row B")
  replacement.visible = false
  expect(page.observe({ anchor: kept.anchor, absent: true }).check).toEqual({ verified: false })
  expect(page.observe({ anchor: stranger, absent: true }).check).toEqual({ verified: false })
})

test("an isolated observation anchors no protected field and so can never check one", () => {
  const page = isolatedPage()
  new page.Node("Jobs token", { kind: "input", autocomplete: "one-time-code" })
  const visible = new page.Node("Parallel jobs", { kind: "input" })
  const rows = page.observe().elements
  expect(rows.map((row) => row.label)).toEqual(["Parallel jobs"])
  visible.isConnected = false
  expect(page.observe({ anchor: stranger, value: "4" }).check).toEqual({ verified: false })
})

test("R02: isolated removal stays unverified when replaced under the same id/data-testid or relabeled and swapped", () => {
  const page = isolatedPage()
  const byId = new page.Node("Delete A", { id: "delete-a" })
  const [anchoredId] = page.observe().elements
  byId.isConnected = false
  new page.Node("Undo delete", { id: "delete-a" })
  expect(page.observe({ anchor: anchoredId.anchor, absent: true }).check).toEqual({ verified: false })

  const relabelPage = isolatedPage()
  const byLabel = new relabelPage.Node("Remove row", { testId: "row-del" })
  const [anchoredLabel] = relabelPage.observe().elements
  byLabel.label = "Removed"
  byLabel.isConnected = false
  new relabelPage.Node("Restore", { testId: "row-del" })
  expect(relabelPage.observe({ anchor: anchoredLabel.anchor, absent: true }).check).toEqual({ verified: false })
})
