import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { launchBrowser } from "./cdp"

const port = 4417
const executable = process.env.YCODING_WEB_CHROME
if (!executable) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
    cwd: new URL("..", import.meta.url).pathname, stdout: "ignore", stderr: "ignore",
  })
  for (let attempt = 0; attempt < 60; attempt += 1) {
    if (await fetch(`http://127.0.0.1:${port}/verify/push-settings-fixture.html`).then((response) => response.ok, () => false)) {
      browser = await launchBrowser(executable, 1024, 900)
      return
    }
    await Bun.sleep(100)
  }
  throw new Error("Push settings fixture did not start")
}, 60_000)
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

const platform = (initial: { readonly permission: "default" | "granted"; readonly subscribed: boolean }) => `(() => {
  const state = window.__push = { permission: ${JSON.stringify(initial.permission)}, posts: [], tests: [], unsubscribed: 0, gates: {}, answers: {} };
  const gate = (name) => new Promise((resolve) => { state.gates[name] = resolve });
  state.heldStorage = [];
  const listen = window.addEventListener.bind(window);
  window.addEventListener = (type, listener, options) => type === 'storage'
    ? listen(type, (event) => state.holdStorage ? state.heldStorage.push(() => listener(event)) : listener(event), options)
    : listen(type, listener, options);
  Object.defineProperty(Notification, 'permission', { configurable: true, get: () => state.permission });
  Notification.requestPermission = async () => { if (state.holdPermission) await gate('permission'); state.permission = 'granted'; return 'granted' };
  const key = new Uint8Array(65); key[0] = 4;
  const subscription = { endpoint: 'https://fcm.googleapis.com/send/fixture', options: { applicationServerKey: key.buffer },
    getKey: (name) => new Uint8Array(name === 'p256dh' ? 65 : 16).buffer,
    unsubscribe: async () => { state.unsubscribed += 1; state.subscribed = false; return true } };
  state.subscribed = ${initial.subscribed};
  const registration = { pushManager: { getSubscription: async () => state.subscribed ? subscription : null,
    subscribe: async () => { state.subscribed = true; return subscription } } };
  Object.defineProperty(ServiceWorkerContainer.prototype, 'ready', { configurable: true, get: () => Promise.resolve(registration) });
  const network = window.fetch.bind(window);
  window.fetch = async (input, init) => {
    const url = new URL(typeof input === 'string' ? input : input.url, location.href);
    if (url.pathname === '/api/push/key') {
      if (state.holdKey) await gate('key');
      return Response.json({ publicKey: 'BA' + 'A'.repeat(85) });
    }
    if (url.pathname === '/api/push/subscriptions') {
      const body = init && init.body ? JSON.parse(init.body) : undefined;
      state.posts.push({ method: init && init.method, body });
      if (state.holdPost) await gate('post' + state.posts.length);
      const failure = state.answers.post;
      return failure ? Response.json({ error: { code: 'internal_error', message: failure } }, { status: 503 }) : Response.json({ subscribed: true });
    }
    if (url.pathname === '/api/push/test' || url.pathname === '/api/admin/push/test') {
      state.tests.push(init && init.body ? JSON.parse(init.body) : undefined);
      return Response.json({ error: { code: 'not_found' } }, { status: 404 });
    }
    return network(input, init);
  };
})()`

async function open(initial: { readonly permission: "default" | "granted"; readonly subscribed: boolean }, keepStorage = false) {
  if (!browser) throw new Error("Browser not started")
  const page = await browser.openPage()
  await page.injectOnNewDocument(platform(initial))
  await page.navigate(`http://127.0.0.1:${port}/verify/push-settings-fixture.html`)
  if (!keepStorage) {
    await page.evaluate(`localStorage.clear()`)
    await page.navigate(`http://127.0.0.1:${port}/verify/push-settings-fixture.html`)
  }
  await until(page, `document.querySelector('[aria-label="Push to this device"]') !== null && !document.querySelector('[aria-label="Push to this device"]').textContent.includes('Checking')`)
  return page
}

async function until(page: { evaluate: <T>(expression: string) => Promise<T> }, expression: string) {
  for (let attempt = 0; attempt < 100; attempt += 1) {
    await page.evaluate(`[...document.querySelectorAll('details:not([open]) > summary')].filter(s => s.textContent.trim() === 'More').forEach(s => s.click())`)
    if (await page.evaluate(expression)) return
    await Bun.sleep(30)
  }
  throw new Error(`Timed out waiting for ${expression}`)
}

const toggle = (label: string) => `document.querySelector('[aria-label="${label} via System"]').click()`
const lastCategories = `window.__push.posts.filter(post => post.method === 'POST').at(-1)?.body?.categories`
const status = `document.getElementById('push-device-status').textContent`
const pushButton = `document.querySelector('[aria-label="Push to this device"]')`

describe("Settings push to this device", () => {
  test("attention sound and lock-screen details persist, reflect other tabs and recover after a browser permission change", async () => {
    const page = await open({ permission: "granted", subscribed: false })
    const selector = (name: string) => `document.querySelector('select[aria-label="${name}"]')`
    const details = selector("Notification content")
    const sound = selector("Attention sound")
    const system = `document.querySelector('[role="switch"][aria-label="System alerts"]')`
    const values = `[${sound}.value,${details}.value]`
    const change = (selector: string, value: string) => `${selector}.value = "${value}"; ${selector}.dispatchEvent(new Event("change", { bubbles:true }))`
    try {
      await until(page, `!!${details} && !${details}.disabled`)
      expect(await page.evaluate(values)).toEqual(["off", "full"])
      expect(await page.evaluate(`caches.has('ycoding-notification-preferences')`)).toBe(false)
      await page.evaluate(`window.__push.permission = 'denied'; window.dispatchEvent(new Event('focus'))`)
      await until(page, `${system}.disabled && document.querySelector('#system-alerts-status').textContent.includes('blocked')`)
      await page.evaluate(`window.__push.permission = 'granted'; window.dispatchEvent(new Event('focus'))`)
      await until(page, `!${system}.disabled && document.querySelector('#system-alerts-status').textContent.includes('allowed')`)
      await page.evaluate(change(details, "hidden"))
      await until(page, `!${details}.disabled && ${details}.value === 'hidden'`)
      await page.evaluate(change(sound, "felt"))
      expect(await page.evaluate(`(async () => {
        const cache = await caches.open('ycoding-notification-preferences')
        return Promise.all((await cache.keys()).map(async key => [new URL(key.url).pathname, await (await cache.match(key)).text()]))
      })()`)).toEqual([["/.ycoding/notification-content", "hidden"]])
      const second = await open({ permission: "granted", subscribed: false }, true)
      try {
        await until(second, `!!${details} && !${details}.disabled && ${details}.value === 'hidden'`)
        expect(await second.evaluate(values)).toEqual(["felt", "hidden"])
        await second.evaluate(change(sound, "off"))
        await until(page, `${sound}.value === 'off'`)
        await second.evaluate(change(details, "full"))
        await until(page, `${details}.value === 'full'`)
      } finally { await second.close() }
      expect(await page.evaluate(`window.__push.posts.length`)).toBe(0)
      await page.evaluate(`${system}.click()`)
      await until(page, `document.querySelector('[aria-label="Task failed"]').getAttribute('aria-checked') === 'false'`)
      expect(await page.evaluate(`[...document.querySelectorAll('input[aria-label$="via System"]')].map(item => item.checked)`)).toEqual([false, false, false, false])
      expect(await page.evaluate(`document.querySelector('[aria-label="Needs your input"]').getAttribute('aria-checked')`)).toBe("true")
    } finally { await page.close() }
  }, 30_000)

  test("a failed privacy write cannot claim a saved change or replace a hidden choice", async () => {
    const page = await open({ permission: "granted", subscribed: false })
    const details = `document.querySelector('select[aria-label="Notification content"]')`
    const select = (value: string) => page.evaluate(`${details}.value = "${value}"; ${details}.dispatchEvent(new Event("change", { bubbles: true }))`)
    try {
      await until(page, `!!${details} && !${details}.disabled`)
      await select("hidden")
      await until(page, `!${details}.disabled && ${details}.value === 'hidden'`)
      await page.evaluate(`window.savedPut = Cache.prototype.put; Cache.prototype.put = async () => { throw new Error('storage blocked') }`)
      await select("full")
      await until(page, `!${details}.disabled && ${details}.value === 'hidden' && document.querySelector('[role="alert"]')?.textContent.includes('not saved')`)
      await page.evaluate(`Cache.prototype.put = window.savedPut`)
      await select("full")
      await until(page, `!${details}.disabled && ${details}.value === 'full'`)
    } finally { await page.close() }
  })

  test("System switches changed during the permission prompt, key read, and registration all reach the relay in order", async () => {
    const page = await open({ permission: "default", subscribed: false })
    try {
      await page.evaluate(`window.__push.holdPermission = true; window.__push.holdKey = true; window.__push.holdPost = true`)
      await page.evaluate(`${pushButton}.click()`)
      await until(page, `window.__push.gates.permission !== undefined`)
      expect(await page.evaluate(`${pushButton}.textContent`)).toBe("Checking…")
      await page.evaluate(toggle("Work finished"))
      await page.evaluate(`window.__push.gates.permission()`)
      await until(page, `window.__push.gates.key !== undefined`)
      await page.evaluate(toggle("Machine offline"))
      await page.evaluate(`window.__push.gates.key()`)
      await until(page, `window.__push.posts.length === 1`)
      expect(await page.evaluate(lastCategories)).toEqual({ "agent-completed": false, "approval-requested": true, "machine-offline": false, "quota-pace": true })
      await page.evaluate(toggle("Needs your attention"))
      await Bun.sleep(100)
      expect(await page.evaluate(`window.__push.posts.length`)).toBe(1)
      await page.evaluate(`window.__push.gates.post1()`)
      await until(page, `window.__push.posts.length === 2`)
      expect(await page.evaluate(lastCategories)).toEqual({ "agent-completed": false, "approval-requested": true, "machine-offline": false, "quota-pace": true })
      expect(await page.evaluate(`window.__push.posts[1].body.coordinationFilter`)).toEqual({ scope: "all", categories: ["failure", "completion"] })
      await page.evaluate(`window.__push.gates.post2()`)
      await page.evaluate(`document.querySelector('[aria-label="Task failed"]').click()`)
      await until(page, `window.__push.posts.length === 3`)
      expect(await page.evaluate(lastCategories)).toEqual({ "agent-completed": false, "approval-requested": false, "machine-offline": false, "quota-pace": true })
      expect(await page.evaluate(`window.__push.posts[2].body.coordinationFilter === undefined`)).toBe(true)
      await page.evaluate(`window.__push.gates.post3()`)
      await until(page, `${pushButton}.textContent === 'Turn off'`)
      expect(await page.evaluate(status)).toBe("Push is registered on this device for the System alerts chosen above.")
    } finally { await page.close() }
  })

  test("the Quota pace In app and System switches are independent and only System reaches the registered categories", async () => {
    const page = await open({ permission: "granted", subscribed: true })
    try {
      await until(page, `${pushButton}.textContent === 'Turn off'`)
      expect(await page.evaluate(`['In app', 'System'].map(channel => document.querySelector('[aria-label="Quota pace via ' + channel + '"]').checked)`)).toEqual([true, true])
      await page.evaluate(`document.querySelector('[aria-label="Quota pace via In app"]').click()`)
      await Bun.sleep(100)
      expect(await page.evaluate(`window.__push.posts.length`)).toBe(1)
      expect(await page.evaluate(`['In app', 'System'].map(channel => document.querySelector('[aria-label="Quota pace via ' + channel + '"]').checked)`)).toEqual([false, true])
      await page.evaluate(toggle("Quota pace"))
      await until(page, `window.__push.posts.length === 2`)
      expect(await page.evaluate(lastCategories)).toEqual({ "agent-completed": true, "approval-requested": true, "machine-offline": true, "quota-pace": false })
      expect(await page.evaluate(`JSON.parse(localStorage.getItem('ycoding.notifications'))['quota-pace']`)).toEqual({ "in-app": false, desktop: false })
    } finally { await page.close() }
  })

  test("two open Settings pages keep each other's System choices", async () => {
    const first = await open({ permission: "granted", subscribed: true })
    const second = await open({ permission: "granted", subscribed: true }, true)
    try {
      await until(second, `${pushButton}.textContent === 'Turn off'`)
      await first.evaluate(toggle("Work finished"))
      await until(second, `!document.querySelector('[aria-label="Work finished via System"]').checked`)
      await second.evaluate(toggle("Machine offline"))
      await until(second, `window.__push.posts.length === 2`)
      expect(await second.evaluate(lastCategories)).toEqual({ "agent-completed": false, "approval-requested": true, "machine-offline": false, "quota-pace": true })
      expect(await first.evaluate(`JSON.parse(localStorage.getItem('ycoding.notifications'))`)).toMatchObject({
        "agent-completed": { desktop: false }, "machine-offline": { desktop: false } })
    } finally { await first.close(); await second.close() }
  })

  test("a page whose storage event has not arrived yet keeps another page's System choice", async () => {
    const first = await open({ permission: "granted", subscribed: true })
    const second = await open({ permission: "granted", subscribed: true }, true)
    try {
      await until(first, `${pushButton}.textContent === 'Turn off'`)
      await until(second, `${pushButton}.textContent === 'Turn off'`)
      await second.evaluate(`window.__push.holdStorage = true`)
      await first.evaluate(toggle("Work finished"))
      await until(first, `window.__push.posts.length === 2`)
      await until(second, `window.__push.heldStorage.length === 1`)
      expect(await second.evaluate(`document.querySelector('[aria-label="Work finished via System"]').checked`)).toBe(true)
      await second.evaluate(toggle("Machine offline"))
      await until(second, `window.__push.posts.length === 2`)
      expect(await second.evaluate(lastCategories)).toEqual({ "agent-completed": false, "approval-requested": true, "machine-offline": false, "quota-pace": true })
      expect(await second.evaluate(`JSON.parse(localStorage.getItem('ycoding.notifications'))`)).toMatchObject({
        "agent-completed": { desktop: false }, "machine-offline": { desktop: false } })
      await second.evaluate(`window.__push.holdStorage = false; window.__push.heldStorage.splice(0).forEach(deliver => deliver())`)
      expect(await second.evaluate(`document.querySelector('[aria-label="Work finished via System"]').checked`)).toBe(false)
    } finally { await first.close(); await second.close() }
  })

  test("a failed save says the choice stayed on this device", async () => {
    const page = await open({ permission: "granted", subscribed: true })
    try {
      await until(page, `${pushButton}.textContent === 'Turn off'`)
      await page.evaluate(`window.__push.answers.post = 'Web Push is unavailable'`)
      await page.evaluate(toggle("Work finished"))
      await until(page, `${status}.startsWith('Saved on this device only')`)
      expect(await page.evaluate(status)).toBe("Saved on this device only. Closed-app alerts still use the previous choice: Web Push is unavailable")
      expect(await page.evaluate(`document.querySelector('[aria-label="Work finished via System"]').checked`)).toBe(false)
    } finally { await page.close() }
  })

  test("Settings keeps push registration controls without a test-alert action or admin requests", async () => {
    for (const width of [390, 1440]) {
      const page = await open({ permission: "granted", subscribed: true })
      try {
        await page.setViewport(width, 844)
        await until(page, `${pushButton}.textContent === 'Turn off'`)
        expect(await page.evaluate(`[...document.querySelector('[aria-label="Push to this device"]').closest('.defs__row').querySelectorAll('button')].map((button) => button.textContent)`)).toEqual(["Turn off"])
        expect(await page.evaluate(status)).toBe("Push is registered on this device for the System alerts chosen above.")
        await page.evaluate(`${pushButton}.click()`)
        await until(page, `${pushButton}.textContent === 'Turn on'`)
        expect(await page.evaluate(`({ requests: window.__push.tests, unsubscribed: window.__push.unsubscribed })`)).toEqual({ requests: [], unsubscribed: 1 })
      } finally { await page.close() }
    }
  })
})
