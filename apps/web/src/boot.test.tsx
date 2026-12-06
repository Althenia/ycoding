import { describe, expect, test } from "bun:test"
import { ErrorBoundary } from "solid-js"
import { renderToString } from "solid-js/web"
import { boot, RootBoundary } from "./boot"
import { CRASH_KEY, CRASH_LIMIT, buildOf, createCrashRecorder, readCrashRecords } from "./lib/crash"
import type { StorageLike } from "./lib/storage"

const SECRET = "https://private.example/prompt?token=fixture-secret /Users/fixture/work"

function memory(): StorageLike & { readonly data: Map<string, string> } {
  const data = new Map<string, string>()
  return { data, getItem: (key) => data.get(key) ?? null, setItem: (key, value) => void data.set(key, value) }
}

function setup(options: { storage?: StorageLike | null; build?: string } = {}) {
  const backed = memory()
  const storage = options.storage === undefined ? backed : options.storage
  const clock = { value: Date.UTC(2026, 11, 6, 12, 11, 12, 45) }
  const record = createCrashRecorder({ storage, build: options.build ?? "index-Ab12Cd", run: "0a1b2c3d", now: () => clock.value })
  return { storage, data: backed.data, record, clock }
}

describe("web fatal records", () => {
  test("a failing start is recorded with fixed fields only and still propagates", () => {
    const { storage, data, record } = setup()
    const failure = new Error(SECRET)

    expect(() => boot({ record, root: {}, start: () => { throw failure } })).toThrow(failure)

    expect(readCrashRecords(storage)).toEqual([
      { timestamp: "2026-12-06T12:11:12.045Z", component: "web", category: "boot", build: "index-Ab12Cd", run: "0a1b2c3d" },
    ])
    expect(data.get(CRASH_KEY)).not.toContain("private")
    expect(data.get(CRASH_KEY)).not.toContain("fixture")
  })

  test("a missing root is recorded and a successful start is not", () => {
    const missing = setup()
    expect(() => boot({ record: missing.record, root: null, start: () => {} })).toThrow("Missing application root")
    expect(readCrashRecords(missing.storage).map((record) => record.category)).toEqual(["boot"])

    const started = setup()
    let mounted = 0
    boot({ record: started.record, root: {}, start: () => void (mounted += 1) })
    expect(mounted).toBe(1)
    expect(readCrashRecords(started.storage)).toEqual([])
  })

  test("a render failure no inner boundary handled is recorded once and rethrown", () => {
    const { storage, record } = setup()
    const failure = new Error(SECRET)
    const Broken = () => {
      throw failure
    }

    expect(() => renderToString(() => <RootBoundary record={record}><Broken /></RootBoundary>)).toThrow(failure)
    expect(() => boot({ record, root: {}, start: () => { throw failure } })).toThrow(failure)

    expect(readCrashRecords(storage).map((item) => item.category)).toEqual(["root_render"])
  })

  test("a failure an inner boundary handles is not a fatal record", () => {
    const { storage, record } = setup()
    const Broken = () => {
      throw new Error(SECRET)
    }

    const html = renderToString(() => (
      <RootBoundary record={record}>
        <ErrorBoundary fallback={() => <p>Handled</p>}>
          <Broken />
        </ErrorBoundary>
      </RootBoundary>
    ))

    expect(html).toContain("Handled")
    expect(readCrashRecords(storage)).toEqual([])
  })

  test("retention keeps the newest bounded records and survives unusable storage", () => {
    const storage = memory()
    for (let index = 0; index < CRASH_LIMIT + 5; index += 1) {
      const { record, clock } = setup({ storage, build: `build-${index}` })
      clock.value += index
      record("boot")
    }
    const retained = readCrashRecords(storage)
    expect(retained).toHaveLength(CRASH_LIMIT)
    expect(retained.at(-1)?.build).toBe(`build-${CRASH_LIMIT + 4}`)
    expect(retained[0]?.build).toBe("build-5")

    const blocked: StorageLike = { getItem: () => { throw new Error("blocked") }, setItem: () => { throw new Error("full") } }
    expect(setup({ storage: blocked }).record("boot")).toBe(false)
    expect(setup({ storage: null }).record("boot")).toBe(false)
    storage.setItem(CRASH_KEY, "not json")
    expect(readCrashRecords(storage)).toEqual([])
  })

  test("build names come from the emitted entry file and never from unsafe text", () => {
    expect(buildOf("https://app.example/assets/index-Ab12Cd.js?x=1")).toBe("index-Ab12Cd")
    expect(buildOf("file:///Users/me/ycoding/apps/web/src/main.tsx")).toBe("main")
    expect(buildOf("https://app.example/assets/white space.js")).toBe("unknown")
    expect(buildOf("")).toBe("unknown")
  })
})
