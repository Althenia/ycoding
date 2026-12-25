import { afterAll, beforeAll, expect, test } from "bun:test"
import type { RemoteErrorCode } from "@ycoding-ai/remote"
import { launchBrowser, decodeBoolean, decodeNullable, decodeNumber, decodeRecord, decodeString } from "./cdp"
import { startRelayDouble } from "../test/relay-double"
import { readModelRef, type ModelRefView } from "../src/remote/projection"
import type { ModelOption } from "../src/remote/catalog"

const port = 4426
const executable = process.env.YCODING_WEB_CHROME
if (!executable) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined
beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], { cwd: new URL("..", import.meta.url).pathname, stdout: "ignore", stderr: "ignore" })
  for (let attempt = 0; attempt < 60; attempt++) {
    if (await fetch(`http://127.0.0.1:${port}/verify/model-replay-fixture.html`).then((response) => response.ok, () => false)) { browser = await launchBrowser(executable, 1440, 900); return }
    await Bun.sleep(100)
  }
  throw new Error("Model fixture did not start")
}, 30_000)
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

const models: ModelOption[] = [
  { providerID: "anthropic", providerName: "Anthropic", id: "claude-1", name: "Claude 1", variants: ["low", "high"] },
  { providerID: "anthropic", providerName: "Anthropic", id: "claude-2", name: "Claude 2", variants: ["low", "high"] },
  { providerID: "openai", providerName: "OpenAI", id: "model-a", name: "Model A", variants: ["low", "high", "max"], profiles: [{ name: "profileA", active: true, variants: ["high"] }, { name: "profileB", active: false, variants: ["low"] }] },
  { providerID: "openai", providerName: "OpenAI", id: "model-a-fast", name: "Model A Fast", variants: ["medium", "high"], speed: { base: "model-a", tier: "fast" } },
  { providerID: "openai", providerName: "OpenAI", id: "model-b", name: "Model B", variants: ["low", "high"] },
  { providerID: "openai", providerName: "OpenAI", id: "model-c", name: "Model C", variants: ["medium", "high"] },
  { providerID: "openai", providerName: "OpenAI", id: "model-d", name: "Model D", variants: ["default", "none"] },
  { providerID: "openai", providerName: "OpenAI", id: "model-plain", name: "Model Plain", variants: [] },
]
const speedModels: ModelOption[] = ["", "-fast", "-500k", "-500k-fast"].map((suffix) => ({
  providerID: "openrouter", providerName: "OpenRouter", id: `router-pro${suffix}`,
  name: `Router Pro${suffix.endsWith("-fast") ? " Fast" : ""}${suffix.includes("500k") ? " 500k" : ""}`,
  variants: ["low", "medium", "high", "xhigh"],
  ...(suffix.endsWith("-fast") ? { speed: { base: `router-pro${suffix.slice(0, -5)}`, tier: "fast" as const } } : {}),
  profiles: [{ name: "Research and development account", active: true, variants: ["low", "high"] }],
}))
type Page = Awaited<ReturnType<NonNullable<typeof browser>["openPage"]>>
async function wait(page: Page, expression: string) {
  for (let attempt = 0; attempt < 100; attempt++) {
    if (await page.evaluate(`Boolean(${expression})`)) return
    await Bun.sleep(30)
  }
  throw new Error(`Timed out: ${expression}`)
}
async function harness(initial: ModelRefView | null = { providerID: "openai", id: "model-a", variant: "max" }, preferred?: ModelRefView, defaultModel: ModelRefView = { providerID: "openai", id: "model-a" }, viewport: readonly [number, number] = [1440, 900]) {
  let current: ModelRefView | undefined = initial ?? undefined
  let catalogModels: readonly ModelOption[] = models
  let refused = false
  let promptRejection: { readonly code: RemoteErrorCode; readonly message: string } | undefined
  let sessionRevision = 2
  const admitted: Array<{ readonly id: unknown; readonly text: unknown; readonly delivery: unknown; readonly model: ModelRefView | undefined }> = []
  const session = () => ({ id: "ses_a", title: "Model replay", agent: "god", model: current === undefined ? undefined : { ...current }, time: { created: 1, updated: sessionRevision++ } })
  const relay = await startRelayDouble({
    advertisedSessions: ["ses_a"],
    snapshot: () => ({ sourceEpoch: "epoch_1", session: session(), messages: [], watermark: { type: "log.synced", aggregateID: "ses_a", seq: 0 } }),
    handler: (request) => {
      if (request.operation === "catalog.get") return { ok: true, value: { defaultModel, agents: [{ id: "god", name: "God", mode: "primary", hidden: false }], models: catalogModels, commands: [{ name: "plan", description: "Plan" }], skills: [], references: [], resources: [] } }
      if (request.operation === "session.list") return { ok: true, value: { data: [session()], cursor: {} } }
      if (request.operation === "session.get") return { ok: true, value: { data: session() } }
      if (request.operation === "session.prompt") {
        if (promptRejection) {
          const failure = promptRejection
          promptRejection = undefined
          return { ok: false, code: failure.code, message: failure.message }
        }
        admitted.push({ id: request.input?.id, text: request.input?.text, delivery: request.input?.delivery, model: current === undefined ? undefined : { ...current } })
        relay.pushEvent("ses_a", {
          type: "session.input.admitted",
          data: {
            inputID: String(request.input?.id ?? ""),
            input: { type: "user", delivery: request.input?.delivery === "queue" ? "queue" : "steer", data: { text: String(request.input?.text ?? "") } },
          },
        })
        return "default"
      }
      if (request.operation !== "session.switchModel") return "default"
      if (refused) return { ok: false, code: "forbidden", message: "Switch refused" }
      const chosen = readModelRef(request.input?.model)
      if (!chosen) return { ok: false, code: "invalid_message", message: "Invalid model reference" }
      current = chosen
      relay.pushEvent("ses_a", { type: "session.model.selected", data: { sessionID: "ses_a", model: current } })
      return { ok: true, value: { data: session() } }
    },
  })
  const page = await browser!.openPage()
  await page.setViewport(viewport[0], viewport[1])
  if (viewport[0] === 390) await page.setCoarsePointer(true)
  const storageSession = crypto.randomUUID()
  await page.injectOnNewDocument(`if(localStorage.getItem('__modelReplayStorageSession')!==${JSON.stringify(storageSession)}){localStorage.removeItem('ycoding.remote.recent-models');localStorage.removeItem('ycoding.remote.preferred-model');localStorage.setItem('__modelReplayStorageSession',${JSON.stringify(storageSession)})}${preferred ? `localStorage.setItem('ycoding.remote.preferred-model',${JSON.stringify(JSON.stringify(preferred))})` : ""}`)
  await page.navigate(`http://127.0.0.1:${port}/verify/model-replay-fixture.html?relay=${encodeURIComponent(relay.wsURL("dev_1"))}`)
  await wait(page, `window.modelReplayStore?.state().transport.kind === 'open' && window.modelReplayStore.state().sessions.length > 0`)
  await page.evaluate(`window.modelReplayStore.selectSession('ses_a')`)
  await wait(page, `document.querySelector('.model-control__trigger')?.disabled === false`)
  return {
    page, relay, admitted, current: () => current,
    refuse: () => { refused = true },
    rejectNextPrompt: (code: RemoteErrorCode = "forbidden", message = "Prompt admission was rejected") => { promptRejection = { code, message } },
    rejectNextPromptTransient: (message = "Temporary admission outage") => { promptRejection = { code: "internal_error", message } },
    refreshSessionInfo: () => relay.pushSessions(["ses_a"]),
    setCatalogModels: (next: readonly ModelOption[]) => { catalogModels = next },
    external: (model: ModelRefView) => { current = model; relay.pushEvent("ses_a", { type: "session.model.selected", data: { sessionID: "ses_a", model } }) },
    close: async () => { await page.close(); await relay.stop() },
  }
}
async function choose(page: Page, name: string) {
  await openModelList(page)
  await page.evaluate(`[...document.querySelectorAll('.model-control__model')].find(option=>option.textContent.startsWith(${JSON.stringify(name)})).click()`)
  await wait(page, `!document.querySelector('.model-control__surface')`)
}
async function openModelList(page: Page, chip = '.model-control__trigger[aria-label="Model"]') {
  await page.evaluate(`document.querySelector(${JSON.stringify(chip)}).click()`)
  await wait(page, `document.activeElement === document.querySelector('[aria-label="Search models"]')`)
}
async function openModelSettings(page: Page, chip?: string) {
  await openModelList(page, chip)
  await page.evaluate(`document.querySelector('button[aria-label="Model settings"]').click()`)
  await wait(page, `!document.querySelector('[aria-label="Search models"]') && document.querySelector('.model-control__switch')?.getClientRects().length > 0`)
}
async function send(page: Page, text: string) {
  await page.evaluate(`(() => { const field=document.querySelector('.mini-composer__mount textarea'); field.value=${JSON.stringify(text)}; field.dispatchEvent(new Event('input',{bubbles:true})); document.querySelector('[aria-label="Send prompt"]').click(); })()`)
}
async function waitForOperation(relay: Awaited<ReturnType<typeof startRelayDouble>>, operation: string) {
  for (let attempt = 0; attempt < 100; attempt++) {
    if (relay.requests.some((request) => request.operation === operation)) return
    await Bun.sleep(30)
  }
  throw new Error(`Timed out waiting for ${operation}`)
}
async function effort(page: Page, value: string) {
  await openModelSettings(page)
  await page.evaluate(`document.querySelector('[aria-label="Clear reasoning effort override"]').click()`)
  if (value !== "Model settings") {
    await page.evaluate(`document.querySelector('[role="slider"]').focus()`)
    await page.pressKey("End", "End", 35)
  }
  await page.evaluate(`document.querySelector('[aria-label="Close model picker"]').click()`)
}

test("Choose model returns focus to its model chip and Effort/Profile invokers", async () => {
  for (const width of [1440, 390]) {
    const h = await harness({ providerID: "openai", id: "model-a", variant: "high", profile: "profileA" }, undefined, undefined, [width, 900])
    try {
      const page = h.page
      const chip = width === 390 ? '.composer__selection-sheet .model-control__trigger[aria-label="Model"]' : '.model-control__trigger[aria-label="Model"]'
      const search = 'document.querySelector(\'input[aria-label="Search models"]\')'
      const settings = 'document.querySelector(\'button[aria-label="Model settings"]\')'
      const back = 'document.querySelector(\'button[aria-label="Back to model settings"]\')'
      const switchModel = 'document.querySelector(\'.model-control__switch[aria-label="Choose model"]\')'
      const closes = width === 390 ? '[aria-label="Close Choose model"]' : '[aria-label="Close model picker"]'
      const chipFocused = `!document.querySelector('.model-control__surface') && document.activeElement === window.modelChip`
      const draft = "Keep this unsent model draft"
      await page.evaluate(`(() => { window.modelDraft = document.querySelector('textarea[aria-label="Message your agent"]'); window.modelDraft.focus(); window.modelDraft.value = ${JSON.stringify(draft)}; window.modelDraft.dispatchEvent(new InputEvent('input', {bubbles:true})); })()`)
      if (width === 390) {
        await wait(page, `document.querySelector('.composer-toolbar__more')?.hidden === false`)
        await page.evaluate(`document.querySelector('.composer-toolbar__more').click()`)
        await page.evaluate(`window.selectionTrigger = document.querySelector('.composer__mobile-trigger'); window.selectionTrigger.focus()`)
        await wait(page, `document.activeElement === window.selectionTrigger`)
        await page.pressKey("Enter", "Enter", 13, "\r")
        await wait(page, `document.querySelector(${JSON.stringify(chip)})?.disabled === false`)
        await page.evaluate(`window.selectionSheet = document.querySelector('.composer__selection-sheet').closest('dialog')`)
      }
      await page.evaluate(`window.modelChip = document.querySelector(${JSON.stringify(chip)}); window.modelChip.focus()`)
      const requests = () => h.relay.requests.filter((request) => ["session.switchModel", "session.prompt", "session.command", "integration.activate"].includes(request.operation))
      const before = requests().length
      await page.pressKey("Enter", "Enter", 13, "\r")
      expect(await page.evaluate(`!!document.querySelector('[role="dialog"][aria-label="Choose model"],dialog[aria-label="Choose model"][open]')`)).toBe(true)
      await wait(page, `${search} && document.activeElement === ${search}`)
      expect(await page.evaluate(`!!${settings} && !${back}`)).toBe(true)
      const active = () => page.evaluate(`(() => {const field = ${search}; return field && document.getElementById(field.getAttribute('aria-activedescendant'))?.getAttribute('aria-label');})()`)
      const first = await active()
      expect(first).toBe("Model A · OpenAI · model-a · profile profileA")
      await page.pressKey("ArrowDown", "ArrowDown", 40)
      expect(await active()).toContain("Model B · OpenAI · model-b")
      await page.pressKey("ArrowUp", "ArrowUp", 38)
      expect(await active()).toBe(first)
      expect(await page.evaluate(`document.activeElement === ${search}`)).toBe(true)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await wait(page, chipFocused)
      expect(await page.evaluate('window.modelChip.getAttribute("aria-expanded")')).toBe("false")
      await page.pressKey("Enter", "Enter", 13, "\r")
      await wait(page, `${search} && document.activeElement === ${search}`)
      await page.pressEscape()
      await wait(page, chipFocused)
      if (width === 390) expect(await page.evaluate(`window.selectionSheet.matches(':modal') && window.selectionSheet.contains(document.activeElement)`)).toBe(true)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await wait(page, `${search} && document.activeElement === ${search}`)
      await page.evaluate(`document.querySelector(${JSON.stringify(closes)}).click()`)
      await wait(page, chipFocused)

      await page.pressKey("Enter", "Enter", 13, "\r")
      await wait(page, `!!${settings}`)
      await page.evaluate(`${settings}.click()`)
      await wait(page, `!!${switchModel}`)
      expect(await page.evaluate(`document.querySelector('[role="slider"]').getAttribute('aria-valuetext')`)).toBe("High")
      expect(await page.evaluate(`document.querySelector('button[aria-label="Profile"]').textContent`)).toContain("profileA")
      await page.evaluate(`window.modelSwitch = ${switchModel}; window.modelSwitch.focus()`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await wait(page, `${search} && document.activeElement === ${search}`)
      expect(await page.evaluate(`window.modelSwitch.getClientRects().length === 0 || !!window.modelSwitch.closest('[inert]')`)).toBe(true)
      expect(await page.evaluate(`!!${back}`)).toBe(true)
      await page.evaluate(`(() => { const field = ${search}; field.value = 'Claude'; field.dispatchEvent(new InputEvent('input', {bubbles:true})); })()`)
      expect(await page.evaluate(`document.querySelectorAll('.model-control__model').length`)).toBe(2)
      await page.pressEscape()
      await wait(page, `!${search} && document.activeElement === window.modelSwitch`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await wait(page, `${search} && document.activeElement === ${search}`)
      expect(await page.evaluate(`${search}.value`)).toBe("")
      await page.evaluate(`${back}.click()`)
      await wait(page, `!${search} && document.activeElement === window.modelSwitch`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await wait(page, `${search} && document.activeElement === ${search}`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await wait(page, `!${search} && document.activeElement === window.modelSwitch`)
      expect(await page.evaluate(`document.activeElement === window.modelChip`)).toBe(false)
      expect(await page.evaluate(`document.querySelector('[role="slider"]').getAttribute('aria-valuetext')`)).toBe("High")
      expect(await page.evaluate(`document.querySelector('button[aria-label="Profile"]').textContent`)).toContain("profileA")
      await page.pressKey("Enter", "Enter", 13, "\r")
      await wait(page, `${search} && document.activeElement === ${search}`)
      await page.evaluate(`document.querySelector(${JSON.stringify(closes)}).click()`)
      await wait(page, chipFocused)
      if (width === 390) {
        expect(await page.evaluate(`window.selectionSheet.matches(':modal')`)).toBe(true)
        await page.pressEscape()
        await wait(page, `!window.selectionSheet.open && document.activeElement === window.selectionTrigger`)
      }
      expect(await page.evaluate(`window.modelDraft === document.querySelector('textarea[aria-label="Message your agent"]') && window.modelDraft.value`)).toBe(draft)
      expect(requests()).toHaveLength(before)
    } finally { await h.close() }
  }
}, 45_000)

test("model settings effort slider submits a provider-offered variant", async () => {
  const h = await harness({ providerID: "openai", id: "model-a" })
  try {
    await openModelSettings(h.page)
    await h.page.evaluate(`document.querySelector('[role="slider"]').focus()`)
    await h.page.pressKey("End", "End", 35)
    expect(await h.page.evaluate(`document.querySelector('[role="slider"]').getAttribute('aria-valuetext')`)).toBe("Max")
    await h.page.evaluate(`document.querySelector('[aria-label="Close model picker"]').click()`)
    await send(h.page, "Use maximum effort")
    await wait(h.page, `document.querySelector('textarea').value === ''`)
    expect(h.relay.requests.find((request) => request.operation === "session.switchModel")?.input?.model).toEqual({ providerID: "openai", id: "model-a", variant: "max" })
  } finally { await h.close() }
})

test("models without adjustable effort explain their settings in the picker", async () => {
  for (const viewport of [[390, 844], [1440, 900]] as const) {
    const h = await harness({ providerID: "openai", id: "model-plain" }, undefined, undefined, viewport)
    try {
      if (viewport[0] === 390) {
        await h.page.evaluate(`document.querySelector('.composer__mobile-trigger').click()`)
        await wait(h.page, `document.querySelector('.composer__selection-sheet .model-control__trigger')?.disabled === false`)
      }
      await openModelSettings(h.page, viewport[0] === 390 ? '.composer__selection-sheet .model-control__trigger' : undefined)
      expect(await h.page.evaluate(`document.querySelector('.model-control__surface')?.textContent ?? null`)).toContain("This model has no adjustable effort; it uses its own settings.")
      expect(await h.page.evaluate(`document.querySelector('.model-control__surface [role="slider"]') === null`)).toBe(true)
      expect(h.relay.requests.filter((request) => request.operation === "session.switchModel")).toHaveLength(0)
    } finally { await h.close() }
  }
  const h = await harness({ providerID: "openai", id: "model-a", profile: "no-effort" })
  try {
    h.setCatalogModels(models.map((item) => item.id === "model-a" ? { ...item, profiles: [{ name: "no-effort", active: true, variants: [] }] } : item))
    await h.page.evaluate(`window.modelReplayStore.loadCatalog({sessionID:'ses_a'}, {refresh:true})`)
    await wait(h.page, `window.modelReplayStore.state().catalogs['session:ses_a']?.models.find(item=>item.id==='model-a')?.profiles?.[0]?.name === 'no-effort'`)
    await openModelSettings(h.page)
    expect(await h.page.evaluate(`document.querySelector('.model-control__surface').textContent`)).toContain("This model has no adjustable effort; it uses its own settings.")
    expect(await h.page.evaluate(`document.querySelector('.model-control__surface [role="slider"]') === null`)).toBe(true)
  } finally { await h.close() }
})

test("omitted effort is not an offered slider stop and clearing stays separate from variant selection", async () => {
  const h = await harness({ providerID: "openai", id: "model-a" })
  try {
    expect(await h.page.evaluate(`document.querySelector('.model-control__effort')?.textContent ?? null`)).toBe(null)
    await openModelSettings(h.page)
    expect(await h.page.evaluate(`[...document.querySelectorAll('.model-control__labels span')].map(node=>node.textContent)`)).toEqual(["Low", "High", "Max"])
    expect(await h.page.evaluate(`document.querySelector('[role="slider"]').getAttribute('aria-valuetext')`)).toBe("No effort override")
    await h.page.evaluate(`document.querySelector('[role="slider"]').focus()`)
    await h.page.pressKey("Home", "Home", 36)
    expect(await h.page.evaluate(`document.querySelector('[role="slider"]').getAttribute('aria-valuetext')`)).toBe("Low")
    await h.page.evaluate(`document.querySelector('[aria-label="Clear reasoning effort override"]').click()`)
    expect(await h.page.evaluate(`document.querySelector('.model-control__switch strong').textContent`)).toBe("Model settings")
    expect(await h.page.evaluate(`document.querySelector('[role="slider"]').getAttribute('aria-valuetext')`)).toBe("No effort override")
    expect(await h.page.evaluate(`window.modelReplayStore.state().selectedSessionInfo.model`)).toEqual({ providerID: "openai", id: "model-a" })
    expect(h.relay.requests.filter((request) => request.operation === "session.switchModel")).toHaveLength(0)
  } finally { await h.close() }
})

test("provider-offered none and default remain selectable explicit variants", async () => {
  const h = await harness()
  try {
    await choose(h.page, "Model D")
    await openModelSettings(h.page)
    expect(await h.page.evaluate(`[...document.querySelectorAll('.model-control__labels span')].map(node=>node.textContent)`)).toEqual(["None", "Default"])
    await h.page.evaluate(`document.querySelector('[role="slider"]').focus()`)
    await h.page.pressKey("Home", "Home", 36)
    expect(await h.page.evaluate(`document.querySelector('[role="slider"]').getAttribute('aria-valuetext')`)).toBe("None")
    await h.page.pressKey("End", "End", 35)
    expect(await h.page.evaluate(`document.querySelector('[role="slider"]').getAttribute('aria-valuetext')`)).toBe("Default")
    await h.page.evaluate(`document.querySelector('[aria-label="Close model picker"]').click()`)
    await send(h.page, "Use offered default")
    await wait(h.page, `document.querySelector('textarea').value === ''`)
    expect(h.relay.requests.find((request) => request.operation === "session.switchModel")?.input?.model).toEqual({ providerID: "openai", id: "model-d", variant: "default" })
  } finally { await h.close() }
})

test("explicit provider profiles switch before prompts, fail closed, and never activate a global integration", async () => {
  const h = await harness({ providerID: "openai", id: "model-a" })
  try {
    await openModelSettings(h.page)
    await h.page.evaluate(`document.querySelector('[aria-label="Profile"]').click()`)
    await h.page.evaluate(`[...document.querySelectorAll('[role="option"]')].find(option=>option.textContent.includes('profileA')).click()`)
    expect(await h.page.evaluate(`document.querySelector('.model-control__trigger').textContent`)).toContain("profileA")
    await send(h.page, "Profile A")
    await wait(h.page, `document.querySelector('textarea').value === ''`)
    expect(h.relay.requests.filter((request) => request.operation === "session.switchModel").at(-1)?.input?.model).toEqual({ providerID: "openai", id: "model-a", profile: "profileA" })
    expect(h.relay.requests.some((request) => ["integration.activate"].includes(request.operation))).toBe(false)
    expect(await h.page.evaluate(`document.querySelector('.composer__model-warning') === null`)).toBe(true)
  } finally { await h.close() }

  const failed = await harness({ providerID: "openai", id: "model-a" })
  try {
    failed.refuse()
    await openModelSettings(failed.page)
    await failed.page.evaluate(`document.querySelector('[aria-label="Profile"]').click()`)
    await failed.page.evaluate(`[...document.querySelectorAll('[role="option"]')].find(option=>option.textContent.includes('profileB')).click()`)
    await send(failed.page, "Do not send after failed switch")
    await wait(failed.page, `window.modelReplayStore.state().mutations.some(item=>item.state==='failed')`)
    expect(failed.relay.requests.filter((request) => request.operation === "session.switchModel")).toHaveLength(1)
    expect(failed.relay.requests.filter((request) => request.operation === "session.prompt")).toHaveLength(0)
    expect(failed.relay.requests.some((request) => ["integration.activate"].includes(request.operation))).toBe(false)
  } finally { await failed.close() }
})

test("compact Profile Default row opens full choices inside the same model panel", async () => {
  const h = await harness({ providerID: "openai", id: "model-a" })
  try {
    await openModelSettings(h.page)
    expect(await h.page.evaluate(`document.querySelector('[aria-label="Profile"]').textContent`)).toBe("Profile · Default")
    await h.page.evaluate(`window.profileSurface=document.querySelector('.model-control__surface'); document.querySelector('[aria-label="Profile"]').click()`)
    expect(await h.page.evaluate(`window.profileSurface === document.querySelector('.model-control__surface') && window.profileSurface.contains(document.querySelector('[role="option"]'))`)).toBe(true)
    expect(await h.page.evaluate(`document.querySelectorAll('[role="dialog"]').length`)).toBe(1)
    await h.page.pressKey("Escape", "Escape", 27)
    expect(await h.page.evaluate(`document.activeElement === document.querySelector('[aria-label="Profile"]')`)).toBe(true)
  } finally { await h.close() }
})

test("a long selected profile stays inside the composer model trigger without hiding its model identity", async () => {
  const profile = "Research and development account"
  const h = await harness({ providerID: "openai", id: "model-a", profile })
  try {
    h.setCatalogModels(models.map((item) => item.id === "model-a" ? { ...item, profiles: [{ name: profile, active: true, variants: ["high"] }] } : item))
    await h.page.evaluate(`window.modelReplayStore.loadCatalog({sessionID:'ses_a'}, {refresh:true})`)
    await wait(h.page, `window.modelReplayStore.state().catalogs['session:ses_a']?.models.find(item=>item.id==='model-a')?.profiles?.[0]?.name === ${JSON.stringify(profile)}`)
    expect(await h.page.evaluate(`(() => { const trigger=document.querySelector('.model-control__trigger'), rect=trigger.getBoundingClientRect(); return trigger.scrollWidth<=trigger.clientWidth && trigger.querySelector('.model-control__name').getBoundingClientRect().width>=24 && [...trigger.children].filter(child => getComputedStyle(child).display !== 'none').every(child=>{ const box=child.getBoundingClientRect(); return box.left>=rect.left && box.right<=rect.right; }); })()`)).toBe(true)
  } finally { await h.close() }
})

test("catalog speeds and effort labels submit their exact original IDs", async () => {
  const h = await harness({ providerID: "openrouter", id: "router-pro", variant: "low" })
  try {
    h.setCatalogModels([...models,
      { providerID: "openrouter", providerName: "OpenRouter", id: "router-pro", name: "Router Pro", variants: ["low", "medium", "high", "xhigh"] },
      { providerID: "openrouter", providerName: "OpenRouter", id: "router-pro-fast", name: "Router Pro Fast", variants: ["low", "high", "xhigh"], speed: { base: "router-pro", tier: "fast" } },
      { providerID: "openrouter", providerName: "OpenRouter", id: "router-pro-ultrafast", name: "Router Pro Ultrafast", variants: ["low", "high", "xhigh"], speed: { base: "router-pro", tier: "ultrafast" } },
    ])
    await h.page.evaluate(`window.modelReplayStore.loadCatalog({sessionID:'ses_a'}, {refresh:true})`)
    await wait(h.page, `window.modelReplayStore.state().catalogs['session:ses_a']?.models.some(item=>item.id==='router-pro-ultrafast')`)
    await openModelSettings(h.page)
    expect(await h.page.evaluate(`[...document.querySelectorAll('.model-control__labels span')].map(node=>node.textContent)`)).toEqual(["Low", "Medium", "High", "Extra High"])
    expect(await h.page.evaluate(`document.querySelector('.model-control__switch strong').textContent`)).toBe("Low")
    await send(h.page, "Retain offered ID")
    await waitForOperation(h.relay, "session.prompt")
    expect(h.current()?.variant).toBe("low")
    await h.page.evaluate(`document.querySelector('[aria-label="Model speed"]').click()`)
    expect(await h.page.evaluate(`[...document.querySelectorAll('.model-control__choices [role="option"]')].map(node=>node.getAttribute('aria-label'))`)).toEqual(["Standard", "Fast", "Ultrafast"])
    await h.page.evaluate(`document.querySelector('.model-control__choices [role="option"][aria-label="Ultrafast"]').click()`)
    expect(await h.page.evaluate(`document.querySelector('[role="slider"]').getAttribute('aria-valuetext')`)).toBe("Low")
    await h.page.evaluate(`document.querySelector('[role="slider"]').focus()`)
    await h.page.pressKey("End", "End", 35)
    expect(await h.page.evaluate(`document.querySelector('.model-control__switch strong').textContent`)).toBe("Extra High")
    await send(h.page, "Use ultrafast xhigh")
    await wait(h.page, `window.modelReplayStore.state().selectedSessionInfo?.model?.id === 'router-pro-ultrafast'`)
    expect(h.relay.requests.find((request) => request.operation === "session.switchModel")?.input?.model).toEqual({ providerID: "openrouter", id: "router-pro-ultrafast", variant: "xhigh" })
  } finally { await h.close() }
})

test("effort particles actually move within the fill and every automatic animation finishes within five seconds", async () => {
  const h = await harness()
  try {
    await openModelSettings(h.page)
    const motion = await h.page.evaluate(`(async () => { const field=document.querySelector('.model-control__sparkles'), drift=field.getAnimations().find(animation=>animation.animationName==='composer-drift'); await drift.ready; drift.pause(); drift.currentTime=0; const before=getComputedStyle(field).transform; drift.currentTime=drift.effect.getTiming().duration/2; const moved=getComputedStyle(field).transform!==before; drift.play(); return { moved, bounded:field.getAnimations({subtree:true}).every(animation=>animation.effect.getComputedTiming().endTime<=5000), clipped:getComputedStyle(field.parentElement).overflow==='hidden' }; })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, moved: (decodeBoolean)(record["moved"]), bounded: (decodeBoolean)(record["bounded"]), clipped: (decodeBoolean)(record["clipped"]) } })
    expect(motion.moved).toBe(true)
    expect(motion.clipped).toBe(true)
    expect(motion.bounded).toBe(true)
  } finally { await h.close() }
})

test("effort slider, profile, and speed controls retain cancellation and keyboard focus, and stay static under reduced motion in both themes and layouts", async () => {
  for (const width of [320, 390, 768, 1440]) for (const theme of ["light", "dark"]) {
    const h = await harness({ providerID: "openrouter", id: "router-pro-500k-fast", variant: "high" }, undefined, undefined, [width, width < 768 ? 844 : 900])
    try {
      h.setCatalogModels([...models, ...speedModels])
      await h.page.evaluate(`window.modelReplayStore.loadCatalog({sessionID:'ses_a'}, {refresh:true}); document.documentElement.dataset.theme=${JSON.stringify(theme)}`)
      await wait(h.page, `window.modelReplayStore.state().catalogs['session:ses_a']?.models.some(item=>item.id==='router-pro-500k-fast')`)
      if (width < 480) {
        await h.page.evaluate(`document.querySelector('.composer__mobile-trigger').click()`)
        await wait(h.page, `document.querySelector('.composer__selection-sheet .model-control__trigger')?.disabled === false`)
      }
      await openModelSettings(h.page, width < 480 ? '.composer__selection-sheet .model-control__trigger' : undefined)
      expect(await h.page.evaluate(`[...document.querySelectorAll('.model-control__labels span')].map(node=>node.textContent)`)).toEqual(["Low", "Medium", "High", "Extra High"])
      expect(await h.page.evaluate(`document.querySelector('.model-control__switch strong').textContent`)).toBe("High")
      await h.page.evaluate(`document.querySelector('[role="slider"]').focus()`)
      await h.page.pressKey("End", "End", 35)
      expect(await h.page.evaluate(`document.querySelector('[role="slider"]').getAttribute('aria-valuetext')`)).toBe("Extra High")
      await h.page.pressKey("ArrowLeft", "ArrowLeft", 37)
      expect(await h.page.evaluate(`document.querySelector('[role="slider"]').getAttribute('aria-valuetext')`)).toBe("High")
      await h.page.evaluate(`(() => { const slider=document.querySelector('[role="slider"]'), rect=slider.getBoundingClientRect(); slider.setPointerCapture=()=>{}; slider.dispatchEvent(new PointerEvent('pointerdown',{bubbles:true,pointerId:8,clientX:rect.left,clientY:rect.top+12})); slider.dispatchEvent(new PointerEvent('pointermove',{bubbles:true,pointerId:8,clientX:rect.right,clientY:rect.top+12})); slider.dispatchEvent(new PointerEvent('pointercancel',{bubbles:true,pointerId:8})); })()`)
      expect(await h.page.evaluate(`document.querySelector('[role="slider"]').getAttribute('aria-valuetext')`)).toBe("High")
      if (width === 390 || width === 1440) await h.page.evaluate(`Promise.all(document.querySelector('.model-control__surface').getAnimations({subtree:true}).map(animation=>animation.finished.catch(()=>{})))`)
      else { await h.page.setReducedMotion(true); await h.page.evaluate(`new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve)))`) }
      const geometry = await h.page.evaluate(`(() => { const surface=document.querySelector('.model-control__surface'), rect=surface.getBoundingClientRect(), slider=surface.querySelector('[role="slider"]'), profile=surface.querySelector('[aria-label="Profile"]'); return { overflow:document.documentElement.scrollWidth>innerWidth || surface.scrollWidth>surface.clientWidth, contained:rect.left>=0 && rect.right<=innerWidth && rect.top>=0 && rect.bottom<=innerHeight, focus:document.activeElement===slider && getComputedStyle(slider.querySelector('.model-control__track')).outlineStyle==='solid', profileHeight:profile.getBoundingClientRect().height, sliderHeight:slider.getBoundingClientRect().height, activeMotion:surface.getAnimations({subtree:true}).filter(animation=>animation.playState==='running').length }; })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, overflow: (decodeBoolean)(record["overflow"]), contained: (decodeBoolean)(record["contained"]), focus: (decodeBoolean)(record["focus"]), profileHeight: (decodeNumber)(record["profileHeight"]), sliderHeight: (decodeNumber)(record["sliderHeight"]), activeMotion: (decodeNumber)(record["activeMotion"]) } })
      expect(geometry).toMatchObject({ overflow: false, contained: true, focus: true, activeMotion: 0 })
      expect(geometry.profileHeight).toBeGreaterThanOrEqual(44)
      expect(geometry.sliderHeight).toBeGreaterThanOrEqual(44)
      if ((width === 390 || width === 1440) && process.env.YCODING_WEB_CAPTURE_DIR) await Bun.write(`${process.env.YCODING_WEB_CAPTURE_DIR}/model-controls-${theme}-${width}.png`, Buffer.from(await h.page.screenshot(), "base64"))
      await h.page.setReducedMotion(true)
      await h.page.evaluate(`new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve)))`)
      await h.page.pressKey("Home", "Home", 36)
      expect(await h.page.evaluate(`document.querySelector('[role="slider"]').getAttribute('aria-valuetext')`)).toBe("Low")
      const staticTexture = await h.page.evaluate(`(async () => { const field=document.querySelector('.model-control__sparkles'), before=getComputedStyle(field).transform; await new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve))); return { before, after:getComputedStyle(field).transform, animations:field.getAnimations({subtree:true}).length }; })()`)
      expect(staticTexture).toEqual({ before: "none", after: "none", animations: 0 })
      await h.page.evaluate(`window.profileSurface=document.querySelector('.model-control__surface'); document.querySelector('[aria-label="Profile"]').click()`)
      expect(await h.page.evaluate(`window.profileSurface===document.querySelector('.model-control__surface') && document.querySelector('.model-control__sparkles')===null`)).toBe(true)
      await h.page.pressKey("End", "End", 35)
      expect(await h.page.evaluate(`document.activeElement.textContent`)).toContain("Research and development account")
      await h.page.pressKey("Enter", "Enter", 13, "\r")
      expect(await h.page.evaluate(`document.activeElement===document.querySelector('[aria-label="Profile"]')`)).toBe(true)
      expect(await h.page.evaluate(`document.querySelector('[aria-label="Profile"]').textContent`)).toBe("Profile · Research and development account")
      await h.page.evaluate(`document.querySelector('[aria-label="Profile"]').click()`)
      if ((width === 390 || width === 1440) && process.env.YCODING_WEB_CAPTURE_DIR) await Bun.write(`${process.env.YCODING_WEB_CAPTURE_DIR}/model-profiles-${theme}-${width}.png`, Buffer.from(await h.page.screenshot(), "base64"))
      await h.page.pressKey("Escape", "Escape", 27)
      await h.page.evaluate(`document.querySelector('[aria-label="Model speed"]').click()`)
      expect(await h.page.evaluate(`[...document.querySelectorAll('.model-control__choices [role="option"]')].map(node=>node.getAttribute('aria-label'))`)).toEqual(["Standard", "Fast"])
      await h.page.pressKey("Escape", "Escape", 27)
      expect(await h.page.evaluate(`document.activeElement===document.querySelector('[aria-label="Model speed"]')`)).toBe(true)
      await h.page.evaluate(`document.querySelector(${JSON.stringify(width < 768 ? '[aria-label="Close Model settings"]' : '[aria-label="Close model picker"]')}).click()`)
      await wait(h.page, `!document.querySelector('.model-control__surface')`)
      expect(await h.page.evaluate(`document.querySelector('.model-control__sparkles')===null`)).toBe(true)
      expect(h.relay.requests.some((request) => request.operation === "session.switchModel")).toBe(false)
    } finally { await h.close() }
  }
}, 60_000)

test("explicit fast-model effort choice survives confirmed next-send switch with exact offered ID", async () => {
  const h = await harness({ providerID: "openrouter", id: "router-pro-500k-fast" })
  try {
    h.setCatalogModels([...models, ...speedModels])
    await h.page.evaluate(`window.modelReplayStore.loadCatalog({sessionID:'ses_a'}, {refresh:true})`)
    await wait(h.page, `window.modelReplayStore.state().catalogs['session:ses_a']?.models.some(item=>item.id==='router-pro-500k-fast')`)
    await openModelSettings(h.page)
    await h.page.evaluate(`document.querySelector('[role="slider"]').focus()`)
    await h.page.pressKey("End", "End", 35)
    await h.page.evaluate(`document.querySelector('[aria-label="Close model picker"]').click()`)
    await send(h.page, "Keep exact wire ID")
    await waitForOperation(h.relay, "session.prompt")
    expect(h.relay.requests.find((request) => request.operation === "session.switchModel")?.input?.model).toEqual({ providerID: "openrouter", id: "router-pro-500k-fast", variant: "xhigh" })
  } finally { await h.close() }
})

test("profile selection precedes remote command admission with the same Model.Ref", async () => {
  const h = await harness({ providerID: "openai", id: "model-a" })
  try {
    await openModelSettings(h.page)
    await h.page.evaluate(`document.querySelector('[aria-label="Profile"]').click()`)
    await h.page.evaluate(`[...document.querySelectorAll('[role="option"]')].find(option=>option.textContent.includes('profileB')).click()`)
    await send(h.page, "/plan review")
    await waitForOperation(h.relay, "session.command")
    expect(h.relay.requests.slice(-2).map((request) => request.operation)).toEqual(["session.switchModel", "session.command"])
    expect(h.relay.requests.at(-2)?.input?.model).toEqual({ providerID: "openai", id: "model-a", profile: "profileB" })
    expect(h.relay.requests.at(-1)?.input).toMatchObject({ command: "plan", arguments: "review" })
  } finally { await h.close() }
})

test("a speed without the selected profile is unavailable until an explicit eligible profile selection", async () => {
  const h = await harness({ providerID: "openai", id: "model-a", variant: "high", profile: "profileA" })
  try {
    h.setCatalogModels(models.map((item) => item.id === "model-a"
      ? { ...item, profiles: [{ name: "profileA", active: true, variants: ["high"] }] }
      : item.id === "model-a-fast" ? { ...item, profiles: [{ name: "profileB", active: false, variants: ["low"] }] } : item))
    await h.page.evaluate(`window.modelReplayStore.loadCatalog({sessionID:'ses_a'}, {refresh:true})`)
    await wait(h.page, `window.modelReplayStore.state().catalogs['session:ses_a']?.models.find(item=>item.id==='model-a-fast')?.profiles?.[0]?.name === 'profileB'`)
    await openModelSettings(h.page)
    await h.page.evaluate(`document.querySelector('[aria-label="Model speed"]').click()`)
    expect(await h.page.evaluate(`document.querySelector('.model-control__choices [role="option"][aria-label="Fast"]').disabled`)).toBe(true)
    await h.page.pressKey("Escape", "Escape", 27)
    expect(await h.page.evaluate(`document.querySelector('.model-control__trigger').textContent`)).toContain("profileA")
    expect(h.relay.requests.filter((request) => request.operation === "session.switchModel" || request.operation === "session.prompt")).toHaveLength(0)
    await h.page.evaluate(`document.querySelector('[aria-label="Profile"]').click(); [...document.querySelectorAll('[role="option"]')].find(option=>option.textContent.includes('Use provider default')).click()`)
    await h.page.evaluate(`document.querySelector('[aria-label="Model speed"]').click(); document.querySelector('.model-control__choices [role="option"][aria-label="Fast"]').click()`)
    expect(await h.page.evaluate(`document.querySelector('.composer__model-warning') === null`)).toBe(true)
    await send(h.page, "Use provider default explicitly")
    await waitForOperation(h.relay, "session.prompt")
    expect(h.relay.requests.find((request) => request.operation === "session.switchModel")?.input?.model).toEqual({ providerID: "openai", id: "model-a-fast", variant: "high" })
  } finally { await h.close() }
})

test("an unavailable saved profile remains truthful and sends nothing until explicit eligible recovery", async () => {
  const h = await harness({ providerID: "openai", id: "model-a", profile: "Removed profile", variant: "high" })
  try {
    await openModelSettings(h.page)
    expect(await h.page.evaluate(`document.querySelector('[aria-label="Profile"]').textContent`)).toBe("Profile · Unavailable: Removed profile")
    expect(await h.page.evaluate(`document.querySelector('[role="slider"]')===null`)).toBe(true)
    await send(h.page, "Keep this draft")
    expect(await h.page.evaluate(`document.querySelector('textarea').value`)).toBe("Keep this draft")
    expect(h.relay.requests.some((request) => request.operation === "session.switchModel" || request.operation === "session.prompt")).toBe(false)
    await h.page.evaluate(`document.querySelector('[aria-label="Profile"]').click(); [...document.querySelectorAll('[role="option"]')].find(option=>option.textContent.startsWith('profileA')).click()`)
    await send(h.page, "Choose profile explicitly")
    await waitForOperation(h.relay, "session.prompt")
    expect(h.relay.requests.find((request) => request.operation === "session.switchModel")?.input?.model).toEqual({ providerID: "openai", id: "model-a", profile: "profileA", variant: "high" })
  } finally { await h.close() }
})

test("profile variants, effort choices, and remembered values stay profile-specific", async () => {
  const h = await harness({ providerID: "openai", id: "model-a" })
  try {
    h.setCatalogModels([...models, { providerID: "anthropic", providerName: "Anthropic", id: "claude-profiles", name: "Profile variants", variants: ["low", "high"], profiles: [{ name: "Work", active: true, variants: ["high"] }, { name: "Personal", active: false, variants: ["low"] }] }])
    await h.page.evaluate(`window.modelReplayStore.loadCatalog({sessionID:'ses_a'}, {refresh:true})`)
    await wait(h.page, `window.modelReplayStore.state().catalogs['session:ses_a']?.models.some(item=>item.id==='claude-profiles')`)
    await choose(h.page, "Profile variants")
    await openModelSettings(h.page)
    await h.page.evaluate(`document.querySelector('[aria-label="Profile"]').click()`)
    await h.page.evaluate(`[...document.querySelectorAll('[role="option"]')].find(option=>option.textContent.includes('Work')).click()`)
    expect(await h.page.evaluate(`[...document.querySelectorAll('.model-control__labels span')].map(node=>node.textContent)`)).toEqual(["High"])
    await h.page.evaluate(`document.querySelector('[role="slider"]').focus()`)
    await h.page.pressKey("End", "End", 35)
    expect(await h.page.evaluate(`document.querySelector('[role="slider"]').getAttribute('aria-valuetext')`)).toBe("High")
    await h.page.evaluate(`document.querySelector('[aria-label="Profile"]').click()`)
    await h.page.evaluate(`[...document.querySelectorAll('[role="option"]')].find(option=>option.textContent.includes('Personal')).click()`)
    expect(await h.page.evaluate(`[...document.querySelectorAll('.model-control__labels span')].map(node=>node.textContent)`)).toEqual(["Low"])
    expect(await h.page.evaluate(`document.querySelector('[role="slider"]').getAttribute('aria-valuetext')`)).toBe("No effort override")
    await h.page.evaluate(`document.querySelector('[role="slider"]').focus()`)
    await h.page.pressKey("Home", "Home", 35)
    expect(await h.page.evaluate(`document.querySelector('[role="slider"]').getAttribute('aria-valuetext')`)).toBe("Low")
    await h.page.evaluate(`document.querySelector('[aria-label="Profile"]').click()`)
    await h.page.evaluate(`[...document.querySelectorAll('[role="option"]')].find(option=>option.textContent.includes('Work')).click()`)
    expect(await h.page.evaluate(`[...document.querySelectorAll('.model-control__labels span')].map(node=>node.textContent)`)).toEqual(["High"])
    expect(await h.page.evaluate(`document.querySelector('[role="slider"]').getAttribute('aria-valuetext')`)).toBe("High")
    await send(h.page, "Use remembered Work effort")
    await waitForOperation(h.relay, "session.prompt")
    expect(h.relay.requests.find((request) => request.operation === "session.switchModel")?.input?.model).toEqual({ providerID: "anthropic", id: "claude-profiles", variant: "high", profile: "Work" })
  } finally { await h.close() }
})

test("reselecting the current named profile forces one confirmed rebind before prompt admission", async () => {
  const h = await harness({ providerID: "openai", id: "model-a", profile: "profileA" })
  try {
    await openModelSettings(h.page)
    await h.page.evaluate(`document.querySelector('[aria-label="Profile"]').click()`)
    await h.page.evaluate(`[...document.querySelectorAll('[role="option"]')].find(option=>option.textContent.includes('profileA')).click()`)
    await send(h.page, "Rebind this profile")
    await waitForOperation(h.relay, "session.prompt")
    expect(h.relay.requests.slice(-2).map((request) => request.operation)).toEqual(["session.switchModel", "session.prompt"])
    expect(h.relay.requests.at(-2)?.input?.model).toEqual({ providerID: "openai", id: "model-a", profile: "profileA" })
  } finally { await h.close() }

  const refused = await harness({ providerID: "openai", id: "model-a", profile: "profileA" })
  try {
    refused.refuse()
    await openModelSettings(refused.page)
    await refused.page.evaluate(`document.querySelector('[aria-label="Profile"]').click()`)
    await refused.page.evaluate(`[...document.querySelectorAll('[role="option"]')].find(option=>option.textContent.includes('profileA')).click()`)
    await send(refused.page, "Do not bypass a failed rebind")
    await wait(refused.page, `window.modelReplayStore.state().mutations.some(item=>item.state==='failed')`)
    expect(refused.relay.requests.filter((request) => request.operation === "session.switchModel")).toHaveLength(1)
    expect(refused.relay.requests.filter((request) => request.operation === "session.prompt")).toHaveLength(0)
  } finally { await refused.close() }
})

test("a confirmed same-profile rebind is not repeated when retrying a rejected prompt admission through the Retry control", async () => {
  const h = await harness({ providerID: "openai", id: "model-a", profile: "profileA" })
  try {
    h.rejectNextPrompt("forbidden", "Prompt admission was rejected")
    await openModelSettings(h.page)
    await h.page.evaluate(`document.querySelector('[aria-label="Profile"]').click()`)
    await h.page.evaluate(`[...document.querySelectorAll('[role="option"]')].find(option=>option.textContent.includes('profileA')).click()`)
    await send(h.page, "Retry admission only")
    await wait(h.page, `document.querySelector('.composer__held-switch .field__hint')?.textContent?.includes('Prompt admission was rejected') === true`)
    await Bun.sleep(350)
    const initialSwitches = h.relay.requests.filter((request) => request.operation === "session.switchModel")
    const initialPrompts = h.relay.requests.filter((request) => request.operation === "session.prompt")
    expect(initialSwitches).toHaveLength(1)
    expect(initialSwitches[0]?.input?.model).toEqual({ providerID: "openai", id: "model-a", profile: "profileA" })
    expect(initialPrompts).toHaveLength(1)
    const promptID = initialPrompts[0]?.input?.id
    expect(typeof promptID).toBe("string")
    expect(initialPrompts[0]?.input).toMatchObject({ id: promptID, text: "Retry admission only", delivery: "steer" })
    expect(h.admitted).toEqual([])
    expect(await h.page.evaluate(`({ hint: document.querySelector('.composer__held-switch .field__hint')?.textContent, preview: document.querySelector('.composer__held-switch .composer__held-preview')?.textContent, buttons: [...document.querySelectorAll('.composer__held-switch button')].map(button => button.textContent?.trim()), toasts: document.querySelectorAll('.mutation-toast').length })`)).toEqual({
      hint: "Prompt not sent. Prompt admission was rejected",
      preview: "Retry admission only",
      buttons: ["Retry prompt", "Discard unsent Prompt"],
      toasts: 0,
    })
    expect(await h.page.evaluate(`window.modelReplayStore.state().mutations.map(item => ({ id: item.id, kind: item.kind, state: item.state, phase: item.phase, detail: item.detail }))`)).toEqual([
      { id: promptID, kind: "prompt", state: "failed", phase: "admitting", detail: "Prompt admission was rejected" },
    ])
    await h.page.evaluate(`(() => { const field=document.querySelector('.mini-composer__mount textarea'); field.value='Keep newer draft during retry'; field.dispatchEvent(new Event('input',{bubbles:true})); })()`)
    await h.page.evaluate(`[...document.querySelectorAll('.composer__held-switch button')].find(button => button.textContent?.trim() === 'Retry prompt').click()`)
    await wait(h.page, `document.querySelector('.composer__held-switch') === null && window.modelReplayStore.state().mutations.length === 0`)
    const switches = h.relay.requests.filter((request) => request.operation === "session.switchModel")
    const prompts = h.relay.requests.filter((request) => request.operation === "session.prompt")
    expect(switches).toHaveLength(1)
    expect(switches[0]?.input?.model).toEqual({ providerID: "openai", id: "model-a", profile: "profileA" })
    expect(prompts).toHaveLength(2)
    expect(prompts.map((request) => request.input)).toEqual([
      { id: promptID, text: "Retry admission only", delivery: "steer" },
      { id: promptID, text: "Retry admission only", delivery: "steer" },
    ])
    expect(h.admitted).toEqual([{ id: promptID, text: "Retry admission only", delivery: "steer", model: { providerID: "openai", id: "model-a", profile: "profileA" } }])
    expect(h.current()).toEqual({ providerID: "openai", id: "model-a", profile: "profileA" })
    expect(await h.page.evaluate(`({ model: window.modelReplayStore.state().selectedSessionInfo.model, draft: document.querySelector('.mini-composer__mount textarea').value, admitted: window.modelReplayStore.state().view.messages.filter(item => item.id === ${JSON.stringify(promptID)}).map(item => ({ id: item.id, text: item.text, delivery: item.delivery })), held: document.querySelector('.composer__held-switch') !== null })`)).toEqual({
      model: { providerID: "openai", id: "model-a", profile: "profileA" },
      draft: "Keep newer draft during retry",
      admitted: [{ id: promptID, text: "Retry admission only", delivery: "steer" }],
      held: false,
    })
  } finally { await h.close() }
})

test("clicking Retry fails closed without wrong-profile replay if another client changes the model after the confirmed rebind", async () => {
  const h = await harness({ providerID: "openai", id: "model-a", profile: "profileA" })
  try {
    h.rejectNextPrompt("forbidden", "Prompt admission was rejected")
    await openModelSettings(h.page)
    await h.page.evaluate(`document.querySelector('[aria-label="Profile"]').click()`)
    await h.page.evaluate(`[...document.querySelectorAll('[role="option"]')].find(option=>option.textContent.includes('profileA')).click()`)
    await send(h.page, "Do not retry under a different profile")
    await wait(h.page, `document.querySelector('.composer__held-switch .field__hint')?.textContent?.includes('Prompt admission was rejected') === true`)
    await Bun.sleep(350)
    const firstPrompts = h.relay.requests.filter((request) => request.operation === "session.prompt")
    expect(h.relay.requests.filter((request) => request.operation === "session.switchModel")).toHaveLength(1)
    expect(firstPrompts).toHaveLength(1)
    const promptID = firstPrompts[0]?.input?.id
    expect(firstPrompts[0]?.input).toEqual({ id: promptID, text: "Do not retry under a different profile", delivery: "steer" })
    await h.page.evaluate(`(() => { const field=document.querySelector('.mini-composer__mount textarea'); field.value='Keep draft on fail-closed retry'; field.dispatchEvent(new Event('input',{bubbles:true})); })()`)
    h.external({ providerID: "openai", id: "model-a", profile: "profileB" })
    await wait(h.page, `window.modelReplayStore.state().selectedSessionInfo.model.profile === 'profileB' && document.querySelector('.model-control__trigger')?.textContent?.includes('profileB') === true`)
    await h.page.evaluate(`[...document.querySelectorAll('.composer__held-switch button')].find(button => button.textContent?.trim() === 'Retry prompt').click()`)
    await wait(h.page, `document.querySelector('.composer__held-switch .field__hint')?.textContent?.includes('Another client changed the Session model') === true`)
    await h.page.evaluate(`[...document.querySelectorAll('.composer__held-switch button')].find(button => button.textContent?.trim() === 'Retry model switch and send').click()`)
    await Bun.sleep(250)
    expect(h.relay.requests.filter((request) => request.operation === "session.switchModel").map((request) => request.input?.model)).toEqual([
      { providerID: "openai", id: "model-a", profile: "profileA" },
    ])
    expect(h.relay.requests.filter((request) => request.operation === "session.prompt").map((request) => request.input)).toEqual([
      { id: promptID, text: "Do not retry under a different profile", delivery: "steer" },
    ])
    expect(h.admitted).toEqual([])
    expect(h.current()).toEqual({ providerID: "openai", id: "model-a", profile: "profileB" })
    expect(await h.page.evaluate(`({ hint: document.querySelector('.composer__held-switch .field__hint')?.textContent, preview: document.querySelector('.composer__held-switch .composer__held-preview')?.textContent, retryLabel: [...document.querySelectorAll('.composer__held-switch button')][0]?.textContent?.trim(), trigger: document.querySelector('.model-control__trigger')?.textContent, draft: document.querySelector('.mini-composer__mount textarea').value, model: window.modelReplayStore.state().selectedSessionInfo.model, mutations: window.modelReplayStore.state().mutations.map(item => ({ id: item.id, state: item.state, phase: item.phase })) })`)).toEqual({
      hint: "Prompt not sent. Model switch refused. Another client changed the Session model before this input was admitted.",
      preview: "Do not retry under a different profile",
      retryLabel: "Retry model switch and send",
      trigger: expect.stringContaining("profileB"),
      draft: "Keep draft on fail-closed retry",
      model: { providerID: "openai", id: "model-a", profile: "profileB" },
      mutations: [{ id: promptID, state: "failed", phase: "preparing" }],
    })
  } finally { await h.close() }
})

test("automatic transient retry recovers a confirmed same-profile rebind without manual Retry and fails closed on external drift", async () => {
  const recovered = await harness({ providerID: "openai", id: "model-a", profile: "profileA" })
  try {
    recovered.rejectNextPromptTransient("Temporary admission outage")
    await openModelSettings(recovered.page)
    await recovered.page.evaluate(`document.querySelector('[aria-label="Profile"]').click()`)
    await recovered.page.evaluate(`[...document.querySelectorAll('[role="option"]')].find(option=>option.textContent.includes('profileA')).click()`)
    await send(recovered.page, "Transient retry admission")
    await waitForOperation(recovered.relay, "session.prompt")
    await recovered.page.evaluate(`(() => { const field=document.querySelector('.mini-composer__mount textarea'); field.value='Draft during transient retry'; field.dispatchEvent(new Event('input',{bubbles:true})); })()`)
    expect(await recovered.page.evaluate(`({ held: document.querySelector('.composer__held-switch') !== null, toasts: document.querySelectorAll('.mutation-toast').length })`)).toEqual({ held: false, toasts: 0 })
    await wait(recovered.page, `window.modelReplayStore.state().mutations.length === 0`)
    const switches = recovered.relay.requests.filter((request) => request.operation === "session.switchModel")
    const prompts = recovered.relay.requests.filter((request) => request.operation === "session.prompt")
    const promptID = prompts[0]?.input?.id
    expect(switches).toHaveLength(1)
    expect(switches[0]?.input?.model).toEqual({ providerID: "openai", id: "model-a", profile: "profileA" })
    expect(prompts).toHaveLength(2)
    expect(prompts.map((request) => request.input)).toEqual([
      { id: promptID, text: "Transient retry admission", delivery: "steer" },
      { id: promptID, text: "Transient retry admission", delivery: "steer" },
    ])
    expect(recovered.admitted).toEqual([{ id: promptID, text: "Transient retry admission", delivery: "steer", model: { providerID: "openai", id: "model-a", profile: "profileA" } }])
    expect(await recovered.page.evaluate(`({ draft: document.querySelector('.mini-composer__mount textarea').value, model: window.modelReplayStore.state().selectedSessionInfo.model, held: document.querySelector('.composer__held-switch') !== null })`)).toEqual({
      draft: "Draft during transient retry",
      model: { providerID: "openai", id: "model-a", profile: "profileA" },
      held: false,
    })
  } finally { await recovered.close() }

  const drifted = await harness({ providerID: "openai", id: "model-a", profile: "profileA" })
  try {
    drifted.rejectNextPromptTransient("Temporary admission outage")
    await openModelSettings(drifted.page)
    await drifted.page.evaluate(`document.querySelector('[aria-label="Profile"]').click()`)
    await drifted.page.evaluate(`[...document.querySelectorAll('[role="option"]')].find(option=>option.textContent.includes('profileA')).click()`)
    await send(drifted.page, "Stop transient retry on drift")
    await waitForOperation(drifted.relay, "session.prompt")
    await drifted.page.evaluate(`(() => { const field=document.querySelector('.mini-composer__mount textarea'); field.value='Draft during transient drift'; field.dispatchEvent(new Event('input',{bubbles:true})); })()`)
    drifted.external({ providerID: "openai", id: "model-a", profile: "profileB" })
    await wait(drifted.page, `document.querySelector('.composer__held-switch .field__hint')?.textContent?.includes('Another client changed the Session model') === true`)
    await Bun.sleep(350)
    const prompts = drifted.relay.requests.filter((request) => request.operation === "session.prompt")
    const promptID = prompts[0]?.input?.id
    expect(drifted.relay.requests.filter((request) => request.operation === "session.switchModel").map((request) => request.input?.model)).toEqual([
      { providerID: "openai", id: "model-a", profile: "profileA" },
    ])
    expect(prompts.map((request) => request.input)).toEqual([
      { id: promptID, text: "Stop transient retry on drift", delivery: "steer" },
    ])
    expect(drifted.admitted).toEqual([])
    expect(drifted.current()).toEqual({ providerID: "openai", id: "model-a", profile: "profileB" })
    expect(await drifted.page.evaluate(`({ draft: document.querySelector('.mini-composer__mount textarea').value, model: window.modelReplayStore.state().selectedSessionInfo.model, mutations: window.modelReplayStore.state().mutations.map(item => ({ id: item.id, state: item.state, phase: item.phase })) })`)).toEqual({
      draft: "Draft during transient drift",
      model: { providerID: "openai", id: "model-a", profile: "profileB" },
      mutations: [{ id: promptID, state: "failed", phase: "preparing" }],
    })
  } finally { await drifted.close() }
})

test("a refreshed equal Session Model.Ref cannot clear an unsubmitted profile rebind", async () => {
  const h = await harness({ providerID: "openai", id: "model-a", profile: "profileA" })
  try {
    await openModelSettings(h.page)
    await h.page.evaluate(`document.querySelector('[aria-label="Profile"]').click()`)
    await h.page.evaluate(`[...document.querySelectorAll('[role="option"]')].find(option=>option.textContent.includes('profileA')).click()`)
    const updatedAt = await h.page.evaluate(`window.modelReplayStore.state().selectedSessionInfo.updatedAt`, decodeNumber)
    h.refreshSessionInfo()
    await wait(h.page, `window.modelReplayStore.state().selectedSessionInfo.updatedAt > ${updatedAt}`)
    expect(await h.page.evaluate(`document.querySelector('.model-control__trigger').classList.contains('mini-picker__trigger--pending')`)).toBe(true)
    await send(h.page, "Keep pending rebind")
    await waitForOperation(h.relay, "session.prompt")
    expect(h.relay.requests.filter((request) => request.operation === "session.switchModel")).toHaveLength(1)
    expect(h.relay.requests.find((request) => request.operation === "session.switchModel")?.input?.model).toEqual({ providerID: "openai", id: "model-a", profile: "profileA" })
  } finally { await h.close() }
})

test("two Sessions retain independent profile picks and drafts across composer selection", async () => {
  const current = new Map<string, ModelRefView>([
    ["ses_a", { providerID: "openai", id: "model-a" }],
    ["ses_b", { providerID: "openai", id: "model-a" }],
  ])
  const session = (id: string) => ({ id, title: id, agent: "god", model: current.get(id), time: { created: 1, updated: 2 } })
  const relay = await startRelayDouble({
    advertisedSessions: ["ses_a", "ses_b"],
    snapshot: (id) => ({ sourceEpoch: "epoch_1", session: session(id), messages: [], watermark: { type: "log.synced", aggregateID: id, seq: 0 } }),
    handler: (request) => {
      if (request.operation === "catalog.get") return { ok: true, value: { defaultModel: { providerID: "openai", id: "model-a" }, agents: [{ id: "god", name: "God", mode: "primary", hidden: false }], models, commands: [], skills: [], references: [], resources: [] } }
      if (request.operation === "session.list") return { ok: true, value: { data: [...current.keys()].map(session), cursor: {} } }
      if (request.operation === "session.get") return { ok: true, value: { data: session(request.sessionID!) } }
      if (request.operation === "session.switchModel") {
        current.set(request.sessionID!, readModelRef(request.input?.model)!)
        relay.pushEvent(request.sessionID!, { type: "session.model.selected", data: { sessionID: request.sessionID, model: current.get(request.sessionID!) } })
        return { ok: true, value: { data: session(request.sessionID!) } }
      }
      return "default"
    },
  })
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/model-replay-fixture.html?relay=${encodeURIComponent(relay.wsURL("dev_1"))}`)
    await wait(page, `window.modelReplayStore?.state().transport.kind === 'open' && window.modelReplayStore.state().sessions.length === 2`)
    await page.evaluate(`window.modelReplayStore.selectSession('ses_a')`)
    await wait(page, `window.modelReplayStore.state().activeSessionID === 'ses_a' && document.querySelector('.model-control__trigger')?.disabled === false`)
    await openModelSettings(page)
    await page.evaluate(`document.querySelector('[aria-label="Profile"]').click(); [...document.querySelectorAll('[role="option"]')].find(option=>option.textContent.includes('profileA')).click()`)
    await page.evaluate(`(() => { const field=document.querySelector('textarea'); field.value='draft A'; field.dispatchEvent(new Event('input',{bubbles:true})); })()`)
    await page.evaluate(`window.modelReplayStore.selectSession('ses_b')`)
    await wait(page, `window.modelReplayStore.state().activeSessionID === 'ses_b' && document.querySelector('textarea')?.value === '' && document.querySelector('.model-control__trigger')?.disabled === false`)
    await openModelSettings(page)
    await page.evaluate(`document.querySelector('[aria-label="Profile"]').click(); [...document.querySelectorAll('[role="option"]')].find(option=>option.textContent.includes('profileB')).click()`)
    await page.evaluate(`(() => { const field=document.querySelector('textarea'); field.value='draft B'; field.dispatchEvent(new Event('input',{bubbles:true})); })()`)
    await page.evaluate(`window.modelReplayStore.selectSession('ses_a')`)
    await wait(page, `window.modelReplayStore.state().activeSessionID === 'ses_a' && document.querySelector('textarea')?.value === 'draft A'`)
    expect(await page.evaluate(`document.querySelector('.model-control__trigger').textContent`)).toContain("profileA")
    await send(page, "draft A")
    await waitForOperation(relay, "session.prompt")
    await page.evaluate(`window.modelReplayStore.selectSession('ses_b')`)
    await wait(page, `window.modelReplayStore.state().activeSessionID === 'ses_b' && document.querySelector('textarea')?.value === 'draft B'`)
    expect(await page.evaluate(`document.querySelector('.model-control__trigger').textContent`)).toContain("profileB")
    await send(page, "draft B")
    for (let attempt = 0; attempt < 100 && relay.requests.filter((request) => request.operation === "session.prompt").length < 2; attempt++) await Bun.sleep(30)
    expect(relay.requests.filter((request) => request.operation === "session.switchModel").map((request) => [request.sessionID, request.input?.model])).toEqual([
      ["ses_a", { providerID: "openai", id: "model-a", profile: "profileA" }],
      ["ses_b", { providerID: "openai", id: "model-a", profile: "profileB" }],
    ])
    expect(relay.requests.filter((request) => request.operation === "session.prompt").map((request) => request.sessionID)).toEqual(["ses_a", "ses_b"])
  } finally { await page.close(); await relay.stop() }
})

test("each model restores its own valid effort instead of another model's effort or its default", async () => {
  const h = await harness()
  try {
    await choose(h.page, "Model B")
    expect(await h.page.evaluate(`document.querySelector('.model-control__effort')?.textContent ?? null`)).toBe(null)
    await choose(h.page, "Model A")
    expect(await h.page.evaluate(`document.querySelector('.model-control__effort').textContent`)).toBe("Max")
    await choose(h.page, "Model B")
    await effort(h.page, "high")
    expect(await h.page.evaluate(`document.querySelector('.model-control__effort').textContent`)).toBe("High")
    await choose(h.page, "Model A")
    expect(await h.page.evaluate(`document.querySelector('.model-control__effort').textContent`)).toBe("Max")
    await effort(h.page, "Model settings")
    await choose(h.page, "Model B")
    await choose(h.page, "Model A")
    expect(await h.page.evaluate(`document.querySelector('.model-control__effort')?.textContent ?? null`)).toBe(null)
    expect(h.relay.requests.filter((request) => request.operation === "session.switchModel")).toHaveLength(0)
  } finally { await h.close() }
})

test("invalid incoming effort blocks ordinary sends until an explicit clear intent without rewriting the Session on read", async () => {
  const h = await harness({ providerID: "openai", id: "model-b", variant: "max" })
  try {
    expect(await h.page.evaluate(`document.querySelector('.model-control__effort').textContent`)).toContain("Unavailable")
    expect(await h.page.evaluate(`document.querySelector('.composer__model-warning').textContent`)).toContain("max")
    await openModelSettings(h.page)
    expect(await h.page.evaluate(`({hero:document.querySelector('.model-control__switch strong').textContent,slider:document.querySelector('[role="slider"]')!==null})`)).toEqual({ hero: "Unavailable: max", slider: false })
    expect(h.current()?.variant).toBe("max")
    expect(await h.page.evaluate(`window.modelReplayStore.state().selectedSessionInfo.model.variant`)).toBe("max")
    expect(h.relay.requests.filter((request) => request.operation === "session.switchModel")).toHaveLength(0)
    await h.page.evaluate(`document.querySelector('[aria-label="Close model picker"]').click()`)
    await send(h.page, "Retain invalid draft")
    expect(await h.page.evaluate(`document.querySelector('textarea').value`)).toBe("Retain invalid draft")
    expect(h.relay.requests.filter((request) => request.operation === "session.prompt" || request.operation === "session.switchModel")).toHaveLength(0)
    await effort(h.page, "Model settings")
    await send(h.page, "Use model settings")
    await wait(h.page, `window.modelReplayStore.state().mutations.every(mutation=>mutation.state!=='sending') && document.querySelector('textarea').value === ''`)
    expect(h.relay.requests.find((request) => request.operation === "session.switchModel")?.input?.model).toEqual({ providerID: "openai", id: "model-b" })
  } finally { await h.close() }
})

test("a confirmed local choice releases its override, an external model owns later sends, and a failed switch retains the receipt", async () => {
  const h = await harness()
  try {
    await choose(h.page, "Model B")
    await effort(h.page, "high")
    const beforeRead = await h.page.evaluate(`window.modelReplayStore.state().view.updatedAt ?? 0`, decodeNumber)
    h.external({ providerID: "openai", id: "model-a", variant: "max" })
    await wait(h.page, `window.modelReplayStore.state().view.updatedAt > ${beforeRead}`)
    expect(await h.page.evaluate(`document.querySelector('.model-control__name').textContent`)).toBe("OpenAI/Model B")
    await send(h.page, "Confirm B")
    await wait(h.page, `window.modelReplayStore.state().selectedSessionInfo?.model?.id === 'model-b' && document.querySelector('textarea').value === ''`)
    h.external({ providerID: "openai", id: "model-c", variant: "medium" })
    await wait(h.page, `window.modelReplayStore.state().selectedSessionInfo?.model?.id === 'model-c'`)
    expect(await h.page.evaluate(`document.querySelector('.model-control__name').textContent`)).toBe("OpenAI/Model C")
    await send(h.page, "Follow C")
    await wait(h.page, `document.querySelector('textarea').value === ''`)
    expect(h.relay.requests.filter((request) => request.operation === "session.switchModel")).toHaveLength(1)
    expect(h.current()).toEqual({ providerID: "openai", id: "model-c", variant: "medium" })
    expect(h.relay.requests.filter((request) => request.operation === "session.prompt").at(-1)?.input?.model).toBeUndefined()
    h.refuse()
    await choose(h.page, "Model A")
    await send(h.page, "Retain on refusal")
    await wait(h.page, `window.modelReplayStore.state().mutations.some(mutation=>mutation.kind==='prompt' && mutation.state==='failed' && mutation.detail==='Model switch refused. Switch refused')`)
    expect(h.relay.requests.filter((request) => request.operation === "session.prompt")).toHaveLength(2)
    expect(await h.page.evaluate(`window.modelReplayStore.state().mutations.find(mutation=>mutation.state==='failed')?.input.text`)).toBe("Retain on refusal")
  } finally { await h.close() }
})

test("a no-effort model needs explicit clear intent for obsolete effort and a fast counterpart uses omission when it cannot retain effort", async () => {
  const plain = await harness({ providerID: "openai", id: "model-plain", variant: "max" })
  try {
    expect(await plain.page.evaluate(`document.querySelector('.model-control__effort') === null`)).toBe(true)
    expect(await plain.page.evaluate(`document.querySelector('.composer__model-warning').textContent`)).toContain("max")
    await effort(plain.page, "Model settings")
    await send(plain.page, "Use plain model")
    await wait(plain.page, `document.querySelector('textarea').value === ''`)
    expect(plain.relay.requests.find((request) => request.operation === "session.switchModel")?.input?.model).toEqual({ providerID: "openai", id: "model-plain" })
  } finally { await plain.close() }
  const fast = await harness()
  try {
    await openModelSettings(fast.page)
    await fast.page.evaluate(`document.querySelector('[aria-label="Model speed"]').click(); document.querySelector('.model-control__choices [role="option"][aria-label="Fast"]').click(); document.querySelector('[aria-label="Close model picker"]').click()`)
    await send(fast.page, "Use fast model")
    await wait(fast.page, `document.querySelector('textarea').value === ''`)
    expect(fast.relay.requests.find((request) => request.operation === "session.switchModel")?.input?.model).toEqual({ providerID: "openai", id: "model-a-fast" })
  } finally { await fast.close() }
})

test("an omitted effort stays unselected with authoritative diagnostics and no inferred effort or extra model switch", async () => {
  const h = await harness({ providerID: "openai", id: "model-a" })
  try {
    const sample = { model: h.current(), tokens: 12, durationNs: 2_000_000_000, tokensPerSecond: 6 }
    h.relay.pushEvent("ses_a", { type: "session.diagnostics.updated", data: { sessionID: "ses_a", diagnostics: { model: h.current(), context: { total: 800, limit: 2_000, remaining: 1_200, percent: 40 }, tokens: { uncachedInput: 800, output: 0, reasoning: 0, cacheRead: 0, cacheWrite: 0 }, cache: { mechanism: "none", eligible: 800, readReported: false, writeReported: false }, generationSpeed: { latest: sample, recent: [sample] } } } })
    await wait(h.page, `window.modelReplayStore.state().view.contextWindow?.used === 800`)
    expect(await h.page.evaluate(`document.querySelector('.model-control__effort')?.textContent ?? null`)).toBe(null)
    expect(await h.page.evaluate(`document.querySelector('.composer__speed')?.textContent ?? ''`)).toContain("6 tok/s")
    expect(await h.page.evaluate(`document.querySelector('.composer__context-trigger') !== null`)).toBe(true)
    await send(h.page, "Keep the actual model")
    await wait(h.page, `document.querySelector('textarea').value === ''`)
    expect(h.relay.requests.filter((request) => request.operation === "session.switchModel")).toHaveLength(0)
    expect(h.relay.requests.find((request) => request.operation === "session.prompt")?.input?.model).toBeUndefined()
  } finally { await h.close() }
})

test("an existing Session without a model uses the catalog default identity, not the stored new-session preference", async () => {
  const preferred = { providerID: "openai", id: "model-b", variant: "high" }
  const configuredDefault = { providerID: "openai", id: "model-a", variant: "high", profile: "profileA" }
  const h = await harness(null, preferred, configuredDefault)
  try {
    expect(await h.page.evaluate(`[...document.querySelectorAll('.model-control__auto, .model-control__name')].map(node => node.textContent).join(' ')`)).toBe("Auto · Model A")
    expect(await h.page.evaluate(`document.querySelector('.model-control__effort')`)).toBeNull()
    expect(await h.page.evaluate(`JSON.parse(localStorage.getItem('ycoding.remote.preferred-model'))`)).toEqual(preferred)
    await openModelSettings(h.page)
    expect(await h.page.evaluate(`document.querySelector('.model-control__switch strong').textContent`)).toBe("High")
    await h.page.evaluate(`document.querySelector('[aria-label="Profile"]').click()`)
    await h.page.evaluate(`[...document.querySelectorAll('[role="option"]')].find(option=>option.textContent.includes('profileA')).click()`)
    expect(await h.page.evaluate(`window.modelReplayStore.state().selectedSessionInfo.model`)).toBeUndefined()
    await send(h.page, "Use the configured default")
    await wait(h.page, `document.querySelector('textarea').value === ''`)
    expect(h.relay.requests.find((request) => request.operation === "session.switchModel")?.input?.model).toEqual(configuredDefault)
    expect(h.relay.requests.find((request) => request.operation === "session.prompt")?.input?.model).toBeUndefined()
    expect(h.current()).toEqual(configuredDefault)
    expect(await h.page.evaluate(`JSON.parse(localStorage.getItem('ycoding.remote.preferred-model'))`)).toEqual(configuredDefault)
    await h.page.evaluate(`window.modelReplayShowWorkspace()`)
    await wait(h.page, `document.querySelector('.model-control__trigger')?.disabled === false`)
    expect(await h.page.evaluate(`document.querySelector('.model-control__name').textContent`)).toBe("OpenAI/Model A")
    expect(await h.page.evaluate(`document.querySelector('.model-control__effort').textContent`)).toBe("profileA")
  } finally { await h.close() }
})

test("named profile choices replace the body inside the same content-sized model panel on phones", async () => {
  const h = await harness({ providerID: "openai", id: "model-a" }, undefined, undefined, [390, 844])
  try {
    await wait(h.page, `document.querySelector('.composer__mobile-trigger')?.disabled === false`)
    await h.page.evaluate(`document.querySelector('.composer__mobile-trigger')?.click()`)
    await wait(h.page, `document.querySelector('.composer__mobile-trigger')?.getAttribute('aria-expanded') === 'true'`)
    await wait(h.page, `document.querySelector('.composer__selection-sheet') !== null`)
    await wait(h.page, `document.querySelector('.composer__selection-sheet .model-control__trigger')?.disabled === false`)
    await openModelSettings(h.page, '.composer__selection-sheet .model-control__trigger')
    await wait(h.page, `document.querySelector('.model-control__profile [aria-label="Profile"]') !== null`)
    expect(await h.page.evaluate(`(() => { const surface=document.querySelector('.model-control__surface'); document.querySelector('.model-control__profile [aria-label="Profile"]').click(); return surface === document.querySelector('.model-control__surface'); })()`)).toBe(true)
    await wait(h.page, `document.querySelector('dialog[aria-label="Choose profile"]:modal .model-control__surface') !== null`)
    await h.page.evaluate(`Promise.all(document.querySelector('dialog[aria-label="Choose profile"]:modal .overlay__surface').getAnimations().map(animation => animation.finished))`)
    const geometry = await h.page.evaluate(`(() => { const dialog=document.querySelector('dialog[aria-label="Choose profile"]:modal'),surface=dialog.querySelector('.overlay__surface'),rect=surface.getBoundingClientRect(),options=[...surface.querySelectorAll('[role="option"]')],viewport=visualViewport; return { width:rect.width, height:rect.height, bottom:rect.bottom, viewportWidth:viewport?.width ?? innerWidth, viewportHeight:viewport?.height ?? innerHeight, viewportBottom:(viewport?.offsetTop ?? 0)+(viewport?.height ?? innerHeight), modal:dialog.getAttribute('aria-modal'), panels:document.querySelectorAll('.model-control__surface').length, options:options.length, optionsVisible:options.every(option=>{const item=option.getBoundingClientRect();return item.height>0&&item.top>=rect.top&&item.bottom<=rect.bottom}) }; })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, width: (decodeNumber)(record["width"]), height: (decodeNumber)(record["height"]), bottom: (decodeNumber)(record["bottom"]), viewportWidth: (decodeNumber)(record["viewportWidth"]), viewportHeight: (decodeNumber)(record["viewportHeight"]), viewportBottom: (decodeNumber)(record["viewportBottom"]), modal: (decodeNullable(decodeString))(record["modal"]), panels: (decodeNumber)(record["panels"]), options: (decodeNumber)(record["options"]), optionsVisible: (decodeBoolean)(record["optionsVisible"]) } })
    expect(geometry.modal).toBe("true")
    expect(geometry.panels).toBe(1)
    expect(geometry.width).toBeGreaterThanOrEqual(geometry.viewportWidth - 16)
    expect(geometry.width).toBeLessThanOrEqual(geometry.viewportWidth)
    expect(geometry.height).toBeGreaterThan(0)
    expect(geometry.height).toBeLessThan(geometry.viewportHeight - 24)
    expect(geometry.bottom).toBeCloseTo(geometry.viewportBottom, 0)
    expect(geometry.options).toBe(3)
    expect(geometry.optionsVisible).toBe(true)
    expect(await h.page.evaluate(`[...document.querySelectorAll('.model-control__surface [role="option"]')].some(option=>option.textContent.includes('profileA'))`)).toBe(true)
  } finally { await h.close() }
})

test("model choices persist as recent-first rows, keep provider groups stable, and never alter selection from display order", async () => {
  const h = await harness()
  try {
    await choose(h.page, "Model B")
    await choose(h.page, "Claude 1")
    expect(h.current()).toEqual({ providerID: "openai", id: "model-a", variant: "max" })
    await openModelList(h.page)
    expect(await h.page.evaluate(`[...document.querySelectorAll('.model-control__model')].filter(node => !node.textContent.startsWith('Auto · ')).map(node=>node.childNodes[0].textContent.trim())`)).toEqual([
      "Claude 1", "Model B", "Claude 2", "Model A", "Model C", "Model D", "Model Plain",
    ])
    expect(await h.page.evaluate(`[...document.querySelectorAll('.model-control__provider')].map(node=>node.textContent.trim())`)).toEqual([
      "Recent", "Anthropic", "OpenAI",
    ])
    await h.page.evaluate(`document.querySelector('.mini-picker__search').value='Model'; document.querySelector('.mini-picker__search').dispatchEvent(new Event('input',{bubbles:true}))`)
    expect(await h.page.evaluate(`[...document.querySelectorAll('.model-control__model')].filter(node => !node.textContent.startsWith('Auto · ')).map(node=>node.childNodes[0].textContent.trim())`)).toEqual([
      "Model B", "Model A", "Model C", "Model D", "Model Plain",
    ])
    await h.page.evaluate(`document.querySelector('.mini-picker__search').focus()`)
    await h.page.pressKey("ArrowDown", "ArrowDown", 35)
    expect(await h.page.evaluate(`document.querySelector('.mini-picker__option--active')?.childNodes[0].textContent.trim()`)).toBe("Model A")
    expect(h.relay.requests.filter((request) => request.operation === "session.switchModel")).toHaveLength(0)
    await h.page.evaluate(`document.querySelector('[aria-label="Close model picker"]').click()`)
    await h.page.navigate(`http://127.0.0.1:${port}/verify/model-replay-fixture.html?relay=${encodeURIComponent(h.relay.wsURL("dev_1"))}`)
    await wait(h.page, `window.modelReplayStore?.state().transport.kind === 'open' && window.modelReplayStore.state().sessions.length > 0`)
    await h.page.evaluate(`window.modelReplayStore.selectSession('ses_a')`)
    await wait(h.page, `document.querySelector('.model-control__trigger')?.disabled === false`)
    await openModelList(h.page)
    expect(await h.page.evaluate(`[...document.querySelectorAll('.model-control__model')].filter(node => !node.textContent.startsWith('Auto · ')).map(node=>node.childNodes[0].textContent.trim())`)).toEqual([
      "Claude 1", "Model B", "Model A", "Model C", "Model D", "Model Plain", "Claude 2",
    ])
    expect(await h.page.evaluate(`[...document.querySelectorAll('.model-control__provider')].map(node=>node.textContent.trim())`)).toEqual([
      "Recent", "OpenAI", "Anthropic",
    ])
    expect(await h.page.evaluate(`window.modelReplayStore.state().selectedSessionInfo.model`)).toEqual({ providerID: "openai", id: "model-a", variant: "max" })
    expect(h.relay.requests.filter((request) => request.operation === "session.switchModel")).toHaveLength(0)
    await h.page.evaluate(`document.querySelector('[aria-label="Close model picker"]').click()`)
    h.setCatalogModels(models.filter((item) => item.id !== "model-b" && item.id !== "claude-1"))
    await h.page.evaluate(`window.modelReplayStore.loadCatalog({sessionID:'ses_a'}, {refresh:true})`)
    await wait(h.page, `window.modelReplayStore.state().catalogs['session:ses_a']?.models.length === 6`)
    await openModelList(h.page)
    expect(await h.page.evaluate(`[...document.querySelectorAll('.model-control__model')].filter(node => !node.textContent.startsWith('Auto · ')).map(node=>node.childNodes[0].textContent.trim())`)).toEqual([
      "Model A", "Model C", "Model D", "Model Plain", "Claude 2",
    ])
    expect(await h.page.evaluate(`[...document.querySelectorAll('.model-control__provider')].map(node=>node.textContent.trim())`)).toEqual([
      "OpenAI", "Anthropic",
    ])
    await h.page.evaluate(`document.querySelector('.mini-picker__search').value='Model'; document.querySelector('.mini-picker__search').dispatchEvent(new Event('input',{bubbles:true})); document.querySelector('.mini-picker__search').focus()`)
    await wait(h.page, `document.querySelectorAll('.model-control__model').length === 4`)
    await h.page.pressKey("ArrowDown", "ArrowDown", 35)
    expect(await h.page.evaluate(`document.querySelector('.mini-picker__option--active')?.childNodes[0].textContent.trim()`)).toBe("Model C")
    await h.page.pressKey("Enter", "Enter", 35)
    expect(await h.page.evaluate(`document.querySelector('.model-control__name').textContent`)).toBe("OpenAI/Model C")
    expect(h.relay.requests.filter((request) => request.operation === "session.switchModel")).toHaveLength(0)
  } finally { await h.close() }
})

test("recent models with matching names identify their providers", async () => {
  const h = await harness()
  try {
    h.setCatalogModels([...models, { providerID: "openrouter", providerName: "OpenRouter", id: "model-b", name: "Model B", variants: ["high"] }])
    await h.page.evaluate(`localStorage.setItem('ycoding.remote.recent-models', JSON.stringify([{providerID:'openrouter',id:'model-b'},{providerID:'openai',id:'model-b'}]))`)
    await h.page.navigate(`http://127.0.0.1:${port}/verify/model-replay-fixture.html?relay=${encodeURIComponent(h.relay.wsURL("dev_1"))}`)
    await wait(h.page, `window.modelReplayStore?.state().transport.kind === 'open' && window.modelReplayStore.state().sessions.length > 0`)
    await h.page.evaluate(`window.modelReplayStore.selectSession('ses_a')`)
    await wait(h.page, `document.querySelector('.model-control__trigger')?.disabled === false`)
    await openModelList(h.page)
    expect(await h.page.evaluate(`[...document.querySelectorAll('.model-control__model')].filter(node => !node.textContent.startsWith('Auto · ')).slice(0,2).map(row=>row.querySelector('small')?.textContent.trim())`))
      .toEqual(["OpenRouter · model-b", "OpenAI · model-b"])
    expect(await h.page.evaluate(`[...document.querySelectorAll('.model-control__model')].filter(node => !node.textContent.startsWith('Auto · ')).slice(0,2).map(row=>row.getAttribute('aria-label'))`))
      .toEqual(["Model B · OpenRouter · model-b", "Model B · OpenAI · model-b"])
  } finally { await h.close() }
})

test("instant slash holds the draft through a failed catalog and Retry, then sends one command", async () => {
  const release = Promise.withResolvers<void>()
  let reads = 0
  let fullReads = 0
  const relay = await startRelayDouble({ advertisedSessions: ["ses_a"], handler: async request => {
    if (request.operation !== "catalog.get" || request.sessionID !== "ses_a") return "default"
    const count = request.input?.commandsOnly === true ? ++reads : ++fullReads
    if (count === 1) {
      await release.promise
      return { ok: false, code: "internal_error", message: "Catalog unavailable" }
    }
    return { ok: true, value: { models: request.input?.commandsOnly ? [] : [{ providerID: "openai", id: "gpt-5", name: "Fixture model", variants: [] }], agents: [], commands: [{ name: "dev:xxxx" }], skills: [], resources: [], references: [] } }
  } })
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/model-replay-fixture.html?relay=${encodeURIComponent(relay.wsURL("dev_1"))}`)
    await wait(page, `window.modelReplayStore?.state().transport.kind === 'open' && window.modelReplayStore.state().sessions.length > 0`)
    await page.evaluate(`window.modelReplayStore.selectSession('ses_a')`)
    await waitForOperation(relay, "catalog.get")
    const field = `document.querySelector('.composer__input')`
    await page.evaluate(`(${field}).focus()`)
    await page.evaluate(`document.execCommand('insertText',false,'/dev:xxxx ship now')`)
    await page.pressKey("Enter", "Enter", 13, "\r")
    const draft = () => page.evaluate(`new Promise(resolve=>requestAnimationFrame(()=>resolve(${field}.value)))`)
    expect(await draft()).toBe("/dev:xxxx ship now")
    expect(await page.evaluate(`document.querySelector('.composer').textContent.includes('Draft not sent')`)).toBe(true)
    expect(relay.requests.some(item => item.operation === "session.prompt" || item.operation === "session.command")).toBe(false)
    release.resolve()
    await wait(page, `document.querySelector('[aria-label="Retry agent and model catalog"]')`)
    await page.pressKey("Enter", "Enter", 13, "\r")
    expect(await draft()).toBe("/dev:xxxx ship now")
    await page.evaluate(`document.querySelector('[aria-label="Retry agent and model catalog"]').click()`)
    await wait(page, `window.modelReplayStore.state().catalogs['session:ses_a'].status==='ready'`)
    expect(await draft()).toBe("/dev:xxxx ship now")
    await page.evaluate(`document.querySelector('[aria-label="Send prompt"]').click()`)
    await waitForOperation(relay, "session.command")
    expect(await draft()).toBe("")
    expect(reads).toBe(2)
    expect(fullReads).toBe(2)
    expect(relay.requests.filter(item => ["session.prompt", "session.command"].includes(item.operation))).toEqual([expect.objectContaining({ sessionID: "ses_a", operation: "session.command", input: expect.objectContaining({ command: "dev:xxxx", arguments: "ship now" }) })])
  } finally { release.resolve(); await page.close(); await relay.stop() }
}, 15000)

test("instant slash keyboard and pasted goal work while full discovery waits", async () => {
  const full = Promise.withResolvers<void>()
  const fast = Promise.withResolvers<void>()
  const goal = Promise.withResolvers<void>()
  const relay = await startRelayDouble({ advertisedSessions: ["ses_a"], handler: async request => {
    if (request.sessionID !== "ses_a") return "default"
    if (request.operation === "session.autonomy.set" && request.input?.goal) await goal.promise
    if (request.operation !== "catalog.get") return "default"
    await (request.input?.commandsOnly ? fast : full).promise
    return { ok: true, value: { agents: [], models: [], commands: [{ name: "dev:xxxx" }], skills: [], references: [], resources: [] } }
  } })
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/model-replay-fixture.html?relay=${encodeURIComponent(relay.wsURL("dev_1"))}`)
    await wait(page, `window.modelReplayStore?.state().transport.kind === 'open' && window.modelReplayStore.state().sessions.length > 0`)
    await page.evaluate(`window.modelReplayStore.selectSession('ses_a')`)
    await waitForOperation(relay, "catalog.get")
    const field = `document.querySelector('.composer__input')`
    const frame = (expression: string) => page.evaluate(`new Promise(resolve => requestAnimationFrame(() => resolve(${expression})))`)
    await page.evaluate(`${field}.focus();document.execCommand('insertText',false,'/go')`)
    expect(await frame(`document.querySelector('.mini-composer__autocomplete [aria-selected=true] span')?.textContent`)).toBe("/goal")
    await page.pressKey("Tab", "Tab", 9)
    expect(await frame(`${field}.value`)).toBe("/goal ")
    await page.evaluate(`(() => {
      const field = ${field}
      field.select()
      const data = new DataTransfer()
      data.setData('text/plain', '/goal ship now')
      field.closest('.composer__body').dispatchEvent(new ClipboardEvent('paste', { bubbles: true, cancelable: true, clipboardData: data }))
    })()`)
    expect(await frame(`${field}.value`)).toBe("/goal ship now")
    expect(relay.requests.some(request => request.operation === "session.autonomy.set")).toBe(false)
    await page.pressKey("Enter", "Enter", 13, "\r")
    expect(await frame(`document.querySelector('.session-status__goal-trigger')?.getAttribute('aria-busy')`)).toBe("true")
    await waitForOperation(relay, "session.autonomy.set")
    expect(relay.requests.filter(item => item.operation === "session.autonomy.set").map(item => item.input?.goal)).toEqual(["ship now"])
    goal.resolve()
    await page.evaluate(`document.execCommand('insertText',false,'/dev:')`)
    fast.resolve()
    await wait(page, `document.querySelector('.mini-composer__autocomplete [aria-selected=true] span')?.textContent==='/dev:xxxx'`)
    await page.pressKey("Enter", "Enter", 13, "\r")
    expect(await frame(`${field}.value`)).toBe("/dev:xxxx ")
    await page.evaluate(`document.execCommand('insertText',false,'ship now')`)
    await page.pressKey("Enter", "Enter", 13, "\r")
    await waitForOperation(relay, "session.command")
    expect(relay.requests.filter(item => ["session.prompt", "session.command"].includes(item.operation))).toEqual([expect.objectContaining({ operation: "session.command", input: expect.objectContaining({ command: "dev:xxxx", arguments: "ship now" }) })])
    expect(await frame(`window.modelReplayStore.state().catalogs['session:ses_a'].status`)).toBe("loading")
  } finally { full.resolve(); fast.resolve(); goal.resolve(); await page.close(); await relay.stop() }
}, 15000)

test("instant slash Retry targets only failed command discovery and keeps an attached goal and skill draft intact", async () => {
  const full = Promise.withResolvers<void>()
  let quick = 0
  const relay = await startRelayDouble({ advertisedSessions: ["ses_a"], handler: async request => {
    if (request.operation !== "catalog.get" || request.sessionID !== "ses_a") return "default"
    const commandsOnly = request.input?.commandsOnly === true
    if (!commandsOnly) await full.promise
    else if (++quick === 1) return { ok: false, code: "internal_error", message: "Temporarily unavailable" }
    return { ok: true, value: { agents: [], models: commandsOnly ? [] : [{ providerID: "openai", id: "gpt-5", name: "Fixture", variants: [] }], commands: [{ name: "dev:xxxx" }], skills: commandsOnly ? [] : [{ id: "inspect", name: "Inspect", slash: true }], references: [], resources: [] } }
  } })
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/model-replay-fixture.html?relay=${encodeURIComponent(relay.wsURL("dev_1"))}`)
    await wait(page, `window.modelReplayStore?.state().transport.kind === 'open' && window.modelReplayStore.state().sessions.length > 0`)
    await page.evaluate(`window.modelReplayStore.selectSession('ses_a')`)
    const retry = `document.querySelector('[aria-label="Retry agent and model catalog"]')`
    await wait(page, retry)
    await page.evaluate(`${retry}.click()`)
    await wait(page, `window.modelReplayStore.state().catalogs['session:ses_a'].commandStatus === 'ready'`)
    expect(relay.requests.filter(request => request.operation === "catalog.get").map(request => request.input?.commandsOnly)).toEqual([true, undefined, true])
    await page.evaluate(`(() => {
      const data = new DataTransfer()
      data.items.add(new File(['test'], 'doc.txt', { type: 'text/plain' }))
      document.querySelector('textarea').dispatchEvent(new ClipboardEvent('paste', { bubbles: true, cancelable: true, clipboardData: data }))
    })()`)
    await wait(page, `document.querySelector('[aria-label="Remove doc.txt"]')`)
    for (const draft of ["/goal ship now", "/inspect"]) {
      if (draft === "/inspect") {
        full.resolve()
        await wait(page, `window.modelReplayStore.state().catalogs['session:ses_a'].status === 'ready'`)
      }
      await send(page, draft)
      expect(await page.evaluate(`document.querySelector('textarea').value`)).toBe(draft)
      expect(await page.evaluate(`document.querySelector('.composer__attachment-error')?.textContent`)).toContain("Remove attachments")
      expect(await page.evaluate(`document.querySelector('.composer__attachment-name')?.textContent`)).toBe("doc.txt")
    }
    expect(relay.requests.filter(request => ["session.autonomy.set", "session.skill", "session.prompt", "session.command", "session.attachment.upload"].includes(request.operation))).toEqual([])
  } finally { full.resolve(); await page.close(); await relay.stop() }
}, 15000)
