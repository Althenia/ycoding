import { afterAll, beforeAll, expect, test } from "bun:test"
import { launchBrowser, decodeArray, decodeBoolean, decodeNumber, decodeRecord, decodeString, type Page } from "./cdp"
import { summarizeCapturedChanges } from "../src/remote/presentation/file-change-summary"

const port = 4424
const executable = process.env.YCODING_WEB_CHROME
if (!executable) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined
beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
    cwd: new URL("..", import.meta.url).pathname,
    stdout: "ignore",
    stderr: "ignore",
  })
  for (let attempt = 0; attempt < 60; attempt++) {
    if (
      await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then(
        (response) => response.ok,
        () => false,
      )
    ) {
      browser = await launchBrowser(executable, 1440, 900)
      const warm = await browser.openPage()
      await warm.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat`)
      for (let load = 0; load < 150 && !await warm.evaluate(`!!document.querySelector('.top-bar__switcher')`, (value) => value === true); load++) await Bun.sleep(100)
      await warm.close()
      return
    }
    await Bun.sleep(100)
  }
  throw new Error("Transcript stability fixture did not start")
}, 30_000)
afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
})

async function wait(page: Pick<Page, "evaluate">, expression: string) {
  for (let attempt = 0; attempt < 80; attempt++) {
    if (await page.evaluate(`Boolean(${expression})`)) return
    await Bun.sleep(30)
  }
  const observed = await page.evaluate(`(() => {
    const phone = document.querySelector('.phone')
    return {
      screen: phone?.dataset.phoneScreen, focus: document.activeElement?.ariaLabel, target: location.hash,
      confirmed: document.querySelector('.pd-confirm [data-cancel]')?.matches(':focus'),
      newChat: !!document.querySelector('.phone-new-chat'), sameEditor: window.editor === document.querySelector('.composer__input'),
      activity: document.querySelector('.transcript-activity__live')?.textContent, run: document.querySelector('.phone-compose__run')?.textContent,
      session: window.responseStatus?.(), interrupt: window.remoteOperationReport?.().operations['session.interrupt'],
    }
  })()`)
  throw new Error(`Timed out: ${expression}, observed ${JSON.stringify(observed)}`)
}

test("captured summaries stay at each completed prompt's final reply across tool, text, tool, and final steps", async () => {
  const page = await browser!.openPage()
  type CaptureMessage = Parameters<typeof summarizeCapturedChanges>[0][number]
  const raw: (CaptureMessage & { readonly text?: string })[] = []
  const patch = (path: string) => ({ type: "tool", id: `call_${raw.length}`, name: "patch", state: { status: "completed", content: [], structured: { files: [{ file: path, patch: "@@ -1 +1 @@\n-before\n+after" }] } } })
  const reply = (id: string, content: readonly (NonNullable<CaptureMessage["content"]>[number] & { readonly text?: string })[]) => ({ id, type: "assistant", agent: "god", model: { providerID: "openai", id: "gpt-6" }, content, time: { created: raw.length + 1, completed: raw.length + 2 } })
  const update = async (running: boolean) => {
    const captured = summarizeCapturedChanges(raw, new Map(), () => "unused").flatMap((unit) => unit.files.map((file) => ({ placementMessageID: unit.placementMessageID, ...file })))
    const before = await page.evaluate(`window.remoteOperationReport().operations['session.capturedChanges.list'] ?? 0`, decodeNumber)
    await page.evaluate(`window.responseSnapshot(${JSON.stringify(raw)},${JSON.stringify(captured)},${running})`)
    await wait(page, `window.responseStatus() === '${running ? "running" : "idle"}'`)
    await page.evaluate(`window.remoteCaptureStep(${JSON.stringify(raw.at(-1)?.id)})`)
    await wait(page, `(window.remoteOperationReport().operations['session.capturedChanges.list'] ?? 0)>${before}`)
  }
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&responseProbe=1`)
    await wait(page, `typeof window.remoteOperationReport === 'function' && window.remoteOperationReport().operations['session.snapshot'] >= 1`)
    raw.push({ id: "response_prompt_1", type: "user", text: "Make the first change", time: { created: 1, completed: 2 } })
    for (const step of [reply("response_tool_1", [patch("src/first.ts")]), reply("response_text_1", [{ type: "text", text: "An intermediate reply" }]), reply("response_tool_2", [patch("src/first.ts")])]) {
      raw.push(step)
      await page.evaluate(`document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); document.querySelector('.fixture').style.height='100dvh'`)
      await update(true)
      expect(await page.evaluate(`document.querySelectorAll('.file-change-card').length`)).toBe(0)
    }
    raw.push(reply("response_final_1", [{ type: "text", text: "First final reply" }]))
    await update(false)
    await wait(page, `document.querySelector('[data-message-id="response_final_1"] .file-change-card') !== null`)
    expect(await page.evaluate(`[...document.querySelectorAll('.file-change-card')].map(card=>card.closest('[data-message-id]').dataset.messageId)`)).toEqual(["response_final_1"])
    expect(await page.evaluate(`document.querySelector('.file-change-card__totals').textContent`)).toBe("+2 −2")
    raw.push({ id: "response_prompt_2", type: "user", text: "Make the second change", time: { created: 7, completed: 8 } }, reply("response_tool_3", [patch("src/second.ts")]))
    await update(true)
    expect(await page.evaluate(`[...document.querySelectorAll('.file-change-card')].map(card=>card.closest('[data-message-id]').dataset.messageId)`)).toEqual(["response_final_1"])
    raw.push(reply("response_final_2", [{ type: "text", text: "Second final reply" }]))
    await update(false)
    await wait(page, `document.querySelector('[data-message-id="response_final_2"] .file-change-card') !== null`)
    expect(await page.evaluate(`[...document.querySelectorAll('.file-change-card')].map(card=>card.closest('[data-message-id]').dataset.messageId)`)).toEqual(["response_final_1", "response_final_2"])
    expect(await page.evaluate(`[...document.querySelectorAll('.file-change-card__totals')].map(node=>node.textContent)`)).toEqual(["+2 −2", "+1 −1"])
  } finally { await page.close() }
})

test("agent headings appear only for actual text replies while every assistant keeps its footer", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&transcriptProbe=1`)
    await wait(page, `document.querySelector('[data-message-id="probe_tool_only"]') !== null`)
    for (const id of ["probe_tool_only", "probe_thought_only"]) {
      expect(await page.evaluate(`document.querySelector('[data-message-id="${id}"] .transcript-message__agent') !== null`)).toBe(false)
      expect(await page.evaluate(`document.querySelector('[data-message-id="${id}"] .transcript-message__footer') !== null`)).toBe(true)
    }
    expect(await page.evaluate(`document.querySelector('[data-message-id="probe_mixed_reply"] .transcript-message__agent').textContent`)).toBe("God")
    expect(await page.evaluate(`document.querySelector('[data-message-id="probe_mixed_reply"] .transcript-md').textContent`)).toContain("A real assistant reply")
  } finally { await page.close() }
})

for (const [width, route] of [[1440, "chat"], [1440, "sessions"], [390, "sessions"]] as const) for (const reduced of [false, true]) {
  test(`New chat is a named labeled action and keeps a resident draft at ${width} ${route} reduced ${reduced}`, async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, 900)
      await page.setCoarsePointer(width === 390)
      await page.setReducedMotion(reduced)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=${route}&team=two`)
      if (width === 390) {
        const row = '.phone-chat[data-session-id="ses_fixture"] .phone-row'
        await wait(page, `!!document.querySelector('${row}:enabled')`)
        await page.evaluate(`document.querySelector('${row}').click()`)
      }
      await wait(page, `document.querySelector('.mini-composer__mount textarea') !== null`)
      await page.evaluate(`(() => { const field=document.querySelector('.mini-composer__mount textarea'); field.value='Keep this draft'; field.dispatchEvent(new Event('input',{bubbles:true})); window.newSessionDraft=field; })()`)
      if (route === "chat") {
        await page.evaluate(`document.querySelector('.top-bar__switcher').click()`)
        await wait(page, `document.querySelector('.overlay--sessions-sheet[open] .new-session__trigger--labeled') !== null`)
      }
      if (width === 390) {
        await page.evaluate(`document.querySelector('.phone__header [aria-label="Back"]').click()`)
        await wait(page, `!!document.querySelector('.phone[data-phone-screen="sessions"]')`)
        expect(await page.evaluate(`!window.newSessionDraft.isConnected && window.newSessionDraft.disabled && !document.querySelector('.composer__input')`)).toBe(true)
        const trigger = '.phone .phone-row[aria-label="New chat in ycoding"]'
        await wait(page, `!!document.querySelector('${trigger}:enabled')`)
        const state = await page.evaluate(`(() => { const button=document.querySelector('${trigger}'), rect=button.getBoundingClientRect(); button.focus(); return [button.ariaLabel, button.querySelector('.phone-row__text strong').innerText.trim(), button.querySelector('.phone-row__value').innerText.trim(), !!button.querySelector('svg'), rect.width >= 44, rect.height >= 44, !!document.querySelector('.phone__header [aria-label="New chat"] svg')] })()`)
        expect(state).toEqual(["New chat in ycoding", "New conversation", "ycoding", true, true, true, true])
        await page.pressKey(" ", "Space", 32)
        await wait(page, `!!document.querySelector('.phone-new-chat .composer__input')`)
        expect(await page.evaluate(`document.querySelector('.phone-new-chat .composer__input').value`)).toBe("")
        expect(await page.evaluate(`window.newSessionDraft.value`)).toBe("Keep this draft")
        await page.evaluate(`document.querySelector('.phone__header [aria-label="Back"]').click()`)
        await wait(page, `!!document.querySelector('.phone-chat[data-session-id="ses_fixture"] .phone-row:enabled')`)
        await page.evaluate(`document.querySelector('.phone-chat[data-session-id="ses_fixture"] .phone-row').click()`)
        await wait(page, `document.querySelector('.composer__input:enabled') === window.newSessionDraft`)
        expect(await page.evaluate(`window.newSessionDraft.value`)).toBe("Keep this draft")
        expect(await page.evaluate(`window.newSessionDraft.isConnected`)).toBe(true)
        return
      }
      const button = `[...document.querySelectorAll('${route === "chat" ? ".overlay--sessions-sheet .new-session__trigger--labeled" : ".new-session__trigger--labeled"}')].find(button=>button.getBoundingClientRect().width>0 && !button.closest('[inert]'))`
      await wait(page, `${button} !== undefined`)
      const before = await page.evaluate(`(() => { const button=${button},rect=button.getBoundingClientRect(); return {name:button.getAttribute('aria-label') || button.textContent.trim(),text:button.innerText,icon:button.querySelector('svg')!==null,width:rect.width,height:rect.height} })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, name: (decodeString)(record["name"]), text: (decodeString)(record["text"]), icon: (decodeBoolean)(record["icon"]), width: (decodeNumber)(record["width"]), height: (decodeNumber)(record["height"]) } })
      expect(before.name).toBe("New chat")
      expect(before.text).toContain("New chat")
      expect(before.icon).toBe(true)
      expect(before.width).toBeGreaterThanOrEqual(44)
      expect(before.height).toBeGreaterThanOrEqual(route === "chat" ? 28 : 36)
      await page.evaluate(`${button}.focus()`)
      await page.pressKey(" ", "Space", 32)
      await wait(page, `document.querySelector('.new-session-composer') !== null`)
      expect(await page.evaluate(`window.newSessionDraft.value`)).toBe("Keep this draft")
      expect(await page.evaluate(`window.newSessionDraft.isConnected`)).toBe(true)
    } finally { await page.close() }
  })
}

async function waitForMeasuredTail(page: Pick<Page, "evaluate">, width: number) {
  await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))`)
  await wait(page, `(() => {
    const row = document.querySelector('[data-message-id="probe_tail"]')
    const root = row?.closest('${width === 390 ? ".phone__scroll" : ".workspace__scroll"}')
    const transcript = row?.closest('.transcript')
    return root && transcript && row.getBoundingClientRect().bottom === transcript.getBoundingClientRect().bottom &&
      (${width === 390} || row.offsetTop + row.offsetHeight === transcript.offsetHeight) &&
      root.scrollHeight - root.clientHeight - root.scrollTop <= 2
  })()`)
}

test("streaming Markdown retains its tail node and code focus while latest-follow tracks real growth", async () => {
  for (const width of [390, 1440])
    for (const theme of ["light", "dark"]) {
      const page = await browser!.openPage()
      try {
        await page.setViewport(width, 900)
        await page.setReducedMotion(theme === "dark")
        await page.navigate(
          `http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&transcriptProbe=1&theme=${theme}`,
        )
        await wait(page, `document.querySelector('[data-message-id="probe_tail"] .transcript-md__code') !== null`)
        await page.evaluate(
          `(() => { document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); const fixture=document.querySelector('.fixture'); fixture.style.height='100dvh'; fixture.style.minHeight='0'; fixture.style.overflow='hidden'; })()`,
        )
        await page.evaluate(
          `Promise.allSettled(document.getAnimations().filter(animation=>animation.effect?.getComputedTiming().iterations!==Infinity).map(animation=>animation.finished))`,
        )
        await waitForMeasuredTail(page, width)
        const before = await page.evaluate(
          `(() => { const row=document.querySelector('[data-message-id="probe_tail"]'),root=document.querySelector('${width === 390 ? ".phone__scroll" : ".workspace__scroll"}'); return {height:row.querySelector('.transcript-md__code').getBoundingClientRect().height,heading:row.querySelector('[role="heading"]').getBoundingClientRect().top+root.scrollTop} })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, height: (decodeNumber)(record["height"]), heading: (decodeNumber)(record["heading"]) } },
        )
        await page.evaluate(
          `(() => { const tail=document.querySelector('[data-message-id="probe_tail"]'); window.tailRow=tail; window.tailCode=tail.querySelector('.transcript-md__code'); window.tailHeading=tail.querySelector('[role="heading"]'); window.tailCopy=tail.querySelector('.transcript-md__code button'); window.tailCopy.focus({preventScroll:true}); window.transcriptDelta('\\nconst next = 2'); })()`,
        )
        await wait(
          page,
          `document.querySelector('[data-message-id="probe_tail"] pre').textContent.includes('const next = 2')`,
        )
        expect(
          await page.evaluate(
            `({ row:window.tailRow===document.querySelector('[data-message-id="probe_tail"]'), code:window.tailCode===document.querySelector('[data-message-id="probe_tail"] .transcript-md__code'), heading:window.tailHeading===document.querySelector('[data-message-id="probe_tail"] [role="heading"]'), focus:document.activeElement===window.tailCopy })`,
          ),
        ).toEqual({ row: true, code: true, heading: true, focus: true })
        await waitForMeasuredTail(page, width)
        const after = await page.evaluate(
          `({height:window.tailCode.getBoundingClientRect().height,heading:window.tailHeading.getBoundingClientRect().top+document.querySelector('${width === 390 ? ".phone__scroll" : ".workspace__scroll"}').scrollTop})`, (value: unknown) => { const record = decodeRecord(value); return { ...record, height: (decodeNumber)(record["height"]), heading: (decodeNumber)(record["heading"]) } },
        )
        expect(after.height).toBeGreaterThan(before.height)
        expect(Math.abs(after.heading - before.heading)).toBeLessThanOrEqual(1)
      } finally {
        await page.close()
      }
    }
}, 30_000)

for (const width of [390, 1440]) {
  for (const theme of ["light", "dark"]) {
    test(`background snapshot, todos, captured changes, and status preserve an expanded file and the reader's anchor at ${width} ${theme}`, async () => {
      const page = await browser!.openPage()
      try {
        await page.setViewport(width, 900)
        await page.setReducedMotion(theme === "dark")
        await page.navigate(
          `http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&transcriptProbe=1&theme=${theme}`,
        )
        await wait(page, `document.querySelector('[data-message-id="probe_tail"]') !== null`)
        if (width === 390) {
          await page.evaluate(`(() => {
            document.querySelector('.fixture__banner')?.remove()
            document.querySelector('.fixture__controls')?.remove()
            Object.assign(document.querySelector('.fixture').style, { height:'100dvh', minHeight:'0', overflow:'hidden' })
            const root=document.querySelector('.phone__scroll')
            root.dispatchEvent(new WheelEvent('wheel',{bubbles:true,deltaY:-300}))
            root.scrollTop=0
          })()`)
          const anchor = '[data-message-id="probe_reply_4"]'
          await wait(page, `document.querySelector('${anchor} .phone-change')?.textContent.includes('after') && document.querySelector('.phone-compose__run')?.textContent.includes('0 / 1')`)
          await page.evaluate(`document.fonts.ready.then(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))`)
          await page.evaluate(`(() => {
            const root = document.querySelector('.phone__scroll'), row = document.querySelector('${anchor}')
            root.scrollTop += row.getBoundingClientRect().top - root.getBoundingClientRect().top - 16
            root.dispatchEvent(new Event('scroll'))
            row.querySelector('.phone-change').focus({preventScroll:true})
          })()`)
          await wait(page, `(() => {
            const rows = [...document.querySelectorAll('.phone-transcript__row')]
            const anchor = rows.findIndex(row => row.dataset.messageId === 'probe_reply_4')
            return anchor > 0 && rows.slice(0,anchor).every((node,i) => Math.abs(node.getBoundingClientRect().bottom - rows[i+1].getBoundingClientRect().top) <= 1)
          })()`)
          await page.evaluate(`(() => {
            const root = document.querySelector('.phone__scroll'), row = document.querySelector('${anchor}')
            const file = row.querySelector('.phone-change'), todos = document.querySelector('.phone-compose__run')
            const header = document.querySelector('.phone__header')
            const rect = row.getBoundingClientRect(), top = root.scrollTop, height = header.offsetHeight
            window.changeRevision = file.dataset.revision
            window.positions = []
            const sample = () => {
              const box = row.getBoundingClientRect()
              window.positions.push({ retained:row.isConnected && file === row.querySelector('.phone-change') && todos === document.querySelector('.phone-compose__run'), focused:document.activeElement === file, expanded:file.querySelectorAll('.pd-line').length === 2 && file.offsetHeight > 44, count:document.querySelectorAll('.transcript-activity').length, offset:Math.abs(box.top - rect.top), height:Math.abs(box.height - rect.height), scroll:Math.abs(root.scrollTop - top - (header.offsetHeight - height)) })
              window.sampleID=requestAnimationFrame(sample)
            }
            sample()
          })()`)
          await page.evaluate(`(async () => { window.transcriptDelta('\\nconst other = 3'); window.remoteStatus(['ses_fixture'], []); await window.transcriptRefresh(); window.remoteCaptureStep('probe_tail') })()`)
          await wait(page, `window.remoteOperationReport().operations['session.capturedChanges.list'] >= 2 && document.querySelector('${anchor} .phone-change')?.textContent.includes('fresh')`)
          await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))`)
          const samples = await page.evaluate(`(() => { cancelAnimationFrame(window.sampleID); return window.positions })()`, decodeArray(decodeRecord))
          expect(samples.length).toBeGreaterThan(1)
          for (const frame of samples) {
            expect(frame.retained).toBe(true)
            expect(frame.focused).toBe(true)
            expect(frame.expanded).toBe(true)
            expect(decodeNumber(frame.count)).toBeLessThanOrEqual(1)
            expect(decodeNumber(frame.offset)).toBeLessThanOrEqual(1)
            expect(decodeNumber(frame.height)).toBeLessThanOrEqual(1)
            expect(decodeNumber(frame.scroll)).toBeLessThanOrEqual(1)
          }
          expect(await page.evaluate(`document.querySelector('${anchor} .phone-change').dataset.revision !== window.changeRevision`)).toBe(true)
          return
        }
        await page.evaluate(
          `(() => { const root=document.querySelector('.workspace__scroll'); root.dispatchEvent(new WheelEvent('wheel',{bubbles:true,deltaY:-300})); root.scrollTop=0 })()`,
        )
        await wait(
          page,
          `document.querySelector('.file-change-card__summary') !== null && document.querySelector('.todo-panel') !== null`,
        )
        await page.evaluate(
          `(() => { document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); const fixture=document.querySelector('.fixture'); fixture.style.height='100dvh'; fixture.style.minHeight='0'; fixture.style.overflow='hidden'; })()`,
        )
        await page.evaluate(
          `Promise.allSettled(document.getAnimations().filter(animation=>animation.effect?.getComputedTiming().iterations!==Infinity).map(animation=>animation.finished))`,
        )
        await wait(page, `(() => {
          const rows = [...document.querySelectorAll('.transcript-navigation__item')]
          const anchor = rows.findIndex(row => row.dataset.messageId === 'probe_reply_4')
          return anchor > 0 && rows.slice(0, anchor).every((row, index) => row.offsetTop + row.offsetHeight === rows[index + 1].offsetTop)
        })()`)
        await page.evaluate(
          `(() => { document.querySelector('.file-change-card__summary').click(); const button=document.querySelector('.file-change-card__file-toggle'); button.click(); const root=document.querySelector('.workspace__scroll'); root.dispatchEvent(new WheelEvent('wheel',{bubbles:true,deltaY:-200})); window.anchor=document.querySelector('[data-message-id="probe_reply_4"]'); root.scrollTop+=window.anchor.getBoundingClientRect().top-root.getBoundingClientRect().top-16; root.dispatchEvent(new Event('scroll')); button.focus({preventScroll:true}); window.fileButton=button; window.fileRow=button.closest('li'); window.todoRow=document.querySelector('.todo-panel__item'); window.anchorBefore={top:window.anchor.getBoundingClientRect().top,height:window.anchor.getBoundingClientRect().height,scroll:root.scrollTop,breadcrumb:document.querySelector('.top-bar__switcher').getBoundingClientRect().height}; })()`,
        )
        await page.evaluate(`(() => {
          window.positions=[]; const sample=()=>{
            window.positions.push({top:window.anchor.getBoundingClientRect().top, focus:document.activeElement===window.fileButton, retained:window.anchor.isConnected, count:document.querySelectorAll('.transcript-activity').length})
            window.sampleID=requestAnimationFrame(sample)
          }; sample()
        })()`)
        await page.evaluate(
          `(async () => { window.transcriptDelta('\\nconst other = 3'); window.remoteStatus(['ses_fixture'], []); await window.transcriptRefresh(); window.remoteCaptureStep('probe_tail') })()`,
        )
        await wait(page, `window.remoteOperationReport().operations['session.capturedChanges.list'] >= 2`)
        await wait(page, `document.querySelector('.file-change-card__diff').textContent.includes('fresh')`)
        const after = await page.evaluate(
          `({same:window.fileRow===document.querySelector('.file-change-card__file'),expanded:document.querySelector('.file-change-card__file-toggle').getAttribute('aria-expanded'),focus:document.activeElement===window.fileButton,todo:window.todoRow===document.querySelector('.todo-panel__item'),top:window.anchor.getBoundingClientRect().top,height:window.anchor.getBoundingClientRect().height,scroll:document.querySelector('.workspace__scroll').scrollTop,breadcrumb:document.querySelector('.top-bar__switcher').getBoundingClientRect().height,before:window.anchorBefore})`, (value: unknown) => { const record = decodeRecord(value); return { ...record, same: (decodeBoolean)(record["same"]), expanded: (decodeString)(record["expanded"]), focus: (decodeBoolean)(record["focus"]), todo: (decodeBoolean)(record["todo"]), top: (decodeNumber)(record["top"]), height: (decodeNumber)(record["height"]), scroll: (decodeNumber)(record["scroll"]), breadcrumb: (decodeNumber)(record["breadcrumb"]), before: ((value: unknown) => { const record = decodeRecord(value); return { ...record, top: (decodeNumber)(record["top"]), height: (decodeNumber)(record["height"]), scroll: (decodeNumber)(record["scroll"]), breadcrumb: (decodeNumber)(record["breadcrumb"]) } })(record["before"]) } },
        )
        expect(await page.evaluate(`(() => {
          cancelAnimationFrame(window.sampleID)
          return window.positions.every(sample => sample.retained && sample.focus && sample.count<=1 && Math.abs(sample.top-window.anchorBefore.top)<=1)
        })()`)).toBe(true)
        expect(after.same).toBe(true)
        expect(after.expanded).toBe("true")
        expect(after.focus).toBe(true)
        expect(after.todo).toBe(true)
        expect(Math.abs(after.top - after.before.top)).toBeLessThanOrEqual(1)
        expect(Math.abs(after.height - after.before.height)).toBeLessThanOrEqual(1)
        expect(Math.abs(after.scroll - after.before.scroll - (after.breadcrumb - after.before.breadcrumb))).toBeLessThanOrEqual(1)
      } finally {
        await page.close()
      }
    })
  }
}

test("a 300-message transcript mounts a bounded window and holds the reader through prepend, streaming, and follow", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(1440, 900)
    await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?long=1`)
    await wait(page, `(() => { const root=document.querySelector('.workspace__scroll'); return document.querySelector('[data-message-id="long_answer_149"]') !== null && root.scrollHeight-root.clientHeight-root.scrollTop<=2 })()`)
    const mounted = await page.evaluate(`document.querySelectorAll('[data-message-id]').length`)
    expect(mounted).toBeGreaterThan(0)
    expect(mounted).toBeLessThanOrEqual(60)
    expect(await page.evaluate(`document.querySelectorAll('.transcript-navigation__tick').length`)).toBe(150)

    await page.evaluate(`(() => { const root=document.querySelector('.workspace__scroll'); window.samples=[]; window.sampling=true; const tick=()=>{ if(!window.sampling) return; window.samples.push({top:root.scrollTop,gap:root.scrollHeight-root.clientHeight-root.scrollTop}); requestAnimationFrame(tick) }; requestAnimationFrame(tick) })()`)
    for (let index = 0; index < 20; index++) {
      await page.evaluate(`window.longDelta('\\n\\n${"Another streamed paragraph. ".repeat(3)}')`)
      await Bun.sleep(35)
    }
    await Bun.sleep(150)
    const following = await page.evaluate(`(() => { window.sampling=false; return window.samples })()`, decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, top: (decodeNumber)(record["top"]), gap: (decodeNumber)(record["gap"]) } }))
    expect(following.length).toBeGreaterThan(20)
    expect(Math.max(...following.map((sample) => sample.gap))).toBeLessThanOrEqual(2)
    expect(following.every((sample, index) => index === 0 || sample.top >= following[index - 1]!.top - 0.5)).toBe(true)

    await page.evaluate(`(() => { const root=document.querySelector('.workspace__scroll'); root.dispatchEvent(new WheelEvent('wheel',{bubbles:true,deltaY:-300})); root.scrollTop=root.scrollHeight-root.clientHeight-700 })()`)
    await Bun.sleep(300)
    await page.evaluate(`(() => { const root=document.querySelector('.workspace__scroll'); const bounds=root.getBoundingClientRect(); const row=[...document.querySelectorAll('[data-message-id]')].find(item=>item.getBoundingClientRect().bottom>bounds.top+20); window.anchorRow=row; window.anchorBase=row.getBoundingClientRect().top; window.samples=[]; window.sampling=true; const tick=()=>{ if(!window.sampling) return; window.samples.push(window.anchorRow.getBoundingClientRect().top); requestAnimationFrame(tick) }; requestAnimationFrame(tick) })()`)
    for (let index = 0; index < 20; index++) {
      await page.evaluate(`window.longDelta('\\n\\n${"Streaming while scrolled up. ".repeat(3)}')`)
      await Bun.sleep(35)
    }
    await Bun.sleep(150)
    const away = await page.evaluate(`(() => { window.sampling=false; return { samples: window.samples, base: window.anchorBase, same: window.anchorRow.isConnected } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, samples: (decodeArray(decodeNumber))(record["samples"]), base: (decodeNumber)(record["base"]), same: (decodeBoolean)(record["same"]) } })
    expect(away.same).toBe(true)
    expect(away.samples.length).toBeGreaterThan(20)
    expect(Math.max(...away.samples.map((top) => Math.abs(top - away.base)))).toBeLessThanOrEqual(1)

    await page.evaluate(`(() => { const root=document.querySelector('.workspace__scroll'); root.dispatchEvent(new WheelEvent('wheel',{bubbles:true,deltaY:-300})); root.scrollTop=100; })()`)
    await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))`)
    await page.evaluate(`(() => { const root=document.querySelector('.workspace__scroll'); const bounds=root.getBoundingClientRect(); const row=[...document.querySelectorAll('[data-message-id]')].find(item=>item.getBoundingClientRect().bottom>bounds.top+20); window.anchorRow=row; window.anchorBase=row.getBoundingClientRect().top; window.samples=[]; window.sampling=true; const tick=()=>{ if(!window.sampling) return; window.samples.push(window.anchorRow.getBoundingClientRect().top); requestAnimationFrame(tick) }; requestAnimationFrame(tick) })()`)
    await wait(page, `document.querySelector('.transcript-navigation__beginning') !== null`)
    await Bun.sleep(150)
    const prepended = await page.evaluate(`(() => { window.sampling=false; return { samples: window.samples, base: window.anchorBase, same: window.anchorRow.isConnected, prompts: document.querySelectorAll('.transcript-navigation__tick').length, mounted: document.querySelectorAll('[data-message-id]').length } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, samples: (decodeArray(decodeNumber))(record["samples"]), base: (decodeNumber)(record["base"]), same: (decodeBoolean)(record["same"]), prompts: (decodeNumber)(record["prompts"]), mounted: (decodeNumber)(record["mounted"]) } })
    expect(prepended.prompts).toBe(200)
    expect(prepended.same).toBe(true)
    expect(prepended.mounted).toBeLessThanOrEqual(60)
    expect(Math.max(...prepended.samples.map((top) => Math.abs(top - prepended.base)))).toBeLessThanOrEqual(1)
  } finally { await page.close() }
}, 40_000)

test("a 150-Session window mounts bounded rows and keeps the reader anchored while paging both ways", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(1440, 900)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=sessions&inventoryCount=14501&pageRows=200`)
    await wait(page, `window.remoteInventoryReport?.().rows === 200 && document.querySelectorAll('.sessions-table__row').length > 0`)
    const table = '.sessions-table[role="table"][aria-label="Sessions"]'
    const readWindow = () => page.evaluate(`(() => {
      const table = document.querySelector('${table}')
      const rows = [...table.querySelectorAll('[role="row"]')]
      return {
        mounted: rows.length,
        count: Number(table.getAttribute('aria-rowcount')),
        headers: table.querySelectorAll('[role="columnheader"]').length,
        indexes: rows.slice(0, 2).map(row => Number(row.getAttribute('aria-rowindex'))),
      }
    })()`, (value: unknown) => {
      const record = decodeRecord(value)
      return { mounted: decodeNumber(record["mounted"]), count: decodeNumber(record["count"]), headers: decodeNumber(record["headers"]), indexes: decodeArray(decodeNumber)(record["indexes"]) }
    })
    const initial = await readWindow()
    expect(initial.mounted).toBeGreaterThan(0)
    expect(await page.evaluate(`document.querySelectorAll('.sessions-table__row[data-enter]').length`, decodeNumber)).toBeGreaterThan(0)
    expect(initial.mounted).toBeLessThanOrEqual(50)
    expect(initial).toMatchObject({ count: 200, headers: 0, indexes: [1, 2] })

    const anchored = async (setup: string, trigger: string) => {
      const before = await page.evaluate(`(() => { const report = window.remoteInventoryReport(); return report.rows + ':' + report.firstListed })()`)
      await page.evaluate(`(() => { const root=document.querySelector('.workspace__scroll'); ${setup} })()`)
      await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))`)
      await page.evaluate(`(() => { const root=document.querySelector('.workspace__scroll'); const bounds=root.getBoundingClientRect(); const row=[...document.querySelectorAll('.sessions-table__row')].find(item=>item.getBoundingClientRect().top>=bounds.top); window.anchorRow=row; window.anchorBase=row.getBoundingClientRect().top; window.samples=[]; window.sampling=true; const tick=()=>{ if(!window.sampling) return; window.samples.push(window.anchorRow.getBoundingClientRect().top); requestAnimationFrame(tick) }; requestAnimationFrame(tick); ${trigger} })()`)
      await wait(page, `(() => { const report = window.remoteInventoryReport(); return report.rows + ':' + report.firstListed !== ${JSON.stringify(before)} })()`)
      await Bun.sleep(250)
      const result = await page.evaluate(`(() => { window.sampling=false; return { samples: window.samples, base: window.anchorBase, same: window.anchorRow.isConnected, mounted: document.querySelectorAll('.sessions-table__row').length, rows: window.remoteInventoryReport().rows } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, samples: (decodeArray(decodeNumber))(record["samples"]), base: (decodeNumber)(record["base"]), same: (decodeBoolean)(record["same"]), mounted: (decodeNumber)(record["mounted"]), rows: (decodeNumber)(record["rows"]) } })
      expect((await readWindow()).count).toBe(result.rows)
      return result
    }
    for (let step = 0; step < 4; step++) {
      const forward = await anchored(`root.scrollTop=root.scrollHeight-root.clientHeight-100`, `root.dispatchEvent(new WheelEvent('wheel',{deltaY:250,bubbles:true}))`)
      expect(forward.same).toBe(true)
      expect(forward.mounted).toBeLessThanOrEqual(50)
      expect(Math.max(...forward.samples.map((top) => Math.abs(top - forward.base)))).toBeLessThanOrEqual(1)
    }
    const backward = await anchored(`root.scrollTop=100`, `root.dispatchEvent(new WheelEvent('wheel',{deltaY:-250,bubbles:true}))`)
    expect(backward.same).toBe(true)
    expect(backward.mounted).toBeLessThanOrEqual(50)
    expect(Math.max(...backward.samples.map((top) => Math.abs(top - backward.base)))).toBeLessThanOrEqual(1)

    await page.evaluate(`(() => {
      const search = document.querySelector('.sessions-page input[type="search"]')
      search.focus()
      search.value = 'Inventory Session 0'
      search.dispatchEvent(new InputEvent('input', { bubbles: true }))
    })()`)
    await wait(page, `window.remoteInventoryReport().rows === 1 && document.querySelector('${table} [data-session-id="ses_inventory_0"]')`)
    expect(await readWindow()).toEqual({ mounted: 1, count: 1, headers: 0, indexes: [1] })
  } finally { await page.close() }
}, 60_000)

const denseReport = [
  "# Session report", "", "Summary with [documentation](https://example.org/guide), `status` and ภาษาไทย.", "",
  "The selected result keeps its original order.", "", "## Checks", "", "- First result", "- Second result", "  - Nested detail", "", "### Evidence", "",
  "1. Verify `render()`", "2. Read output", "", "```ts", "const total = 125", "return total", "```", "",
  "| Stage | Result |", "| --- | ---: |", "| Layout | 125 |", "| Focus | 17 |",
].join("\n")

for (const width of [1440, 390]) for (const theme of ["light", "dark"]) for (const scale of [1, 1.5]) {
  test(`dense Focus report and author attribution at ${width} ${theme} scale ${scale}`, async () => {
    const page = await browser!.openPage()
    try {
      if (width === 390) await page.setMobileViewport(width, 1550)
      if (width === 1440) await page.setViewport(width, 1300)
      await page.setReducedMotion(theme === "dark")
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&sessionView=focus&team=two&responseProbe=1&theme=${theme}`)
      await wait(page, `window.remoteOperationReport?.().operations['session.snapshot'] >= 1 && document.querySelector('${width === 390 ? ".phone-transcript" : ".conversation-pane"}')`)
      const messages = [
        { id: "sent", type: "user", text: "Review the report", time: { created: 1, consumed: 2 } },
        { id: "report", type: "assistant", agent: "analyst", content: [{ type: "text", text: denseReport }], time: { created: 3, completed: 4 } },
        { id: "notice", type: "system", text: "Report saved", time: { created: 5 } },
        { id: "steer", type: "user", text: "Check the totals", metadata: { inputOrigin: "direct", dotsInput: { origin: "dots-native", delivery: "steer" } }, time: { created: 6 } },
      ]
      await page.evaluate(`document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); document.querySelector('.fixture').style.height='100dvh'; document.documentElement.style.zoom='${scale}'; window.responseSnapshot(${JSON.stringify(messages)}, [], false)`)
      const phone = width === 390
      const bubble = phone ? ".phone-prompt__bubble" : ".transcript-message__bubble"
      await wait(page, `!!document.querySelector('[data-message-id="report"] table td') && !!document.querySelector('[data-message-id="sent"] ${bubble}')`)
      await page.evaluate(`document.fonts.ready.then(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))`)
      const metrics = await page.evaluate(`(() => {
        const md = document.querySelector('[data-message-id="report"] .transcript-md'), user = document.querySelector('[data-message-id="sent"] ${phone ? ".phone-prompt" : "article"}'), bubble = user.querySelector('${bubble}')
        const style = s => getComputedStyle(md.querySelector(s)), size = s => parseFloat(style(s).fontSize)
        return { dpr: devicePixelRatio, zoom: getComputedStyle(document.documentElement).zoom, visual: visualViewport.scale, theme: document.documentElement.dataset.theme,
          h1: size('[aria-level="1"]'), h2: size('[aria-level="2"]'), h3: size('[aria-level="3"]'), body: size('p'), link: size('a'), inline: size('p code'), block: size('pre code'), cell: size('td'),
          line: parseFloat(style('p').lineHeight), paragraph: parseFloat(style('p').marginBottom), item: parseFloat(style('li').marginTop), height: md.offsetHeight,
          badge: bubble.innerText.includes('YOU'), attribution: user.ariaLabel, padding: getComputedStyle(bubble.querySelector('${phone ? "p" : ".transcript-message__bubble-text"}')).paddingRight,
          receipt: !!user.querySelector('${phone ? "[role=status]" : ".transcript-message__receipt"}'), copy: !!user.closest('[data-message-id]').querySelector('${phone ? "[data-message-menu]" : ".transcript-message__copy"}'),
          steer: document.querySelector('[data-message-id="steer"] ${phone ? ".phone-prompt strong span" : ".transcript-message__steer"}')?.textContent, system: document.querySelector('[data-message-id="notice"]')?.textContent,
          agent: document.querySelector('[data-message-id="report"] ${phone ? ".phone-reply__by > span:not(.phone-mark)" : ".transcript-message__agent"}')?.textContent, overflow: md.scrollWidth > md.clientWidth + 1 }
      })()`, decodeRecord)
      const output = process.env.YCODING_WEB_CAPTURE_DIR
      if (output) {
        const stem = `${output}/report-${width}-${theme}-${scale}`
        const fonts = await page.platformFonts('[data-message-id="report"] .transcript-md p')
        await Bun.write(`${stem}.json`, JSON.stringify({ ...metrics, fonts }, null, 2))
        await Bun.write(`${stem}.png`, Buffer.from(await page.screenshot(), "base64"))
      }
      expect(metrics).toMatchObject({ h1: 20, h2: 18, h3: 16, body: phone ? 16.5 : 14, line: phone ? 23 : 22, link: phone ? 16.5 : 14, inline: 13, block: 13, cell: phone ? 16.5 : 14, badge: false, attribution: "You", padding: "0px", receipt: true, copy: true, steer: "Steer", overflow: false })
      expect(metrics.system).toContain("Report saved")
      expect(metrics.agent).toContain("Analyst")
      if (phone) {
        await page.evaluate(`document.querySelector('[data-message-id="sent"] [data-message-menu]').click()`)
        await wait(page, `!!document.querySelector('dialog:modal [aria-label="Copy message"]:enabled')`)
        expect(await page.evaluate(`document.querySelectorAll('dialog:modal [aria-label="Copy message"]').length`)).toBe(1)
      }
    } finally { await page.close() }
  }, 30_000)
}

for (const width of [1440, 390]) for (const theme of ["light", "dark"]) for (const reduced of [false, true]) {
  test(`${width === 390 ? "Run details and Stop keep the phone editor stationary" : "processing halo stays outside the stationary composer"} at ${width} ${theme} reduced ${reduced}`, async () => {
    const page = await browser!.openPage()
    try {
      if (width === 390) await page.setMobileViewport(width, 844)
      if (width === 1440) await page.setViewport(width, 1000)
      await page.setReducedMotion(reduced)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&sessionView=focus&team=two&responseProbe=1&theme=${theme}`)
      await wait(page, `window.remoteOperationReport?.().operations['session.snapshot'] >= 1 && document.querySelector('${width === 390 ? ".phone-transcript" : ".conversation-pane"}')`)
      const messages = [{ id: "prompt", type: "user", text: "Review the layout", time: { created: 1, consumed: 2 } }]
      const update = (running: boolean) => page.evaluate(`window.responseSnapshot(${JSON.stringify(messages)}, [], ${running})`)
      await page.evaluate(`document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); document.querySelector('.fixture').style.height='100dvh'`)
      await update(true)
      if (width === 390) {
        await wait(page, `!!document.querySelector('.phone-compose__run') && !!document.querySelector('.transcript-activity__live')`)
        await page.evaluate(`document.fonts.ready.then(() => { window.editor = document.querySelector('.composer__input'); window.editor.focus({preventScroll:true}) })`)
        await wait(page, `!document.querySelector('.phone-compose__run')`)
        const bounds = await page.evaluate(`(async () => {
          const card = document.querySelector('.phone-compose__row'), run = document.querySelector('.phone__header [aria-label="Run details"]')
          const result = []
          for (let i=0; i<5; i++) {
            await new Promise(resolve => requestAnimationFrame(resolve))
            const b = run.getBoundingClientRect(), box = card.getBoundingClientRect()
            result.push({bounds:[box.x,box.y,box.width,box.height], focus: document.activeElement === window.editor, hit: run.contains(document.elementFromPoint(b.x + b.width/2,b.y + b.height/2)), target: b.width >= 44 && b.height >= 44, overflow: [document.documentElement, document.querySelector('.phone'), document.querySelector('.phone__scroll'), card].some(el => el.scrollWidth > el.clientWidth + 1), halo: !!document.querySelector('.composer-glow'), loops: card.getAnimations({subtree:true}).filter(a=>a.effect.getTiming().iterations===Infinity).length})
          }
          return result
        })()`, decodeArray(decodeRecord))
        expect(bounds.length).toBe(5)
        for (const frame of bounds) expect(frame).toEqual({bounds: bounds[0]!.bounds, focus:true, hit:true, target:true, overflow:false, halo:false, loops:0})
        const output = process.env.YCODING_WEB_CAPTURE_DIR
        if (output) await Bun.write(`${output}/run-${width}-${theme}-${reduced}.png`, Buffer.from(await page.screenshot(), "base64"))
        await page.evaluate(`document.querySelector('.phone__header [aria-label="Run details"]').click()`)
        await wait(page, `!!document.querySelector('dialog:modal [aria-label="Stop run"]:enabled')`)
        await page.evaluate(`document.querySelector('dialog:modal [aria-label="Stop run"]').click()`)
        await wait(page, `document.activeElement?.matches('.pd-confirm [data-cancel]')`)
        expect(await page.evaluate(`window.remoteOperationReport().operations['session.interrupt'] ?? 0`)).toBe(0)
        const stop = await page.evaluate(`(() => { const b=document.querySelector('.pd-confirm button[data-tone="danger"]:enabled'); b.scrollIntoView({block:'nearest',behavior:'instant'}); const r=b.getBoundingClientRect(); return [r.x+r.width/2,r.y+r.height/2,r.width,r.height] })()`, decodeArray(decodeNumber))
        expect(stop[2]!).toBeGreaterThanOrEqual(44)
        expect(stop[3]!).toBeGreaterThanOrEqual(44)
        await page.mouse("mousePressed", stop[0]!, stop[1]!)
        await page.mouse("mouseReleased", stop[0]!, stop[1]!)
        await wait(page, `window.remoteOperationReport().operations['session.interrupt'] === 1`)
        await update(false)
        await wait(page, `window.responseStatus() === 'idle' && document.querySelector('.phone-compose__run')?.textContent.includes('Agent running')`)
        expect(await page.evaluate(`document.querySelector('.transcript-activity__live')?.textContent.trim()`)).toBe("Background")
        expect(await page.evaluate(`['session.subagent.cancel','session.team.shell.control'].map(name => window.remoteOperationReport().operations[name] ?? 0)`)).toEqual([0, 0])
        await page.evaluate(`window.remoteTeamControl.settled()`)
        await wait(page, `document.querySelector('.composer__input') === window.editor && !document.querySelector('.composer-glow, .transcript-activity__live, .pd-confirm')`)
        expect(await page.evaluate(`window.remoteOperationReport().operations['session.interrupt']`)).toBe(1)
        return
      }
      await wait(page, `document.querySelector('.composer-glow') && document.querySelector('.mini-composer__interrupt:enabled')`)
      await page.evaluate(`document.fonts.ready.then(() => document.querySelector('.composer__input').focus({preventScroll:true}))`)
      const output = process.env.YCODING_WEB_CAPTURE_DIR
      const stem = `${output}/halo-${width}-${theme}-${reduced ? "static" : "motion"}`
      await page.evaluate(`Promise.allSettled(document.querySelector('.composer').getAnimations({subtree:true}).filter(a => a.effect.getTiming().iterations === 1).map(a => a.finished))`)
      const frames = []
      for (const ms of [0, 1000, 2000, 3000, 4000]) {
        const result = await page.evaluate(`(async () => {
          const glow = document.querySelector('.composer-glow'), stop = document.querySelector('.mini-composer__interrupt')
          for (const animation of glow.getAnimations({subtree:true})) { animation.pause(); animation.currentTime = animation.effect.getTiming().iterations === Infinity ? ${ms} : 1000 }
          await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
          const bounds = stop.getBoundingClientRect(), x = bounds.x + bounds.width / 2, y = bounds.y + bounds.height / 2
          const card = document.querySelector('.composer__body').getBoundingClientRect()
          const overflow = ['html', '.workspace__main', '.workspace__scroll', '.composer__body'].filter(selector => {
            const node = document.querySelector(selector)
            return node.scrollWidth > node.clientWidth + 1
          })
          return { card: [card.x,card.y,card.width,card.height], overflow, x,y, hit: stop.contains(document.elementFromPoint(x,y)), focus: document.activeElement.matches('.composer__input'), halo: JSON.stringify([getComputedStyle(glow, '::after').boxShadow, glow.getBoundingClientRect().toJSON()]), ring: getComputedStyle(glow).getPropertyValue('--yc-orbit-angle').trim(), moving: glow.getAnimations({subtree:true}).length, travel: !!glow.querySelector('.composer-glow__ring'), motion: glow.getAnimations({subtree:true}).length }
        })()`, decodeRecord)
        frames.push(result)
        if (output) await Bun.write(`${stem}-${ms}.png`, Buffer.from(await page.screenshot(), "base64"))
      }
      if (output) await Bun.write(`${stem}.json`, JSON.stringify(frames))
      const initial = frames[0]!
      if (width === 1440 && theme === "dark" && !reduced) {
        await page.evaluate(`document.documentElement.dataset.animations = 'off'`)
        await wait(page, `document.querySelector('.composer-glow').getAnimations({subtree:true}).length === 0`)
        const still = await page.screenshot()
        if (output) await Bun.write(`${stem}-off.png`, Buffer.from(still, "base64"))
        const lift = await page.evaluate(`(async () => {
          const card = document.querySelector('.composer__body').getBoundingClientRect()
          const bitmap = await createImageBitmap(new Blob([Uint8Array.fromBase64('${still}')], { type: 'image/png' }))
          const context = new OffscreenCanvas(bitmap.width, bitmap.height).getContext('2d')
          context.drawImage(bitmap, 0, 0)
          bitmap.close()
          const sample = x => context.getImageData(x, card.y + card.height / 2, 1, 1).data.slice(0, 3)
          return [card.left, card.right].map((edge, index) => {
            const direction = index === 0 ? -1 : 1
            const near = sample(edge + direction * 24), far = sample(edge + direction * 72)
            return Math.max(...Array.from(near, (channel, i) => channel - far[i]))
          })
        })()`, decodeArray(decodeNumber))
        for (const end of lift) expect(end).toBeGreaterThanOrEqual(24)
      }
      await page.mouse("mousePressed", decodeNumber(initial.x), decodeNumber(initial.y))
      await page.mouse("mouseReleased", decodeNumber(initial.x), decodeNumber(initial.y))
      await wait(page, `window.remoteOperationReport().operations['session.interrupt'] === 1`)
      await update(false)
      await wait(page, `!document.querySelector('.composer-glow, .mini-composer__interrupt')`)
      if (output) await Bun.write(`${stem}-idle.png`, Buffer.from(await page.screenshot(), "base64"))
      for (const frame of frames) expect(frame).toMatchObject({ card: initial.card, overflow: [], hit: true, focus: true, travel: false })
      expect(new Set(frames.map(frame => frame.halo)).size).toBe(1)
      expect(String(initial.halo)).not.toContain('["none"')
      expect(new Set(frames.map(frame => frame.ring)).size > 1).toBe(!reduced)
      expect(frames.map(frame => frame.moving)).toEqual(Array(5).fill(reduced ? 0 : 1))
      if (reduced) expect(initial.motion).toBe(0)
    } finally { await page.close() }
  }, 30_000)
}

test("processing halo stays off when a running Board has pending gates", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=permission-guardrail-form-requests-1440&sessionView=board&details=folded&theme=dark`)
    await wait(page, `document.querySelector('.board-sheet[data-kind="gate"] .request') && document.querySelector('.composer__body')`)
    await page.evaluate(`window.responseSnapshot([{id:'prompt',type:'user',text:'Review the layout',time:{created:1,consumed:2}}], [], true)`)
    await wait(page, `document.querySelector('.board-sheet[data-kind="gate"] .request') && document.querySelector('.mini-composer__interrupt')`)
    expect(await page.evaluate(`document.querySelector('.composer-glow') === null`)).toBe(true)
    const output = process.env.YCODING_WEB_CAPTURE_DIR
    if (output) await Bun.write(`${output}/halo-gated.png`, Buffer.from(await page.screenshot(), "base64"))
  } finally { await page.close() }
}, 30_000)
