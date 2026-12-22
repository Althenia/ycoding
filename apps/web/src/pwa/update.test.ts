import { describe, expect, test } from "bun:test"
import { ACTIVATE_UPDATE, buildIdentity } from "./update-protocol"
import { UPDATE_CHECK_MS, createAppUpdate, hasUnsavedWork } from "./update"

type Listener = () => void

function fakeBrowser(options: { readonly controlled?: boolean; readonly waiting?: boolean; readonly installing?: boolean } = {}) {
  const calls: string[] = []
  const listeners = new Map<string, Listener[]>()
  const on = (target: string) => (type: string, listener: Listener) => listeners.set(`${target}:${type}`, [...(listeners.get(`${target}:${type}`) ?? []), listener])
  const emit = (key: string) => (listeners.get(key) ?? []).forEach((listener) => listener())
  const worker = (name: string) => {
    const self = {
      state: "installing" as string,
      postMessage: (message: unknown) => { calls.push(`${name}.postMessage ${JSON.stringify(message)}`) },
      addEventListener: on(name),
    }
    return self
  }
  const waiting = options.waiting === true ? { ...worker("waiting"), state: "installed" } : undefined
  const registration = {
    installing: options.installing === true ? worker("installing") : undefined as ReturnType<typeof worker> | undefined,
    waiting,
    update: () => { calls.push("registration.update"); return Promise.resolve() },
    addEventListener: on("registration"),
  }
  const container = { controller: options.controlled === false ? null : {}, addEventListener: on("container") }
  const timers: { readonly run: () => void; readonly ms: number }[] = []
  const environment = {
    container,
    reload: () => { calls.push("reload") },
    every: (ms: number, run: () => void) => { timers.push({ run, ms }); return () => { calls.push(`stop ${ms}`) } },
    onResume: (listener: Listener) => { listeners.set("resume", [listener]); return () => { calls.push("stop resume") } },
    unsaved: () => false,
    now: () => 0,
  }
  return { calls, emit, registration, container, environment, timers, worker }
}

describe("web build identity", () => {
  test("follows the built entry document, so a new deployment changes the service worker bytes", async () => {
    const first = await buildIdentity('<script type="module" src="/assets/index-aaa.js"></script>')
    expect(first).toMatch(/^[0-9a-f]{16}$/)
    expect(await buildIdentity('<script type="module" src="/assets/index-aaa.js"></script>')).toBe(first)
    expect(await buildIdentity('<script type="module" src="/assets/index-bbb.js"></script>')).not.toBe(first)
  })
})

describe("update notice", () => {
  test("offers a build that installed behind the running page and never reloads on its own", () => {
    const browser = fakeBrowser()
    const update = createAppUpdate()
    update.start(browser.registration, browser.environment)
    expect(update.available()).toBe(false)
    const next = browser.worker("next")
    browser.registration.installing = next
    browser.emit("registration:updatefound")
    expect(update.available()).toBe(false)
    next.state = "installed"
    browser.emit("next:statechange")
    expect(update.available()).toBe(true)
    browser.emit("container:controllerchange")
    expect(browser.calls).not.toContain("reload")
  })

  test("a first install that controls no page yet is not an update", () => {
    const browser = fakeBrowser({ controlled: false })
    const update = createAppUpdate()
    update.start(browser.registration, browser.environment)
    const next = browser.worker("next")
    browser.registration.installing = next
    browser.emit("registration:updatefound")
    next.state = "installed"
    browser.emit("next:statechange")
    expect(update.available()).toBe(false)
  })

  test("a build already waiting when the page opens is offered at once", () => {
    const browser = fakeBrowser({ waiting: true })
    const update = createAppUpdate()
    update.start(browser.registration, browser.environment)
    expect(update.available()).toBe(true)
  })

  test("a build still installing when the page opens is offered once it finishes", () => {
    const browser = fakeBrowser({ installing: true })
    const update = createAppUpdate()
    update.start(browser.registration, browser.environment)
    expect(update.available()).toBe(false)
    browser.registration.installing!.state = "installed"
    browser.emit("installing:statechange")
    expect(update.available()).toBe(true)
    update.apply()
    expect(browser.calls).toEqual([`installing.postMessage ${JSON.stringify({ type: ACTIVATE_UPDATE })}`])
  })

  test("when another tab hands control to the new build, the offer stays and Update reloads at once", () => {
    const browser = fakeBrowser({ waiting: true })
    const update = createAppUpdate()
    update.start(browser.registration, browser.environment)
    browser.emit("container:controllerchange")
    expect(update.available()).toBe(true)
    expect(browser.calls).toEqual([])
    update.apply()
    expect(browser.calls).toEqual(["reload"])
  })

  test("work started after Update is checked again before the reload, and the reload waits for it", () => {
    const browser = fakeBrowser({ waiting: true })
    let unsaved = false
    const update = createAppUpdate()
    update.start(browser.registration, { ...browser.environment, unsaved: () => unsaved })
    update.apply()
    unsaved = true
    browser.emit("container:controllerchange")
    expect(browser.calls).not.toContain("reload")
    expect([update.available(), update.blocked(), update.applying()]).toEqual([true, true, false])
    unsaved = false
    update.apply()
    expect(browser.calls.filter((call) => call === "reload")).toHaveLength(1)
  })

  test("Update activates the waiting build and reloads only once it controls the page", () => {
    const browser = fakeBrowser({ waiting: true })
    const update = createAppUpdate()
    update.start(browser.registration, browser.environment)
    update.apply()
    expect(browser.calls).toEqual([`waiting.postMessage ${JSON.stringify({ type: ACTIVATE_UPDATE })}`])
    expect(update.applying()).toBe(true)
    browser.emit("container:controllerchange")
    expect(browser.calls.at(-1)).toBe("reload")
    browser.emit("container:controllerchange")
    expect(browser.calls.filter((call) => call === "reload")).toHaveLength(1)
  })

  test("unsent work holds the update until it is sent or cleared, without reloading", () => {
    const browser = fakeBrowser({ waiting: true })
    let unsaved = true
    const update = createAppUpdate()
    update.start(browser.registration, { ...browser.environment, unsaved: () => unsaved })
    update.apply()
    expect(update.blocked()).toBe(true)
    expect(update.applying()).toBe(false)
    expect(browser.calls).toEqual([])
    unsaved = false
    update.apply()
    expect(update.blocked()).toBe(false)
    expect(browser.calls).toEqual([`waiting.postMessage ${JSON.stringify({ type: ACTIVATE_UPDATE })}`])
  })

  test("retained work outside the current page prevents activation and a late reload until cleared or unmounted", () => {
    const browser = fakeBrowser({ waiting: true })
    const update = createAppUpdate()
    update.start(browser.registration, browser.environment)
    const drafts = new Map([["another-session", "not sent"]])
    const release = update.holdWhile(() => drafts.size !== 0)
    update.apply()
    expect(browser.calls).toEqual([])
    drafts.clear()
    update.apply()
    expect(browser.calls).toEqual([`waiting.postMessage ${JSON.stringify({ type: ACTIVATE_UPDATE })}`])
    drafts.set("another-session", "new work")
    browser.emit("container:controllerchange")
    expect(update.blocked()).toBe(true)
    expect(browser.calls).not.toContain("reload")
    release()
    update.apply()
    expect(browser.calls.at(-1)).toBe("reload")
  })

  test("Later hides the notice for this build, and a newer build offers itself again", () => {
    const browser = fakeBrowser({ waiting: true })
    const update = createAppUpdate()
    update.start(browser.registration, browser.environment)
    update.dismiss()
    expect(update.available()).toBe(false)
    expect(update.pending()).toBe(true)
    expect(update.dismissed()).toBe(true)
    expect(browser.calls).toEqual([])
    const newer = browser.worker("newer")
    browser.registration.installing = newer
    browser.emit("registration:updatefound")
    newer.state = "installed"
    browser.emit("newer:statechange")
    expect(update.available()).toBe(true)
    expect(update.pending()).toBe(true)
    expect(update.dismissed()).toBe(false)
    update.apply()
    expect(browser.calls).toEqual([`newer.postMessage ${JSON.stringify({ type: ACTIVATE_UPDATE })}`])
  })

  test("checks for a new build on a fixed interval and when the app returns, at most once a minute, and stops on teardown", () => {
    const browser = fakeBrowser()
    let now = 0
    const update = createAppUpdate()
    const stop = update.start(browser.registration, { ...browser.environment, now: () => now })
    expect(browser.timers.map((timer) => timer.ms)).toEqual([UPDATE_CHECK_MS])
    browser.timers[0]!.run()
    browser.emit("resume")
    now = 61_000
    browser.emit("resume")
    expect(browser.calls.filter((call) => call === "registration.update")).toHaveLength(2)
    stop()
    expect(browser.calls).toContain(`stop ${UPDATE_CHECK_MS}`)
    expect(browser.calls).toContain("stop resume")
  })
})

describe("unsent work", () => {
  const field = (value: string) => ({ value })
  const page = { fields: [field(""), field("  ")], attachments: 0, choices: 0, delivering: 0 }
  test("counts typed text, attached files, chosen answers and messages still being delivered", () => {
    expect(hasUnsavedWork(page)).toBe(false)
    expect(hasUnsavedWork({ ...page, fields: [field("draft")] })).toBe(true)
    expect(hasUnsavedWork({ ...page, attachments: 1 })).toBe(true)
    expect(hasUnsavedWork({ ...page, choices: 1 })).toBe(true)
    expect(hasUnsavedWork({ ...page, delivering: 1 })).toBe(true)
  })
})
