import { afterAll, beforeAll, expect, test } from "bun:test"
import { launchBrowser, decodeArray, decodeBoolean, decodeNumber, decodeRecord, decodeString } from "./cdp"

const port = 4471
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined
beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], { cwd: import.meta.dir.replace(/\/verify$/, ""), env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore", stderr: "ignore" })
  for (let index = 0; index < 60 && !(await ready()); index++) await Bun.sleep(100)
  if (!(await ready())) throw new Error("Vite did not start")
  browser = await launchBrowser(browserPath, 390, 844)
})
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

test("the hide control sits above the draft card, clear of the draft, and an open keyboard lifts the composer by the shell inset", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
    await wait(page, `document.querySelector('.mini-composer__mount .composer__dock-toggle') !== null`)
    await page.evaluate(`document.documentElement.dataset.theme = "dark"; localStorage.removeItem('ycoding.remote.composer-collapsed'); window.composerSetDraft('ses_fixture', ${JSON.stringify("Keep the draft clear of the hide control. ".repeat(12))})`)
    for (const viewport of [{ width: 390, height: 844 }, { width: 820, height: 1180 }]) {
      await page.setViewport(viewport.width, viewport.height)
      const boxes = await page.evaluate(`(() => { const toggle=document.querySelector('.mini-composer__mount .composer__dock-toggle').getBoundingClientRect(); const capsule=document.querySelector('.mini-composer__mount .composer__row').getBoundingClientRect(); const field=document.querySelector('.mini-composer__mount .composer__input').getBoundingClientRect(); return { toggleTop:toggle.top, capsuleBottom:capsule.bottom, fieldBottom:field.bottom, toggleBottom:toggle.bottom, cardTop:document.querySelector('.mini-composer__mount .composer__body').getBoundingClientRect().top, fieldTop:field.top }; })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, toggleTop: (decodeNumber)(record["toggleTop"]), capsuleBottom: (decodeNumber)(record["capsuleBottom"]), fieldBottom: (decodeNumber)(record["fieldBottom"]), toggleBottom: (decodeNumber)(record["toggleBottom"]), cardTop: (decodeNumber)(record["cardTop"]), fieldTop: (decodeNumber)(record["fieldTop"]) } })
      expect(boxes.toggleBottom).toBeLessThanOrEqual(boxes.cardTop + 0.5)
      expect(boxes.toggleBottom).toBeLessThanOrEqual(boxes.fieldTop + 0.5)
      await page.evaluate(`document.querySelector('.mini-composer__mount .composer__dock-toggle').click()`)
      await wait(page, `document.querySelector('.mini-composer__mount .composer--collapsed') !== null`)
      const handle = await page.evaluate(`document.querySelector('.mini-composer__mount .composer__dock').getBoundingClientRect().height`)
      expect(handle).toBeLessThanOrEqual(52)
      expect(handle).toBeGreaterThanOrEqual(44)
      const announcementDisplay = await page.evaluate(`getComputedStyle(document.querySelector('.mini-composer__mount .composer--collapsed .session-status__announce')).display`)
      expect(announcementDisplay).not.toBe("none")
      await page.evaluate(`document.querySelector('.mini-composer__mount .composer__dock-toggle').click()`)
      await wait(page, `document.querySelector('.mini-composer__mount .composer--collapsed') === null`)
    }
    await page.setViewport(390, 844)
    await page.setColorScheme("dark")
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=conversation-workspace-1440`)
    await wait(page, `document.querySelector('.composer-resident .composer__input') !== null`)
    const before = await page.evaluate(`document.querySelector('.composer-resident .composer').getBoundingClientRect().bottom`, decodeNumber)
    expect(await page.evaluate(`document.querySelector('.bottom-nav') === null && document.querySelectorAll('.top-bar').length === 1`)).toBe(true)
    const appBottomBefore = await page.evaluate(`document.querySelector('.app').getBoundingClientRect().bottom`, decodeNumber)
    await page.evaluate(`const app=document.querySelector('.app'); app.setAttribute('data-keyboard-open',''); app.style.setProperty('--yc-keyboard-inset','280px')`)
    const lifted = await page.evaluate(`(() => { const node=document.querySelector('.composer-resident .composer'); const style=getComputedStyle(node); return { margin:style.marginBlockEnd, padding:style.paddingBlockEnd, bottom:node.getBoundingClientRect().bottom, appBottom:document.querySelector('.app').getBoundingClientRect().bottom, topBars:document.querySelectorAll('.top-bar').length }; })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, margin: (decodeString)(record["margin"]), padding: (decodeString)(record["padding"]), bottom: (decodeNumber)(record["bottom"]), appBottom: (decodeNumber)(record["appBottom"]), topBars: (decodeNumber)(record["topBars"]) } })
    expect(lifted.margin).toBe("280px")
    expect(Number.parseFloat(lifted.padding)).toBeLessThan(16)
    expect(lifted.topBars).toBe(1)
    expect(Math.abs(lifted.appBottom - appBottomBefore)).toBeLessThanOrEqual(1)
    expect(lifted.appBottom - lifted.bottom).toBeGreaterThan(270)
    expect(lifted.appBottom - lifted.bottom).toBeLessThan(290)
    expect(before - lifted.bottom).toBeGreaterThan(270)
    expect(before - lifted.bottom).toBeLessThan(290)
  } finally { await page.close() }
})

for (const viewport of [{ width: 390, height: 844, inset: 424 }, { width: 390, height: 844, inset: 280 }, { width: 320, height: 700, inset: 280 }]) {
  for (const state of ["plain", "prediction", "attachment", "upload", "catalog-error", "jump"] as const) {
    test(`keyboard-open ${state} controls fit at ${viewport.width}×${viewport.height} with ${viewport.inset}px occlusion`, async () => {
      const page = await browser!.openPage()
      try {
        await page.setViewport(viewport.width, viewport.height)
        await page.setCoarsePointer(true)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=conversation-workspace-1440`)
        await wait(page, `document.querySelector('.composer-resident .composer__input') !== null`)
        await page.evaluate(`(() => {
          document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove();
          const fixture=document.querySelector('.fixture'); fixture.style.height='100dvh'; fixture.style.minHeight='0'; fixture.style.overflow='hidden';
          localStorage.removeItem('ycoding.remote.composer-collapsed');
          const toggle=document.querySelector('.composer-resident .composer__dock-toggle'); if(toggle.getAttribute('aria-expanded') === 'false') toggle.click();
        })()`)
        if (state === "attachment") {
          await page.evaluate(`(() => { const input=document.querySelector('.composer-resident input[type=file]'); const transfer=new DataTransfer(); for(const name of ['very-long-attachment-filename-for-keyboard-layout-check.txt', 'second-note.txt']) transfer.items.add(new File(['Keyboard attachment'], name, { type:'text/plain' })); input.files=transfer.files; input.dispatchEvent(new Event('change', { bubbles:true })); })()`)
          await wait(page, `document.querySelectorAll('.composer-resident .composer__attachment').length === 2`)
        } else if (state !== "plain" && state !== "jump") {
          await page.evaluate(`window.remoteComposerState(${JSON.stringify(state)})`)
          const selector = state === "prediction" ? ".composer__use-prediction" : state === "upload" ? ".composer__upload" : ".composer__catalog-status"
          await wait(page, `document.querySelector('.composer-resident ${selector}') !== null`)
        }
        await page.evaluate(`(() => {
          const stub=Object.assign(new EventTarget(), { height:${viewport.height - viewport.inset}, width:${viewport.width}, offsetTop:0, offsetLeft:0, scale:1, pageTop:0, pageLeft:0 });
          Object.defineProperty(window, 'visualViewport', { configurable:true, value:stub }); window.dispatchEvent(new Event('resize'));
        })()`)
        if (state === "jump") {
          const reader = await page.evaluate(`(() => { const rect=document.querySelector('.workspace__scroll').getBoundingClientRect(), composer=document.querySelector('.composer-resident .composer').getBoundingClientRect(); return { x:rect.left+3, y:(rect.top+Math.min(rect.bottom, composer.top))/2 }; })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, x: (decodeNumber)(record["x"]), y: (decodeNumber)(record["y"]) } })
          await page.wheel(reader.x, reader.y, 0, -600)
          await wait(page, `document.querySelector('.conversation-jump-slot .transcript-navigation__controls--visible [aria-label="Jump to latest"]') !== null`)
        }
        await page.evaluate(settleJumpControls)
        expect(await page.evaluate(runningJumpAnimations, decodeNumber)).toBe(0)
        const geometry = await page.evaluate(keyboardGeometry(), decodeKeyboardGeometry)
        if (state === "attachment") {
          expect(geometry.attachmentCount).toBe(2)
          expect(geometry.attachmentProblems, JSON.stringify(geometry)).toEqual([])
        }
        expect(geometry.voiceMounted, JSON.stringify(geometry)).toBe(true)
        expect(geometry.voiceVisible, JSON.stringify(geometry)).toBe(true)
        expect(geometry.bottom, JSON.stringify(geometry)).toBeLessThanOrEqual(viewport.height - viewport.inset + 1)
        if (viewport.width >= 360) expect(geometry.toggleBottom, JSON.stringify(geometry)).toBeLessThanOrEqual(geometry.cardTop + 0.5)
        expect(geometry.scrollContainer).toBe(false)
        expect(geometry.smallTargets, JSON.stringify(geometry)).toEqual([])
        expect(geometry.overlaps, JSON.stringify(geometry)).toEqual([])
        expect(geometry.coveredTargets, JSON.stringify(geometry)).toEqual([])
      } finally { await page.close() }
    }, 15_000)
  }
}

for (const width of [320, 390, 1440]) test(`${width}px composer rail clears the thumbnail and upload label`, async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(width, 900)
    await page.setCoarsePointer(width < 768)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=conversation-workspace-1440&theme=dark`)
    await wait(page, `document.querySelector('.composer-resident .composer__input') !== null`)
    await page.evaluate(`(async () => {
      const input = document.querySelector('.composer-resident input[type=file]')
      const image = await new Promise(resolve => document.createElement('canvas').toBlob(resolve))
      const transfer = new DataTransfer()
      transfer.items.add(new File([image], 'image.png', {type:'image/png'}))
      input.files = transfer.files
      input.dispatchEvent(new Event('change', {bubbles:true}))
    })()`)
    await wait(page, `document.querySelector('.composer-resident .composer__attachment img') !== null`)
    await page.evaluate(`window.remoteComposerState('upload')`)
    await wait(page, `document.querySelector('.composer-resident .composer__upload') !== null`)
    const overlaps = await page.evaluate(`(() => {
      const body = document.querySelector('.composer-resident .composer__body')
      const rail = getComputedStyle(body, '::before')
      const right = body.getBoundingClientRect().left + body.clientLeft + parseFloat(rail.left) + parseFloat(rail.width)
      return ['.composer__input', '.composer__attachment', '.composer__attachment img', '.composer__upload span'].filter(selector => body.closest('.composer__row').querySelector(selector).getBoundingClientRect().left <= right)
    })()`, decodeArray(decodeString))
    expect(overlaps).toEqual([])
  } finally { await page.close() }
}, 15000)

test("closed-keyboard attachment chips truncate long filenames within phone viewports", async () => {
  const files = ["notes.txt", "very-long-attachment-filename-to-exercise-truncation-and-multiple-files.txt"]
  for (const width of [390, 320]) {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, 844)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&acceptedPreview=1&theme=light`)
      await wait(page, `document.querySelector('.composer-resident .composer__input') !== null`)
      await page.evaluate(`(() => {
        const toggle=document.querySelector('.composer-resident .composer__dock-toggle'); if(toggle.getAttribute('aria-expanded') === 'false') toggle.click();
        const input=document.querySelector('.composer-resident input[type=file]'); const transfer=new DataTransfer();
        for(const name of ${JSON.stringify(files)}) transfer.items.add(new File(['Attachment boundary'], name, { type:'text/plain' }));
        input.files=transfer.files; input.dispatchEvent(new Event('change', { bubbles:true }));
      })()`)
      await wait(page, `document.querySelectorAll('.composer-resident .composer__attachment').length === 2`)
      expect(await page.evaluate(`document.querySelector('.app').hasAttribute('data-keyboard-open') || document.documentElement.hasAttribute('data-keyboard-open')`)).toBe(false)
      const attachments = await page.evaluate(`Array.from(document.querySelectorAll('.composer-resident .composer__attachment')).map(chip=>{
        const name=chip.querySelector('.composer__attachment-name'); const size=chip.querySelector('.composer__attachment-size'); const remove=chip.querySelector('button');
        const bounds=node=>{const rect=node.getBoundingClientRect(); return {left:rect.left,right:rect.right,width:rect.width,height:rect.height,scrollWidth:node.scrollWidth,clientWidth:node.clientWidth}};
        const style=getComputedStyle(name); const rect=remove.getBoundingClientRect();
        return {filename:name.textContent,chip:bounds(chip),name:bounds(name),size:bounds(size),remove:bounds(remove),nameStyle:{overflow:style.overflow,textOverflow:style.textOverflow,whiteSpace:style.whiteSpace},reachable:remove.contains(document.elementFromPoint(rect.left+rect.width/2,rect.top+rect.height/2))};
      })`, decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, filename: (decodeString)(record["filename"]), chip: ((value: unknown) => { const record = decodeRecord(value); return { ...record, left: (decodeNumber)(record["left"]), right: (decodeNumber)(record["right"]), width: (decodeNumber)(record["width"]), height: (decodeNumber)(record["height"]), scrollWidth: (decodeNumber)(record["scrollWidth"]), clientWidth: (decodeNumber)(record["clientWidth"]) } })(record["chip"]), name: ((value: unknown) => { const record = decodeRecord(value); return { ...record, left: (decodeNumber)(record["left"]), right: (decodeNumber)(record["right"]), width: (decodeNumber)(record["width"]), height: (decodeNumber)(record["height"]), scrollWidth: (decodeNumber)(record["scrollWidth"]), clientWidth: (decodeNumber)(record["clientWidth"]) } })(record["name"]), size: ((value: unknown) => { const record = decodeRecord(value); return { ...record, left: (decodeNumber)(record["left"]), right: (decodeNumber)(record["right"]), width: (decodeNumber)(record["width"]), height: (decodeNumber)(record["height"]), scrollWidth: (decodeNumber)(record["scrollWidth"]), clientWidth: (decodeNumber)(record["clientWidth"]) } })(record["size"]), remove: ((value: unknown) => { const record = decodeRecord(value); return { ...record, left: (decodeNumber)(record["left"]), right: (decodeNumber)(record["right"]), width: (decodeNumber)(record["width"]), height: (decodeNumber)(record["height"]), scrollWidth: (decodeNumber)(record["scrollWidth"]), clientWidth: (decodeNumber)(record["clientWidth"]) } })(record["remove"]), nameStyle: ((value: unknown) => { const record = decodeRecord(value); return { ...record, overflow: (decodeString)(record["overflow"]), textOverflow: (decodeString)(record["textOverflow"]), whiteSpace: (decodeString)(record["whiteSpace"]) } })(record["nameStyle"]), reachable: (decodeBoolean)(record["reachable"]) } }))
      expect(attachments.map((item) => item.filename)).toEqual(files)
      for (const item of attachments) {
        for (const box of [item.chip, item.name, item.size, item.remove]) {
          expect(box.left, JSON.stringify({ width, item })).toBeGreaterThanOrEqual(0)
          expect(box.right, JSON.stringify({ width, item })).toBeLessThanOrEqual(width)
        }
        expect(item.chip.scrollWidth).toBeLessThanOrEqual(item.chip.clientWidth)
        expect(item.size.scrollWidth).toBeLessThanOrEqual(item.size.clientWidth)
        expect(item.remove.scrollWidth).toBeLessThanOrEqual(item.remove.clientWidth)
        expect(item.name.width).toBeGreaterThan(0)
        expect(item.nameStyle).toEqual({ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" })
        if (item.filename === files[1]) expect(item.name.scrollWidth).toBeGreaterThan(item.name.clientWidth)
        expect(item.remove.width).toBeGreaterThanOrEqual(44)
        expect(item.remove.height).toBeGreaterThanOrEqual(44)
        expect(item.reachable, JSON.stringify({ width, item })).toBe(true)
      }
    } finally { await page.close() }
  }
}, 15_000)

test("queued status spans the keyboard-open draft row on phones", async () => {
  for (const viewport of [{ width: 390, height: 844, inset: 424 }, { width: 320, height: 700, inset: 280 }]) {
    const page = await browser!.openPage()
    try {
      await page.setViewport(viewport.width, viewport.height)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=conversation-workspace-1440`)
      await wait(page, `document.querySelector('.composer-resident .composer__input') !== null`)
      await page.evaluate(`(() => {
        document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove();
        const fixture=document.querySelector('.fixture'); fixture.style.height='100dvh'; fixture.style.minHeight='0'; fixture.style.overflow='hidden';
        const toggle=document.querySelector('.composer-resident .composer__dock-toggle'); if(toggle.getAttribute('aria-expanded') === 'false') toggle.click();
        window.remoteComposerState('queued');
        const stub=Object.assign(new EventTarget(), { height:${viewport.height - viewport.inset}, width:${viewport.width}, offsetTop:0, offsetLeft:0, scale:1, pageTop:0, pageLeft:0 });
        Object.defineProperty(window, 'visualViewport', { configurable:true, value:stub }); window.dispatchEvent(new Event('resize'));
      })()`)
      await wait(page, `document.querySelector('.composer-resident .composer__queue-indicator') !== null`)
      const indicator = await page.evaluate(`(() => { const rect=document.querySelector('.composer-resident .composer__queue-indicator').getBoundingClientRect(); return { width:rect.width, height:rect.height }; })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, width: (decodeNumber)(record["width"]), height: (decodeNumber)(record["height"]) } })
      expect(indicator.width).toBeGreaterThanOrEqual(200)
      expect(indicator.height).toBeLessThanOrEqual(24)
      const geometry = await page.evaluate(keyboardGeometry(), decodeKeyboardGeometry)
      expect(geometry.voiceMounted, JSON.stringify(geometry)).toBe(true)
      expect(geometry.voiceVisible, JSON.stringify(geometry)).toBe(true)
      expect(geometry.bottom, JSON.stringify(geometry)).toBeLessThanOrEqual(viewport.height - viewport.inset + 1)
      if (viewport.width >= 360) expect(geometry.toggleBottom, JSON.stringify(geometry)).toBeLessThanOrEqual(geometry.cardTop + 0.5)
      expect(geometry.scrollContainer).toBe(false)
      expect(geometry.smallTargets, JSON.stringify(geometry)).toEqual([])
      expect(geometry.overlaps, JSON.stringify(geometry)).toEqual([])
      expect(geometry.coveredTargets, JSON.stringify(geometry)).toEqual([])
    } finally { await page.close() }
  }
}, 15_000)


const decodeKeyboardGeometry = (value: unknown) => {
  const record = decodeRecord(value)
  return {
    ...record,
    bottom: decodeNumber(record["bottom"]),
    toggleTop: decodeNumber(record["toggleTop"]),
    capsuleBottom: decodeNumber(record["capsuleBottom"]),
    toggleBottom: decodeNumber(record["toggleBottom"]),
    cardTop: decodeNumber(record["cardTop"]),
    scrollContainer: decodeBoolean(record["scrollContainer"]),
    voiceMounted: decodeBoolean(record["voiceMounted"]),
    voiceVisible: decodeBoolean(record["voiceVisible"]),
    smallTargets: decodeArray(decodeString)(record["smallTargets"]),
    overlaps: decodeArray(decodeString)(record["overlaps"]),
    coveredTargets: decodeArray(decodeString)(record["coveredTargets"]),
    attachmentCount: decodeNumber(record["attachmentCount"]),
    attachmentProblems: decodeArray(decodeString)(record["attachmentProblems"]),
  }
}

function keyboardGeometry() {
  return `(() => {
    const composer=document.querySelector('.composer-resident .composer');
    const capsule=composer.querySelector('.composer__row').getBoundingClientRect();
    const toggle=composer.querySelector('.composer__dock-toggle').getBoundingClientRect();
    const visible=node=>{const rect=node.getBoundingClientRect(); return rect.width>0&&rect.height>0&&node.checkVisibility({opacityProperty:true,visibilityProperty:true})};
    const controls=[...composer.querySelectorAll('button,input[type=range],textarea'),...document.querySelectorAll('.conversation-jump-slot .transcript-navigation__controls--visible button')].filter(visible);
    const voice=composer.querySelector('.composer__voice[aria-label="Start voice chat"]');
    const label=node=>node.getAttribute('aria-label')||node.textContent.trim()||node.className;
    const intersects=(a,b)=>Math.min(a.right,b.right)-Math.max(a.left,b.left)>0.5&&Math.min(a.bottom,b.bottom)-Math.max(a.top,b.top)>0.5;
    const overlaps=[];
    for(const control of controls.filter(node=>node.closest('.conversation-jump-slot')))if(intersects(control.getBoundingClientRect(),composer.getBoundingClientRect()))overlaps.push(label(control)+' / composer');
    for(let i=0;i<controls.length;i++)for(let j=i+1;j<controls.length;j++)if(intersects(controls[i].getBoundingClientRect(),controls[j].getBoundingClientRect()))overlaps.push(label(controls[i])+' / '+label(controls[j]));
    const walker=document.createTreeWalker(composer,NodeFilter.SHOW_TEXT);
    for(let text=walker.nextNode();text;text=walker.nextNode()){
      if(!text.textContent.trim()||!visible(text.parentElement)||text.parentElement.closest('.visually-hidden'))continue;
      const range=document.createRange();range.selectNodeContents(text);
      const rects=[...range.getClientRects()].map(rect=>{let box={left:rect.left,right:rect.right,top:rect.top,bottom:rect.bottom};for(let parent=text.parentElement;parent&&parent!==composer;parent=parent.parentElement){const style=getComputedStyle(parent);const clip=parent.getBoundingClientRect();if(style.overflowX!=='visible'){const ellipsis=style.textOverflow==='ellipsis';box.left=Math.max(box.left,clip.left+(ellipsis?parseFloat(style.paddingLeft)+parseFloat(style.borderLeftWidth):0));box.right=Math.min(box.right,clip.right-(ellipsis?parseFloat(style.paddingRight)+parseFloat(style.borderRightWidth):0))}if(style.overflowY!=='visible'){box.top=Math.max(box.top,clip.top);box.bottom=Math.min(box.bottom,clip.bottom)}}return box});
      for(const control of controls){if(control.contains(text.parentElement))continue;if(rects.some(rect=>intersects(control.getBoundingClientRect(),rect)))overlaps.push(label(control)+' / '+text.textContent.trim())}
    }
    const style=getComputedStyle(composer);
    const attachments=[...composer.querySelectorAll('.composer__attachment')];
    const attachmentProblems=attachments.filter(node=>{const name=node.querySelector('.composer__attachment-name');const remove=node.querySelector('button');const rect=remove.getBoundingClientRect();return !visible(node)||name.getBoundingClientRect().width<24||!visible(remove)||rect.width<43.5||rect.height<43.5||!remove.contains(document.elementFromPoint(rect.left+rect.width/2,rect.top+rect.height/2))}).map(node=>node.textContent.trim());
    return {bottom:composer.getBoundingClientRect().bottom,toggleTop:toggle.top,capsuleBottom:capsule.bottom,toggleBottom:toggle.bottom,cardTop:composer.querySelector('.composer__body').getBoundingClientRect().top,scrollContainer:['auto','scroll'].includes(style.overflowY)||['auto','scroll'].includes(getComputedStyle(composer.closest('.composer-resident')).overflowY),voiceMounted:voice!==null,voiceVisible:voice!==null&&visible(voice)&&controls.includes(voice),smallTargets:controls.filter(node=>{const rect=node.getBoundingClientRect();return rect.width<43.5||rect.height<43.5}).map(label),overlaps,coveredTargets:controls.filter(node=>{const rect=node.getBoundingClientRect();const hit=document.elementFromPoint(rect.left+rect.width/2,rect.top+rect.height/2);return !node.contains(hit)}).map(label),attachmentCount:attachments.length,attachmentProblems};
  })()`
}

async function ready() {
  return fetch(`http://127.0.0.1:${port}/verify/composer-fixture.html`).then((response) => response.ok).catch(() => false)
}
async function wait(page: Awaited<ReturnType<Awaited<ReturnType<typeof launchBrowser>>["openPage"]>>, expression: string) {
  for (let index = 0; index < 120; index++) {
    if (await page.evaluate(expression, decodeBoolean).catch(() => false)) return
    await Bun.sleep(50)
  }
  throw new Error(`Timed out waiting for ${expression}`)
}

type Box = Record<"left" | "top" | "right" | "bottom" | "width" | "height", number>
const toggleState = `(() => {
  const q = selector => document.querySelector(selector)
  const toggle = q('.composer-resident .composer__dock-toggle'), card = q('.composer-resident .composer__body'), icon = toggle.querySelector('svg')
  const box = node => { const rect = node.getBoundingClientRect(); return { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom, width: rect.width, height: rect.height } }
  const t = box(toggle), c = box(card), i = box(icon)
  const hit = document.elementFromPoint((t.left + t.right) / 2, (t.top + t.bottom) / 2)
  return { toggle: t, card: c, icon: i, opacity: Number(getComputedStyle(toggle).opacity), reachable: !!hit && toggle.contains(hit), expanded: toggle.getAttribute('aria-expanded'), overflow: document.documentElement.scrollWidth > innerWidth }
})()`
const read = async (page: Awaited<ReturnType<Awaited<ReturnType<typeof launchBrowser>>["openPage"]>>, expression: string) => JSON.parse(String(await page.evaluate(`JSON.stringify(${expression})`))) as Record<string, any>
const mouse = async (page: Awaited<ReturnType<Awaited<ReturnType<typeof launchBrowser>>["openPage"]>>, x: number, y: number) => page.mouse("mouseMoved", x, y)

for (const [width, height] of [[1440, 900], [1024, 800]] as const) {
  test(`W75 at ${width}px on a fine pointer: the Hide composer control stays a 44px target, appears on hover and focus, never blocks at rest, and the real click and Enter collapse it`, async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, height)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=conversation-workspace-1440&theme=dark`)
      await wait(page, `document.querySelector('.composer-resident .composer__input') !== null`)
      await page.evaluate(`localStorage.removeItem('ycoding.remote.composer-collapsed')`)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=conversation-workspace-1440&theme=dark`)
      await wait(page, `document.querySelector('.composer-resident .composer__input') !== null`)
      await Bun.sleep(600)
      await page.evaluate(`document.activeElement?.blur?.()`)
      await mouse(page, 40, 220)
      await wait(page, `getComputedStyle(document.querySelector('.composer-resident .composer__dock-toggle')).pointerEvents === 'none'`)
      const rest = await read(page, toggleState)
      const toggle = rest["toggle"] as Box, card = rest["card"] as Box
      expect(toggle["width"]).toBeGreaterThanOrEqual(44)
      expect(toggle["height"]).toBeGreaterThanOrEqual(44)
      expect(toggle["left"] >= card["right"] - 0.5 || toggle["bottom"] <= card["top"] + 0.5).toBe(true)
      expect(rest["reachable"]).toBe(false)
      await mouse(page, (card["left"] + card["right"]) / 2, (card["top"] + card["bottom"]) / 2)
      await wait(page, `Number(getComputedStyle(document.querySelector('.composer-resident .composer__dock-toggle')).opacity) === 1`)
      const hovered = await read(page, toggleState)
      const hoveredToggle = hovered["toggle"] as Box, icon = hovered["icon"] as Box
      expect(hoveredToggle["width"]).toBeGreaterThanOrEqual(44)
      expect(hoveredToggle["height"]).toBeGreaterThanOrEqual(44)
      expect(hovered["reachable"]).toBe(true)
      expect(icon["left"]).toBeGreaterThanOrEqual(hoveredToggle["left"] - 0.5)
      expect(icon["right"]).toBeLessThanOrEqual(hoveredToggle["right"] + 0.5)
      expect(icon["width"]).toBeGreaterThan(0)
      const x = (hoveredToggle["left"] + hoveredToggle["right"]) / 2, y = (hoveredToggle["top"] + hoveredToggle["bottom"]) / 2
      await mouse(page, x, y)
      await page.mouse("mousePressed", x, y)
      await page.mouse("mouseReleased", x, y)
      await wait(page, `document.querySelector('.composer-resident .composer--collapsed') !== null`)
      await page.evaluate(`document.querySelector('.composer-resident .composer__dock-toggle').click()`)
      await wait(page, `document.querySelector('.composer-resident .composer--collapsed') === null`)
      await page.evaluate(`document.activeElement?.blur?.()`)
      await mouse(page, 40, 220)
      await wait(page, `getComputedStyle(document.querySelector('.composer-resident .composer__dock-toggle')).pointerEvents === 'none'`)
      const cardTop = (await read(page, toggleState))["card"] as Box
      await page.evaluate(`document.querySelector('.composer-resident .composer__input').focus()`)
      let focused = false
      for (let step = 0; step < 40 && !focused; step++) {
        await page.pressKey("Tab", "Tab", 9, undefined, step < 20 ? 0 : 8)
        focused = await page.evaluate(`document.activeElement === document.querySelector('.composer-resident .composer__dock-toggle')`, decodeBoolean)
        if (step === 19 && !focused) await page.evaluate(`document.querySelector('.composer-resident .composer__input').focus()`)
      }
      expect(focused).toBe(true)
      await wait(page, `Number(getComputedStyle(document.activeElement).opacity) === 1`)
      const keyboard = await read(page, toggleState)
      expect((keyboard["card"] as Box)["top"]).toBe(cardTop["top"])
      expect((keyboard["toggle"] as Box)["height"]).toBeGreaterThanOrEqual(44)
      expect(keyboard["reachable"]).toBe(true)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await wait(page, `document.querySelector('.composer-resident .composer--collapsed') !== null`)
    } finally { await page.close() }
  }, 60_000)
}

test("W75 at 320px: the Hide composer control remains a 44px reachable target above the card with no horizontal overflow", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(320, 700)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=conversation-workspace-390&theme=dark`)
    await wait(page, `document.querySelector('.composer-resident .composer__input') !== null`)
    await page.evaluate(`localStorage.removeItem('ycoding.remote.composer-collapsed')`)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=conversation-workspace-390&theme=dark`)
    await wait(page, `document.querySelector('.composer-resident .composer__input') !== null`)
    await Bun.sleep(600)
    const state = await read(page, toggleState)
    const toggle = state["toggle"] as Box, card = state["card"] as Box
    expect(toggle["width"]).toBeGreaterThanOrEqual(44)
    expect(toggle["height"]).toBeGreaterThanOrEqual(44)
    expect(toggle["bottom"]).toBeLessThanOrEqual(card["top"] + 0.5)
    expect(state["reachable"]).toBe(true)
    expect(state["opacity"]).toBe(1)
    expect(state["overflow"]).toBe(false)
  } finally { await page.close() }
}, 30_000)

for (const [width, height, scenario] of [[320, 640, "session-list-390"], [1440, 900, "session-list-1440"]] as const) {
  test(`footer agent and model items expose their full text at ${width}px, ellipsized or not`, async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, height)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=${scenario}&theme=dark`)
      await wait(page, `document.querySelector('.status-footer [data-key="agent"]') !== null && document.querySelector('.status-footer [data-key="model"]') !== null`)
      await Bun.sleep(600)
      const items = (await read(page, `[...document.querySelectorAll('.status-footer [data-key="agent"], .status-footer [data-key="model"]')].map(item => ({ key: item.dataset.key, clipped: item.scrollWidth > item.clientWidth + 1, full: item.textContent.replace(/^\\s*ϟ\\s*/, '').trim(), title: item.getAttribute('title') }))`)) as Record<string, unknown>[]
      expect(items.length).toBe(2)
      if (width === 320) expect(items.some((item) => item["clipped"] === true)).toBe(true)
      for (const item of items) expect(item["title"]).toBe(item["full"])
    } finally { await page.close() }
  }, 30_000)
}

const runningJumpAnimations = `[...document.querySelectorAll('.conversation-jump-slot')].flatMap(node => node.getAnimations({ subtree: true })).filter(animation => animation.playState === 'running').length`

const settleJumpControls = `(async () => {
  const scroll = document.querySelector('.workspace__scroll')
  const slot = document.querySelector('.conversation-jump-slot')
  if (scroll) {
    await new Promise(resolve => {
      const observer = new ResizeObserver(() => { observer.disconnect(); resolve(undefined) })
      observer.observe(scroll)
    })
    if (scroll.scrollTop > 8) {
      await new Promise(resolve => {
        const ready = () => document.querySelector('.conversation-jump-slot .transcript-navigation__controls--visible [aria-label="Jump to top"]') !== null
        if (ready()) { resolve(undefined); return }
        const observer = new MutationObserver(() => { if (ready()) { observer.disconnect(); resolve(undefined) } })
        observer.observe(slot ?? document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ['class'] })
      })
    }
  }
  for (;;) {
    const running = [...document.querySelectorAll('.conversation-jump-slot')].flatMap(node => node.getAnimations({ subtree: true })).filter(animation => animation.playState === 'running')
    if (running.length === 0) break
    await Promise.all(running.map(animation => animation.finished.catch(() => {})))
  }
})()`

type FrameSample = {
  readonly hasAnimation: boolean
  readonly buttonBottom: number
  readonly composerTop: number
  readonly toggleTop: number
  readonly visible: boolean
  readonly geometry: ReturnType<typeof decodeKeyboardGeometry>
}

const sampleJumpFrame = (label: "Jump to latest" | "Jump to top", timeMs: number) => `(() => {
  const button = document.querySelector('.conversation-jump-slot .transcript-navigation__controls--visible [aria-label=${JSON.stringify(label)}]')
  const composer = document.querySelector('.composer-resident .composer')
  const toggle = document.querySelector('.composer-resident .composer__dock-toggle')
  const animation = button ? button.getAnimations().find(entry => entry instanceof CSSAnimation && entry.animationName === 'yc-arrive') : undefined
  if (animation) { animation.pause(); animation.currentTime = ${timeMs} }
  const buttonRect = button.getBoundingClientRect()
  const composerRect = composer.getBoundingClientRect()
  const toggleRect = toggle.getBoundingClientRect()
  const visible = buttonRect.width > 0 && buttonRect.height > 0 && button.checkVisibility({ opacityProperty: true, visibilityProperty: true })
  return {
    hasAnimation: Boolean(animation),
    buttonBottom: buttonRect.bottom,
    composerTop: composerRect.top,
    toggleTop: toggleRect.top,
    visible,
    geometry: (${keyboardGeometry()}),
  }
})()`

const resumeJumpAnimation = (label: "Jump to latest" | "Jump to top") => `(() => {
  const button = document.querySelector('.conversation-jump-slot .transcript-navigation__controls--visible [aria-label=${JSON.stringify(label)}]')
  const animation = button ? button.getAnimations().find(entry => entry instanceof CSSAnimation && entry.animationName === 'yc-arrive') : undefined
  if (animation) { animation.currentTime = 0; animation.play() }
})()`

const openKeyboardStub = (width: number, height: number, inset: number) => `(() => {
  const stub = Object.assign(new EventTarget(), { height: ${height - inset}, width: ${width}, offsetTop: 0, offsetLeft: 0, scale: 1, pageTop: 0, pageLeft: 0 })
  Object.defineProperty(window, 'visualViewport', { configurable: true, value: stub })
  window.dispatchEvent(new Event('resize'))
})()`

const preparePhoneConversation = `(() => {
  document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove()
  const fixture = document.querySelector('.fixture'); fixture.style.height = '100dvh'; fixture.style.minHeight = '0'; fixture.style.overflow = 'hidden'
  localStorage.removeItem('ycoding.remote.composer-collapsed')
  const toggle = document.querySelector('.composer-resident .composer__dock-toggle'); if (toggle.getAttribute('aria-expanded') === 'false') toggle.click()
})()`

test("keyboard-open jump and prediction arrivals clear the composer on every animation frame", async () => {
  const arrivalFrames = [0, 1, 16, 32, 165, 330] as const

  const jumpPage = await browser!.openPage()
  try {
    await jumpPage.setViewport(390, 844)
    await jumpPage.setCoarsePointer(true)
    await jumpPage.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=conversation-workspace-1440`)
    await wait(jumpPage, `document.querySelector('.composer-resident .composer__input') !== null`)
    await jumpPage.evaluate(preparePhoneConversation)
    await jumpPage.evaluate(openKeyboardStub(390, 844, 280))
    await jumpPage.evaluate(settleJumpControls)
    const reader = await jumpPage.evaluate(`(() => { const rect = document.querySelector('.workspace__scroll').getBoundingClientRect(), composer = document.querySelector('.composer-resident .composer').getBoundingClientRect(); return { x: rect.left + 3, y: (rect.top + Math.min(rect.bottom, composer.top)) / 2 } })()`, (value: unknown) => { const record = decodeRecord(value); return { x: decodeNumber(record["x"]), y: decodeNumber(record["y"]) } })
    await jumpPage.wheel(reader.x, reader.y, 0, -600)
    await wait(jumpPage, `document.querySelector('.conversation-jump-slot .transcript-navigation__controls--visible [aria-label="Jump to latest"]') !== null`)
    for (const timeMs of arrivalFrames) {
      const sample = (await read(jumpPage, sampleJumpFrame("Jump to latest", timeMs))) as unknown as FrameSample
      expect(sample.hasAnimation, `jump t=${timeMs}ms`).toBe(true)
      expect(sample.buttonBottom, `jump t=${timeMs}ms ${JSON.stringify(sample)}`).toBeLessThanOrEqual(sample.composerTop + 0.5)
      expect(sample.buttonBottom, `jump t=${timeMs}ms ${JSON.stringify(sample)}`).toBeLessThanOrEqual(sample.toggleTop + 0.5)
      if (timeMs > 0) {
        expect(sample.visible, `jump t=${timeMs}ms`).toBe(true)
        expect(sample.geometry.bottom, `jump t=${timeMs}ms`).toBeLessThanOrEqual(844 - 280 + 1)
        expect(sample.geometry.smallTargets, `jump t=${timeMs}ms`).toEqual([])
        expect(sample.geometry.overlaps, `jump t=${timeMs}ms ${JSON.stringify(sample.geometry)}`).toEqual([])
        expect(sample.geometry.coveredTargets, `jump t=${timeMs}ms`).toEqual([])
      }
    }
    await jumpPage.evaluate(resumeJumpAnimation("Jump to latest"))
    await jumpPage.evaluate(settleJumpControls)
    expect(await jumpPage.evaluate(runningJumpAnimations, decodeNumber)).toBe(0)
  } finally { await jumpPage.close() }

  const predictionPage = await browser!.openPage()
  try {
    await predictionPage.setViewport(390, 844)
    await predictionPage.setCoarsePointer(true)
    await predictionPage.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=conversation-workspace-1440`)
    await wait(predictionPage, `document.querySelector('.composer-resident .composer__input') !== null`)
    await predictionPage.evaluate(preparePhoneConversation)
    await wait(predictionPage, `document.querySelector('.conversation-jump-slot .transcript-navigation__controls--visible [aria-label="Jump to top"]') !== null`)
    await predictionPage.evaluate(`window.remoteComposerState("prediction")`)
    await wait(predictionPage, `document.querySelector('.composer-resident .composer__use-prediction') !== null && document.querySelector('.conversation-jump-slot [aria-label="Jump to top"]') === null`)
    await predictionPage.evaluate(openKeyboardStub(390, 844, 424))
    await wait(predictionPage, `document.querySelector('.conversation-jump-slot .transcript-navigation__controls--visible [aria-label="Jump to top"]') !== null`)
    await predictionPage.evaluate(`(async () => { await Promise.all([...document.querySelectorAll('.conversation-jump-slot .transcript-navigation__controls--visible')].flatMap(nav => nav.getAnimations()).map(animation => animation.finished.catch(() => {}))) })()`)
    for (const timeMs of arrivalFrames) {
      const sample = (await read(predictionPage, sampleJumpFrame("Jump to top", timeMs))) as unknown as FrameSample
      expect(sample.hasAnimation, `prediction t=${timeMs}ms`).toBe(true)
      expect(sample.buttonBottom, `prediction t=${timeMs}ms ${JSON.stringify(sample)}`).toBeLessThanOrEqual(sample.composerTop + 0.5)
      expect(sample.buttonBottom, `prediction t=${timeMs}ms ${JSON.stringify(sample)}`).toBeLessThanOrEqual(sample.toggleTop + 0.5)
      if (timeMs > 0) {
        expect(sample.visible, `prediction t=${timeMs}ms`).toBe(true)
        expect(sample.geometry.bottom, `prediction t=${timeMs}ms`).toBeLessThanOrEqual(844 - 424 + 1)
        expect(sample.geometry.smallTargets, `prediction t=${timeMs}ms`).toEqual([])
        expect(sample.geometry.overlaps, `prediction t=${timeMs}ms ${JSON.stringify(sample.geometry)}`).toEqual([])
        expect(sample.geometry.coveredTargets, `prediction t=${timeMs}ms`).toEqual([])
      }
    }
    await predictionPage.evaluate(resumeJumpAnimation("Jump to top"))
    await predictionPage.evaluate(settleJumpControls)
    expect(await predictionPage.evaluate(runningJumpAnimations, decodeNumber)).toBe(0)
  } finally { await predictionPage.close() }
}, 15_000)

test("keyboard-closed jump clearance and reduced-motion keyboard-open jump arrival stay clear with zero motion travel", async () => {
  const closedPage = await browser!.openPage()
  try {
    await closedPage.setViewport(390, 844)
    await closedPage.setCoarsePointer(true)
    await closedPage.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=conversation-workspace-1440`)
    await wait(closedPage, `document.querySelector('.composer-resident .composer__input') !== null`)
    await closedPage.evaluate(preparePhoneConversation)
    await closedPage.evaluate(settleJumpControls)
    expect(await closedPage.evaluate(`document.querySelector('.app').hasAttribute('data-keyboard-open')`, decodeBoolean)).toBe(false)
    expect(await closedPage.evaluate(`getComputedStyle(document.querySelector('.conversation-jump-slot .transcript-navigation__controls')).bottom`, decodeString)).toBe("8px")
    const reader = await closedPage.evaluate(`(() => { const rect = document.querySelector('.workspace__scroll').getBoundingClientRect(), composer = document.querySelector('.composer-resident .composer').getBoundingClientRect(); return { x: rect.left + 3, y: (rect.top + Math.min(rect.bottom, composer.top)) / 2 } })()`, (value: unknown) => { const record = decodeRecord(value); return { x: decodeNumber(record["x"]), y: decodeNumber(record["y"]) } })
    await closedPage.wheel(reader.x, reader.y, 0, -600)
    await wait(closedPage, `document.querySelector('.conversation-jump-slot .transcript-navigation__controls--visible [aria-label="Jump to latest"]') !== null`)
    const atStart = (await read(closedPage, sampleJumpFrame("Jump to latest", 0))) as unknown as FrameSample
    expect(atStart.hasAnimation).toBe(true)
    expect(atStart.buttonBottom).toBeLessThanOrEqual(atStart.composerTop - 3.5)
    const atOne = (await read(closedPage, sampleJumpFrame("Jump to latest", 1))) as unknown as FrameSample
    expect(atOne.visible).toBe(true)
    expect(atOne.geometry.overlaps).toEqual([])
  } finally { await closedPage.close() }

  const reducedPage = await browser!.openPage()
  try {
    await reducedPage.setViewport(390, 844)
    await reducedPage.setCoarsePointer(true)
    await reducedPage.setReducedMotion(true)
    await reducedPage.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=conversation-workspace-1440`)
    await wait(reducedPage, `document.querySelector('.composer-resident .composer__input') !== null`)
    await reducedPage.evaluate(preparePhoneConversation)
    await reducedPage.evaluate(openKeyboardStub(390, 844, 280))
    await reducedPage.evaluate(settleJumpControls)
    const reader = await reducedPage.evaluate(`(() => { const rect = document.querySelector('.workspace__scroll').getBoundingClientRect(), composer = document.querySelector('.composer-resident .composer').getBoundingClientRect(); return { x: rect.left + 3, y: (rect.top + Math.min(rect.bottom, composer.top)) / 2 } })()`, (value: unknown) => { const record = decodeRecord(value); return { x: decodeNumber(record["x"]), y: decodeNumber(record["y"]) } })
    await reducedPage.wheel(reader.x, reader.y, 0, -600)
    await wait(reducedPage, `document.querySelector('.conversation-jump-slot .transcript-navigation__controls--visible [aria-label="Jump to latest"]') !== null`)
    expect(await reducedPage.evaluate(`getComputedStyle(document.documentElement).getPropertyValue('--yc-motion-travel').trim()`, decodeString)).toBe("0")
    expect(await reducedPage.evaluate(runningJumpAnimations, decodeNumber)).toBe(0)
    const immediate = await reducedPage.evaluate(`(() => { const button = document.querySelector('.conversation-jump-slot .transcript-navigation__controls--visible [aria-label="Jump to latest"]').getBoundingClientRect(), composer = document.querySelector('.composer-resident .composer').getBoundingClientRect(); return { buttonBottom: button.bottom, composerTop: composer.top } })()`, (value: unknown) => { const record = decodeRecord(value); return { buttonBottom: decodeNumber(record["buttonBottom"]), composerTop: decodeNumber(record["composerTop"]) } })
    expect(immediate.buttonBottom).toBeLessThanOrEqual(immediate.composerTop - 8.5)
    const geometry = await reducedPage.evaluate(keyboardGeometry(), decodeKeyboardGeometry)
    expect(geometry.bottom).toBeLessThanOrEqual(844 - 280 + 1)
    expect(geometry.smallTargets).toEqual([])
    expect(geometry.overlaps).toEqual([])
    expect(geometry.coveredTargets).toEqual([])
  } finally { await reducedPage.close() }
}, 15_000)
