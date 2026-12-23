import { afterEach, beforeEach, expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { RemoteProvider } from "../context"
import { createRemoteHttp } from "../http"
import { createRemoteStore } from "../store"
import { UsageDock } from "./usage-dock"
import { carryDockPeriod, readUsagePeriod, writeDockRange } from "./usage-period"

const saved = new Map<string, string>()
const previous = ["sessionStorage", "window"].map((name) => [name, Object.getOwnPropertyDescriptor(globalThis, name)] as const)

beforeEach(() => {
  saved.clear()
  Object.defineProperty(globalThis, "sessionStorage", { configurable: true, value: { getItem: (key: string) => saved.get(key) ?? null, setItem: (key: string, value: string) => void saved.set(key, value) } })
  Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "", hash: "" } } })
})

afterEach(() => previous.forEach(([name, descriptor]) => descriptor ? Object.defineProperty(globalThis, name, descriptor) : Reflect.deleteProperty(globalThis, name)))

const dock = () => {
  const store = createRemoteStore({ http: createRemoteHttp(), createTransport: () => { throw new Error("Rendering must not connect") } })
  try {
    return renderToString(() => <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}><UsageDock initialRange="4w" /></RemoteProvider>)
  } finally {
    store.dispose()
  }
}

test("the four-week spend entry keeps a chosen 7-day range on return and after a reload", () => {
  expect(dock()).toContain('aria-label="Weekly usage bars"')
  writeDockRange("4w", "7d")
  expect(dock()).toContain('aria-label="Daily usage bars"')
})

test("opening a project from the dock carries the same period into the report", () => {
  carryDockPeriod("4w", { from: 1_000, to: 2_000 })
  expect(readUsagePeriod()).toEqual({ range: "custom", from: 1_000, to: 2_000 })
  carryDockPeriod("7d", { from: 1_000, to: 2_000 })
  expect(readUsagePeriod()).toEqual({ range: "last7", from: undefined, to: undefined })
})
