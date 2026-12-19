import { afterAll, beforeAll, expect, test } from "bun:test"
import { spawn } from "bun"
import { REMOTE_ROOT } from "../src/routes"
import { launchBrowser, decodeArray, decodeBoolean, decodeRecord, decodeString } from "./cdp"

const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable")

let browser: Awaited<ReturnType<typeof launchBrowser>>
let server: ReturnType<typeof spawn>
let origin: string

beforeAll(async () => {
  const port = 46000 + Math.floor(Math.random() * 1000)
  server = spawn(["node_modules/.bin/vite", "preview", "--host", "127.0.0.1", "--port", String(port), "--strictPort"],
    { cwd: new URL("..", import.meta.url).pathname, stdout: "ignore", stderr: "ignore" })
  origin = `http://127.0.0.1:${port}`
  for (let attempt = 0; attempt < 60; attempt += 1) {
    try {
      if ((await fetch(origin)).ok) {
        browser = await launchBrowser(chrome, 390, 844)
        return
      }
    } catch {}
    await Bun.sleep(100)
  }
  throw new Error("Preview did not start")
}, 20_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
})

test("an invite fragment is hidden immediately and is redeemed only by Accept invite", async () => {
  const page = await browser.openPage()
  try {
    await page.navigate(`${origin}/remote/invite#${"A".repeat(43)}`)
    expect(await page.evaluate(`location.hash`)).toBe("")
    expect(await page.evaluate(`document.querySelector('h1')?.textContent`)).toBe("You're invited to YCoding Remote")
    expect(await page.evaluate(`[...document.querySelectorAll('button')].find(button => button.textContent?.includes('Accept invite'))?.textContent`)).toContain("Accept invite")
  } finally { await page.close() }
}, 30_000)

for (const width of [390, 1440]) for (const theme of ["light", "dark"] as const) {
  test(`invite accept, invalid link, and access-key errors render at ${width}px in ${theme}`, async () => {
    const page = await browser.openPage()
    try {
      await page.setViewport(width, width === 390 ? 844 : 900)
      await page.setColorScheme(theme)
      await page.injectOnNewDocument(`(() => {
        localStorage.setItem('ycoding.theme', '${theme}');
        window.__inviteCalls = [];
        window.__keyStatus = 401;
        window.__invalidInvite = sessionStorage.getItem('invite-invalid') === '1';
        const send = window.fetch.bind(window);
        window.fetch = (input, init) => {
          if (input === '/api/me?relay=5') return Promise.resolve(Response.json({ error: { code: 'unauthorized' } }, { status: 401 }));
          if (input === '/api/auth/invite') {
            window.__inviteCalls.push({ url: input, body: JSON.parse(init.body) });
            const invalid = window.__invalidInvite || sessionStorage.getItem('invite-invalid') === '1';
            return Promise.resolve(Response.json(invalid ? { error: { code: 'not_found' } } :
              { accessKey: '0123-4567-89AB-CDEF-GHJK-MNPQ-RSTV-WXYZ' }, { status: invalid ? 404 : 201 }));
          }
          if (input === '/api/auth/key') return Promise.resolve(Response.json({ error: { code: 'unauthorized' } }, { status: window.__keyStatus }));
          return send(input, init);
        };
      })()`)
      await page.navigate(`${origin}/remote/invite#${"A".repeat(43)}`)
      expect(await page.evaluate(`window.__inviteCalls.length`)).toBe(0)
      await page.evaluate(`([...document.querySelectorAll('button')].find(button => button.textContent?.includes('Accept invite')))?.click()`)
      const accepted = await page.evaluate(`(async () => {
        for (let i = 0; i < 50 && !document.querySelector('#new-access-key'); i++) await new Promise(resolve => setTimeout(resolve, 50));
        return { hash: location.hash, calls: window.__inviteCalls, key: document.querySelector('#new-access-key')?.value ?? '',
          note: document.querySelector('#new-access-key + .field__hint')?.textContent ?? '',
          copy: [...document.querySelectorAll('button')].some(button => button.textContent === 'Copy'),
          overflow: document.documentElement.scrollWidth > document.documentElement.clientWidth };
      })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, hash: (decodeString)(record["hash"]), calls: (decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, url: (decodeString)(record["url"]), body: ((value: unknown) => { const record = decodeRecord(value); return { ...record, token: (decodeString)(record["token"]) } })(record["body"]) } }))(record["calls"]), key: (decodeString)(record["key"]), note: (decodeString)(record["note"]), copy: (decodeBoolean)(record["copy"]), overflow: (decodeBoolean)(record["overflow"]) } })
      expect(accepted.hash).toBe("")
      expect(accepted.calls).toEqual([{ url: "/api/auth/invite", body: { token: "A".repeat(43) } }])
      expect(accepted.key).toBe("0123-4567-89AB-CDEF-GHJK-MNPQ-RSTV-WXYZ")
      expect(accepted.note).toContain("It is shown only once")
      expect(accepted.copy).toBe(true)
      expect(accepted.overflow).toBe(false)
      await page.evaluate(`setTimeout(() => ([...document.querySelectorAll('button')].find(button => button.textContent === 'Continue'))?.click(), 0)`)
      let continued = false
      for (let attempt = 0; attempt < 50 && !continued; attempt += 1) {
        try { continued = await page.evaluate(`location.pathname`) === REMOTE_ROOT } catch {}
        if (!continued) await Bun.sleep(50)
      }
      expect(continued).toBe(true)

      await page.navigate(`${origin}/remote/invite`)
      expect(await page.evaluate(`document.querySelector('[role="alert"]')?.textContent`)).toContain("already used or is no longer valid")
      expect(await page.evaluate(`Boolean(document.querySelector('a[href="/remote"]'))`)).toBe(true)
      await page.evaluate(`sessionStorage.setItem('invite-invalid', '1')`)
      await page.navigate(`${origin}/remote/invite#${"B".repeat(43)}`)
      await page.evaluate(`([...document.querySelectorAll('button')].find(button => button.textContent?.includes('Accept invite')))?.click()`)
      expect(await page.evaluate(`(async () => {
        for (let i = 0; i < 50 && !document.querySelector('[role="alert"]'); i++) await new Promise(resolve => setTimeout(resolve, 50));
        return document.querySelector('[role="alert"]')?.textContent;
      })()`)).toContain("already used or is no longer valid")

      await page.navigate(`${origin}/remote`)
      const form = await page.evaluate(`(async () => {
        for (let i = 0; i < 50 && !document.querySelector('#remote-access-key'); i++) await new Promise(resolve => setTimeout(resolve, 50));
        const input = document.querySelector('#remote-access-key');
        return { google: [...document.querySelectorAll('button')].some(button => button.textContent?.includes('Continue with Google')),
          autocomplete: input?.getAttribute('autocomplete') ?? null, spellcheck: input?.spellcheck ?? true,
          autocapitalize: input?.getAttribute('autocapitalize') ?? null };
      })()`)
      expect(form).toEqual({ google: true, autocomplete: "off", spellcheck: false, autocapitalize: "characters" })
      await page.evaluate(`(() => { const input = document.querySelector('#remote-access-key'); input.value = 'bad'; input.dispatchEvent(new InputEvent('input', { bubbles: true })); input.form.requestSubmit(); })()`)
      expect(await page.evaluate(`(async () => {
        for (let i = 0; i < 50 && !document.querySelector('.sign-in__error[role="alert"]'); i++) await new Promise(resolve => setTimeout(resolve, 50));
        return document.querySelector('.sign-in__error[role="alert"]')?.textContent;
      })()`)).toBe("That access key isn't valid.")
      await page.evaluate(`(() => { window.__keyStatus = 429; document.querySelector('#remote-access-key').form.requestSubmit(); })()`)
      expect(await page.evaluate(`(async () => {
        for (let i = 0; i < 50 && !document.querySelector('.sign-in__error[role="alert"]')?.textContent?.includes('Too many'); i++) await new Promise(resolve => setTimeout(resolve, 50));
        return document.querySelector('.sign-in__error[role="alert"]')?.textContent;
      })()`)).toBe("Too many attempts. Try again later.")
    } finally { await page.close() }
  }, 30_000)
}

for (const width of [390, 1440]) for (const theme of ["light", "dark"] as const) {
  test(`invite shows real origin metadata, supports decline without redemption, and handles expired 410 at ${width}px in ${theme}`, async () => {
    const page = await browser.openPage()
    try {
      await page.setViewport(width, width === 390 ? 844 : 900)
      await page.setColorScheme(theme)
      await page.injectOnNewDocument(`(() => {
        localStorage.setItem('ycoding.theme', '${theme}');
        window.__inviteCalls = [];
        const send = window.fetch.bind(window);
        window.fetch = (input, init) => {
          if (input === '/api/me?relay=5') return Promise.resolve(Response.json({ error: { code: 'unauthorized' } }, { status: 401 }));
          if (input === '/api/auth/invite') {
            window.__inviteCalls.push({ url: input, body: JSON.parse(init.body) });
            return Promise.resolve(Response.json({ error: { code: 'expired' } }, { status: 410 }));
          }
          return send(input, init);
        };
      })()`)
      await page.navigate(`${origin}/remote/invite#${"C".repeat(43)}`)
      const ready = await page.evaluate(`(() => {
        const details = [...document.querySelectorAll('.invite__detail')].map(row => [row.querySelector('dt')?.textContent?.trim() ?? '', row.querySelector('dd')?.textContent?.trim() ?? '']);
        const accept = [...document.querySelectorAll('button')].find(button => button.textContent?.trim() === 'Accept invite');
        const decline = [...document.querySelectorAll('button')].find(button => button.textContent?.trim() === 'Decline');
        return {
          hash: location.hash,
          details,
          text: document.body.innerText,
          overflow: document.documentElement.scrollWidth > document.documentElement.clientWidth,
          acceptH: accept?.getBoundingClientRect().height ?? 0,
          declineH: decline?.getBoundingClientRect().height ?? 0,
          calls: window.__inviteCalls.length,
        };
      })()`, (value: unknown) => {
        const record = decodeRecord(value)
        return {
          hash: decodeString(record["hash"]),
          details: decodeArray((row: unknown) => decodeArray(decodeString)(row))(record["details"]),
          text: decodeString(record["text"]),
          overflow: decodeBoolean(record["overflow"]),
          acceptH: Number(record["acceptH"]),
          declineH: Number(record["declineH"]),
          calls: Number(record["calls"]),
        }
      })
      expect(ready.hash).toBe("")
      expect(ready.calls).toBe(0)
      expect(ready.overflow).toBe(false)
      expect(ready.acceptH).toBeGreaterThanOrEqual(44)
      expect(ready.declineH).toBeGreaterThanOrEqual(44)
      expect(ready.details).toEqual([
        ["Issuer", origin],
        ["Destination", `YCoding Remote (${REMOTE_ROOT})`],
        ["Account", "New remote account · one-time access key"],
      ])
      expect(ready.text).not.toContain("Studio")
      expect(ready.text).not.toContain("Design lab")

      await page.evaluate(`([...document.querySelectorAll('button')].find(button => button.textContent?.trim() === 'Decline'))?.click()`)
      const declined = await page.evaluate(`({
        status: document.querySelector('.invite__status[role="status"]')?.textContent ?? '',
        calls: window.__inviteCalls.length,
        signIn: Boolean(document.querySelector('a[href="/remote"]')),
        hasAccept: [...document.querySelectorAll('button')].some(button => button.textContent?.trim() === 'Accept invite'),
        overflow: document.documentElement.scrollWidth > document.documentElement.clientWidth,
      })`, (value: unknown) => {
        const record = decodeRecord(value)
        return {
          status: decodeString(record["status"]),
          calls: Number(record["calls"]),
          signIn: decodeBoolean(record["signIn"]),
          hasAccept: decodeBoolean(record["hasAccept"]),
          overflow: decodeBoolean(record["overflow"]),
        }
      })
      expect(declined).toEqual({
        status: "Invitation declined. No account or access key was created.",
        calls: 0,
        signIn: true,
        hasAccept: false,
        overflow: false,
      })

      await page.navigate(`${origin}/remote/invite#${"D".repeat(43)}`)
      await page.evaluate(`([...document.querySelectorAll('button')].find(button => button.textContent?.trim() === 'Accept invite'))?.click()`)
      const expired = await page.evaluate(`(async () => {
        for (let i = 0; i < 50 && !document.querySelector('[role="alert"]'); i++) await new Promise(resolve => setTimeout(resolve, 50));
        return {
          alert: document.querySelector('[role="alert"]')?.textContent ?? '',
          calls: window.__inviteCalls.length,
          signIn: Boolean(document.querySelector('a[href="/remote"]')),
          hasAccept: [...document.querySelectorAll('button')].some(button => button.textContent?.trim() === 'Accept invite'),
          overflow: document.documentElement.scrollWidth > document.documentElement.clientWidth,
        };
      })()`, (value: unknown) => {
        const record = decodeRecord(value)
        return {
          alert: decodeString(record["alert"]),
          calls: Number(record["calls"]),
          signIn: decodeBoolean(record["signIn"]),
          hasAccept: decodeBoolean(record["hasAccept"]),
          overflow: decodeBoolean(record["overflow"]),
        }
      })
      expect(expired).toEqual({
        alert: "This invite link has expired. Ask for a new invitation.",
        calls: 1,
        signIn: true,
        hasAccept: false,
        overflow: false,
      })
    } finally { await page.close() }
  }, 30_000)
}
