import { afterAll, beforeAll, expect, test } from "bun:test"
import { strict } from "node:assert"
import { createHash } from "node:crypto"
import { lstat, readFile, readdir, realpath, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { basename, dirname, isAbsolute, join, sep } from "node:path"
import { decodeNumber, decodeRecord, decodeString, settled, type Page, until } from "./cdp"
import { element, named, typeText } from "./phone-connected-actions"
import { scopeState } from "./phone-connected-layouts"
import { startPhoneRuntime, type PhoneRuntime } from "./phone-connected-runtime"
import { type PhoneObserver } from "./phone-connected-observer"
import { destination, editor, recoveryReads, sizes, verifyLanding, verifyNetwork, verifyPinView, verifyRead, verifyRecovery, wideEvidence, type RecoveryBoundary, type WideEvidence, type WideScope } from "./wide-connected-evidence"
import { audit, click, contents, fileName, index, inspect, inTab, jump, landingLayout, motion, openSelected, panel, rendered, select, settle, startMotion, sweep, title, waitForReplies, selectedScope } from "./wide-connected-actions"

let run: PhoneRuntime
let evidence: WideEvidence
let sessionID: string
let neighbor: string
const profileTitle = "Another Session · ทดสอบการอ่านชื่อที่ยาวมากโดยไม่เปิดหน้าต่างอื่น"
const scenarioLimit = 180_000
const pageTitle = `document.querySelector('.top-bar__title')?.innerText === ${JSON.stringify(title)}`
const input = element(editor)
const digest = (value: unknown) => createHash("sha256").update(JSON.stringify(value)).digest("hex")
const required = (key: string) => {
  const value = process.env[key]
  strict(value && isAbsolute(value), `Set ${key} to the absolute private input`)
  return value
}

async function preflight() {
  const storage = await realpath(tmpdir())
  const hosts = required("YCODING_RELAY_ACCEPTANCE_SCRATCH")
  strict.equal(await realpath(hosts), hosts)
  strict(!/^\/(?:private\/)?(?:tmp|var\/(?:tmp|folders))(?:\/|$)/.test(hosts), "Choose a private non-temporary parent for the disposable Location")
  strict.equal(process.env.YCODING_WEB_VERIFY, undefined)
  strict.equal(process.env.YCODING_WEB_VERIFY_DIST, undefined)
  strict.equal(process.env.BUN_CONFIG_NO_INSTALL, "1")
  strict.equal(process.env.NO_UPDATE_NOTIFIER, "1")
  strict.equal(process.env.YCODING_DISABLE_UPDATE_CHECK, "true")
  strict.equal(process.env.YCODING_DISABLE_MODELS_FETCH, "true")
  strict.equal(process.env.YCODING_DISABLE_AUTOUPDATE, "true")
  strict.equal(process.env.WRANGLER_SEND_METRICS, "false")
  strict.equal(process.env.CF_SEND_TELEMETRY, "false")
  const cli = required("YCODING_RELAY_RUST_CLI")
  const assets = required("YCODING_RELAY_ACCEPTANCE_ASSETS")
  strict.equal(basename(cli), "ycoding-tui")
  strict.equal(basename(required("YCODING_WEB_CHROME")), "Google Chrome for Testing")
  strict.deepEqual(await readdir(hosts), [])
  strict.equal(await realpath(required("HOME")), join(storage, "home"))
  strict.notEqual(dirname(dirname(storage)), "/")
  const files = [cli, join(dirname(cli), "ycoding-runtime"), assets, join(assets,"index.html"), join(assets,"sw.js")]
  for (const path of [hosts, storage, required("HOME"), ...files]) {
    const item = await lstat(path)
    strict(!item.isSymbolicLink() && item.uid === process.getuid!())
    if (path === hosts || path === storage || path === process.env.HOME) {
      strict(item.isDirectory() && !(item.mode & 0o077), "A private working directory is required")
      continue
    }
    const real = await realpath(path)
    strict(real.startsWith(dirname(dirname(storage))+sep), "Inputs must share the private task root")
    strict(path === assets ? item.isDirectory() : item.isFile())
  }
  const frozen = decodeRecord(await Bun.file(join(storage,"source.json")).json())
  strict.equal(frozen.cliPath,cli)
  strict.equal(frozen.assetPath,assets)
  strict.equal(frozen.chromePath,required("YCODING_WEB_CHROME"))
  strict.equal(frozen.auditPath,required("YCODING_WIDE_RENDER_AUDIT"))
  strict.equal(frozen.csvPath,required("YCODING_WIDE_ACCEPTANCE"))
  for (const [key, path] of [["cli", cli], ["runtime", files[1]!], ["entry", files[3]!], ["worker", files[4]!], ["audit", frozen.auditPath], ["csv", frozen.csvPath]] as const) {
    strict.equal(createHash("sha256").update(await readFile(decodeString(path))).digest("hex"),frozen[key],`Input changed: ${key}`)
  }
  strict.equal(await Bun.file(join(assets,"verify/remote.html")).exists(),false)
}

async function consent() {
  const state = await run.api("telemetry.consent.get")
  expect(state).toEqual({ noticeVersion: 1 })
  return state
}

async function state() {
  const history = decodeRecord(await run.api("session.snapshot",sessionID))
  const original = await scopeState(run,sessionID,history)
  const selected = decodeRecord(history.session)
  strict.equal(history.sourceEpoch, run.serviceEpoch(), "Session snapshot is not from the verified private service")
  strict.equal(selected.id,sessionID)
  strict.equal(selected.title,title)
  strict.equal(decodeRecord(selected.location).directory,run.cwd)
  strict.equal(decodeRecord(original.device).deviceID,run.deviceID)
  strict.equal(decodeRecord(original.device).relayOrigin,run.origin)
  strict.equal(decodeRecord(original.watermark).aggregateID,sessionID)
  strict.equal(original.sessions.length,2)
  strict.deepEqual(new Set(original.sessions.map(row=>row[0])),new Set([sessionID,neighbor]))
  strict.equal(original.sessions.find(row=>row[0]===sessionID)?.[3],decodeRecord(selected.time).pinned,"Session list and snapshot disagree on pinning")
  strict.deepEqual(history.messages,[])
  const pending=await run.api("session.pending.list",sessionID)
  strict.deepEqual(pending,[])
  const interaction=decodeRecord(await run.api("session.interaction.status",sessionID))
  strict(["unavailable","stopped"].includes(decodeString(interaction.state)))
  const meetings=await run.meetingHistory()
  if(meetings.exit===0) strict.deepEqual(meetings.meetings,[])
  const other = decodeRecord(await run.api("session.get", neighbor))
  strict.equal(other.title,profileTitle)
  strict.equal(other.id,neighbor)
  strict.equal(decodeRecord(other.time).pinned, undefined)
  strict.equal(await readFile(join(run.cwd,fileName),"utf8"),contents)
  return { ...await run.scopeReceipt(original),epoch:decodeString(history.sourceEpoch), pending:digest(pending),neighbor:digest(other),
    consent:await consent(),interaction:interaction.state,meetings:digest(meetings),pin:decodeRecord(selected.time).pinned??null }
}

async function unchanged(name: string, before: Awaited<ReturnType<typeof state>>) {
  const after = await state()
  await evidence.record(`unchanged-${name}`, { before, after })
  await run.assertUnchanged(before, after)
}

beforeAll(async () => {
  await preflight()
  run = await startPhoneRuntime()
  try {
    evidence = await wideEvidence(run.build)
    strict.match(run.version, /Chrome\/159\.0\.8154\.107$/)
    strict.match(run.origin, /^http:\/\/127\.0\.0\.1:\d+$/)
    strict.equal(dirname(dirname(run.cwd)), required("YCODING_RELAY_ACCEPTANCE_SCRATCH"))
    strict.equal(dirname(run.root), await realpath(tmpdir()))
    strict.equal(await realpath(run.cwd), run.cwd)
    strict.equal(await realpath(run.env.HOME), join(run.root,"home"))
    const collection = await consent()
    await writeFile(join(run.cwd,fileName), contents, { flag: "wx", mode: 0o600 })
    sessionID = await run.create(title)
    neighbor = await run.create(profileTitle)
    await evidence.record("setup", { sessionID,neighbor,collection,browser:run.version,deviceID:run.deviceID,initial:await state() })
  } catch (cause) {
    await run.close()
    throw cause
  }
},360_000)

afterAll(async () => {
  if (!run) return
  try {
    if (sessionID && neighbor && evidence && run.serviceEpoch()) {
      const final = await state()
      await evidence.record("retired",final)
      strict.equal(final.pin,null)
    }
  } finally { await run.close() }
},180_000)

type Visit = { page: Page; observer: PhoneObserver; scope: WideScope; capture: (step:string,selector:string) => Promise<void> }
async function visit(name: string, check: (context: Visit) => Promise<void | RecoveryBoundary>, writes: readonly string[] = [], size: readonly [number,number] = sizes[0]) {
  await inTab(run,size,async (page,observer) => {
    const proof: Record<string,unknown> = {}
    const capture = async (step:string,selector:string) => {
      strict(!Object.hasOwn(proof, step) && !["confirmed", "tracks", "superseded", "failure", "failureImage"].includes(step), "Duplicate or reserved capture name")
      await settle(page)
      strict(await page.evaluate(rendered(selector)),`Missing visible ${selector}`)
      const frame = await inspect(page,selector)
      proof[step] = { selector,frame,original:await evidence.capture(page,`${name}-${step}`),audit:await audit(page) }
      expect(frame.overflow).toBe(0)
      expect(frame.targetOnScreen, selector).toBe(true)
      expect(frame.phone).toBe(false)
      expect(frame.errors).toEqual([])
    }
    try {
      const scope=await openSelected(page,observer,run,sessionID)
      proof.scope=scope
      const recovery = await check({page,observer,scope,capture})
      strict.equal(await page.evaluate("location.origin"),run.origin)
      strict.deepEqual(await page.evaluate("window.__wide.errors"),[])
      await waitForReplies(observer, writes.length ? scope : undefined)
      if (recovery) {
        strict.deepEqual(writes, [])
        strict(!Object.hasOwn(proof, "recovery"))
        proof.recovery = recovery
        verifyRecovery(scope, observer.trace, recovery, observer.active())
      } else {
        const superseded = verifyNetwork(scope,observer.trace,writes)
        if (writes.length) {
          strict.equal(writes.length, 1)
          verifyPinView(scope, proof, writes[0]!)
          proof.superseded = superseded
        }
      }
      strict.deepEqual(page.networkFailures(),[])
      proof.tracks=observer.active()
      strict.deepEqual(observer.duplicates(),[])
      proof.confirmed=true
    } finally {
      if (proof.confirmed !== true) {
        proof.failure=await inspect(page,".app").catch(()=>null)
        proof.failureImage=await evidence.capture(page,name+"-failure").catch(()=>null)
      }
      await evidence.record(name,{proof,network:observer.trace,failures:page.networkFailures(),writes})
    }
  })
}

for (const size of sizes) test(`Wide connected: ${size.join("×")} directory opens 135 destinations without writing`, async () => {
  const before=await state()
  strict.equal(before.pin,null)
  try { await sweep(run,evidence,sessionID,size) }
  finally {
    await unchanged(String(size[0]), before)
  }
},1_800_000)

test("Wide connected: the directory, review, guided path and direct link preserve the Session and its draft",async () => {
  const before=await state()
  await visit("review",async ({page,capture})=>{
    await select(page,editor)
    expect(await page.evaluate(`${input}.value`)).toBe("")
    await typeText(page,"remain here")
    await startMotion(page,"#directory")
    await select(page,"#opsNav .index-launch")
    await until(page,index)
    await capture("open","#directory:modal")
    await evidence.record("review-motion",await motion(page))
    const names=await page.evaluate(`Array.from(document.querySelectorAll('#directory .jump-to'),n=>({number:Number(n.dataset.screen),name:n.lastElementChild.textContent,group:n.closest('section').ariaLabel}))`)
    expect(names).toEqual(evidence.entries)
    await page.pressKey("Tab","Tab",9)
    expect(await page.evaluate("document.activeElement.matches('#directory .index-close')")).toBe(true)
    await page.pressKey("Tab","Tab",9,undefined,8)
    await until(page,index)
    await typeText(page,"no such destination")
    expect(await page.evaluate(rendered("#directory .screen-empty"))).toBe(true)
    await page.pressEscape()
    await until(page,`!document.querySelector('#directory') && document.activeElement.matches('#opsNav .index-launch')`)
    await select(page,"#opsNav .index-launch")
    await until(page,index)
    await settle(page)
    await select(page,'.screen-check[data-screen="1"]')
    await until(page,`document.querySelector('#checkedTotal').innerText.trim()==='1 of 135 checked'`)
    expect(await page.evaluate("document.querySelector('#directory .review-foot .primary').innerText.trim()")).toBe("Continue")
    await select(page,"#directory .review-foot .primary")
    await until(page,`location.hash==='#screen/2' && ${rendered(destination(2))}`)
    await select(page,"#checkBar [data-action=prev]")
    await until(page,`location.hash==='#screen/1' && document.querySelector('#checkBar [data-action=check]').ariaPressed==='true'`)
    await select(page,"#checkBar [data-action=check]")
    await select(page,"#checkBar [data-action=prev]")
    await until(page,`location.hash==='#screen/135' && ${rendered(destination(135))}`)
    await select(page,"#checkBar [data-action=next]")
    await until(page,`location.hash==='#screen/1' && ${input}?.value==='remain here'`)
    await select(page,"#checkBar [data-action=exit]")
    await until(page,`!location.hash && !document.querySelector('#checkBar') && ${input}?.value==='remain here'`)
    await page.setReducedMotion(true)
    await select(page,"#opsNav .index-launch")
    await until(page,index)
    await select(page,"#directory [data-action=guide]")
    await until(page,rendered("#tourBar [aria-valuenow='1']"))
    await select(page,'#tourBar [aria-label="Next scene"]')
    await until(page,rendered("#tourBar [aria-valuenow='2']"))
    await page.pressEscape()
    await until(page,`!document.querySelector('#tourBar') && ${input}?.value==='remain here'`)
    await capture("restored",editor)
  })
  await inTab(run,sizes[0],async(page,observer)=>{
    await page.navigate(run.url(sessionID)+"#screens")
    await until(page,index)
    expect(await page.evaluate("window.__wide.events")).toEqual([])
    await page.pressEscape()
    await until(page,`!location.hash && ${pageTitle} && !document.querySelector('#directory,#checkBar')`)
    await waitForReplies(observer)
    await settle(page)
    const scope=await selectedScope(run,observer,sessionID,page)
    verifyNetwork(scope,observer.trace)
    await evidence.record("direct",{scope,frame:await inspect(page,editor),network:observer.trace,original:await evidence.capture(page,"direct"),audit:await audit(page)})
    expect(page.networkFailures()).toEqual([])
  })
  await unchanged("review", before)
},scenarioLimit)

test("Wide connected: keyboard navigation, reverse a moving tab, resize and flip a real companion",async () => {
  const before=await state()
  await visit("workspace",async ({page,capture})=>{
    await select(page,editor)
    expect(await page.evaluate(`${input}.value`)).toBe("")
    await typeText(page,"draft")
    await settle(page)
    const measureDraft = () => page.evaluate(`(() => {
      const field=${input}, root=document.querySelector('.workspace__scroll')
      const main=field.closest('.workspace__main'), resident=field.closest('.composer-resident')
      return { height:field.getBoundingClientRect().height, top:root.scrollTop, focus:document.activeElement===field,
        anchor:document.querySelector('[data-transcript-state="empty"] .focus-scenery').getBoundingClientRect().top,
        clearance:Math.ceil(main.getBoundingClientRect().bottom-resident.getBoundingClientRect().top),
        reserve:parseFloat(getComputedStyle(main).getPropertyValue('--yc-composer-reserve')),errors:window.__wide.errors }
    })()`,decodeRecord)
    const single=await measureDraft()
    await page.pressKey("Enter","Enter",13,"\r",8)
    await typeText(page,"line")
    await settle(page)
    const expanded=await measureDraft()
    await evidence.record("workspace-multiline", {single,expanded})
    expect(await page.evaluate(`[${input}.value,${input}.selectionStart,${input}.selectionEnd]`)).toEqual(["draft\nline",10,10])
    expect(decodeNumber(expanded.height)).toBeGreaterThan(decodeNumber(single.height))
    expect(expanded.top).toBe(single.top)
    expect(expanded.anchor).toBe(single.anchor)
    for (const row of [single,expanded]) {
      expect(row.focus).toBe(true)
      expect(row.reserve).toBe(row.clearance)
      expect(row.errors).toEqual([])
    }
    await select(page,"#atelier-tab-focus")
    await startMotion(page,".atelier-tabs__indicator")
    for(const [key,id] of [["ArrowLeft","board"],["ArrowRight","focus"],["ArrowRight","timeline"],["ArrowLeft","focus"]] as const){
      await page.pressKey(key,key,key==="ArrowLeft"?37:39)
      await until(page, `document.querySelector('.atelier-tabs [aria-selected=true]')?.id==='atelier-tab-${id}'`)
      expect(await page.evaluate(`[document.activeElement.id,document.querySelector('.atelier-tabs [aria-selected=true]').id]`)).toEqual([`atelier-tab-${id}`,`atelier-tab-${id}`])
    }
    await settle(page)
    await evidence.record("workspace-reversal",await motion(page))
    await jump(page,14)
    await capture("context",destination(14))
    const divider=`${panel} [data-resize=divider]`
    const width=()=>page.evaluate(`${element(panel)}.getBoundingClientRect().width`,decodeNumber)
    const initial=await width()
    expect(initial).toBe(358)
    await page.evaluate(`${element(divider)}.focus()`)
    await page.pressKey("ArrowLeft","ArrowLeft",37)
    await settle(page)
    expect(await width()).toBe(initial+25)
    await page.pressKey("ArrowRight","ArrowRight",39)
    await settle(page)
    expect(await width()).toBe(initial)
    for (const edge of ["left","right"]) {
      await select(page,`${panel} .reader-panel__flip`)
      await until(page,`${element(panel)}.dataset.edge==='${edge}'`)
      await capture(edge,panel)
    }
    await select(page,`${panel} .reader-panel__collapse`)
    await until(page,`!(${rendered(panel)})`)
    expect(await page.evaluate(`${input}.value`)).toBe("draft\nline")
    await evidence.record("workspace-keyboard",{initial,step:25,restored:await page.evaluate(`${input}.value==='draft\\nline'`)})
  })
  await unchanged("workspace", before)
},scenarioLimit)

test("Wide connected: scope-bound workspace file content comes from the selected Location and opens Changes",async () => {
  const before=await state()
  await visit("files",async ({page,observer,capture})=>{
    await jump(page,96)
    const row=`.workspace-files--page .workspace-files__row[title="${fileName}"]`
    await until(page,rendered(row))
    await select(page,row)
    const body=".workspace-files--page .workspace-files__preview pre code"
    await until(page,`${element(body)}?.textContent === ${JSON.stringify(contents)}`)
    expect(await page.evaluate(`${element(row)}.ariaCurrent`)).toBe("true")
    await capture("preview",body)
    await observer.flush()
    verifyRead(observer.trace,"fs.browse")
    verifyRead(observer.trace,"session.file.read",sessionID)
    await click(page,named("View changes",".workspace-files--page"))
    await until(page,rendered(destination(21)))
    await capture("changes",destination(21))
  })
  await unchanged("files", before)
},scenarioLimit)

test("Wide connected: changing real preferences survives reopen, Undo restores, and Escape returns to each trigger",async () => {
  const before=await state()
  await visit("components",async ({page,capture})=>{
    const action="[data-action=toggle-density-pref]"
    await jump(page,130)
    const original=await page.evaluate(`${element(action)}.innerText`,decodeString)
    await select(page,action)
    await until(page,rendered("[data-action=undo-density-pref]"))
    const changed=await page.evaluate(`${element(action)}.innerText`,decodeString)
    expect(changed).not.toBe(original)
    await capture("saved",action)
    await visit("density-reopened",async({page: next,capture: originalFrame})=>{
      await jump(next,130)
      await until(next,rendered(action))
      expect(await next.evaluate(`${element(action)}.innerText`)).toBe(changed)
      await originalFrame("saved",action)
    })
    await select(page,"[data-action=undo-density-pref]")
    await until(page,`${element(action)}.innerText===${JSON.stringify(original)} && !document.querySelector('[data-action=undo-density-pref]')`)
    await capture("undo",action)
    await jump(page,131)
    const number=element("#component-state-jump")
    await select(page,"#component-state-jump")
    await page.evaluate(`${number}.select()`)
    await typeText(page,"136")
    expect(await page.evaluate(`${number}.value`)).toBe("136")
    expect(await page.evaluate(`${number}.validity.rangeOverflow`)).toBe(true)
    await click(page,named("Go",".component-state"))
    expect(await page.evaluate(`[document.activeElement===${number},location.hash]`)).toEqual([true,"#screen/131"])
    const range=element("#component-state-text-size")
    await page.evaluate(`${range}.focus()`)
    const initial=await page.evaluate(`${range}.value`,decodeString)
    await page.pressKey("End","End",35)
    await until(page,`${range}.getAttribute('aria-valuetext')==='Large'`)
    await capture("enlarged","#component-state-text-size")
    await page.pressKey("Home","Home",36)
    await until(page,`${range}.getAttribute('aria-valuetext')==='Small'`)
    for(let i=0;i<Number(initial);i++) await page.pressKey("ArrowRight","ArrowRight",39)
    await until(page,`${range}.value===${JSON.stringify(initial)}`)
    await jump(page,133)
    for (const [step,label] of [["dialog","Open dialog"],["sheet","Bottom sheet"]] as const) {
      const trigger=named(label,".component-state")
      await click(page,trigger)
      const surface=`dialog.overlay--${step}:modal[aria-modal=true] > .overlay__surface`
      await until(page,`document.activeElement?.closest(${JSON.stringify(surface)})`)
      await capture(step,surface)
      expect(await page.evaluate(`${element(surface)}.innerText.includes(${JSON.stringify(sessionID)})`)).toBe(true)
      await page.pressEscape()
      await until(page,`!document.querySelector('dialog[open]') && document.activeElement===(${trigger})`)
    }
    await jump(page,135)
    await page.setReducedMotion(true)
    await until(page,rendered('.component-state [data-motion="off"]'))
    await capture("reduced",destination(135))
  })
  await unchanged("components", before)
},scenarioLimit)

test("Wide connected: local annotations can be drawn and undone without a grant or a sent instruction",async () => {
  const before=await state()
  await visit("drawing", async ({page,capture})=>{
    await jump(page,31)
    await select(page,'.interaction-idle [aria-label="Draw on this page"]')
    await until(page,rendered('.interaction-draw-tools'))
    await page.mouse("mousePressed",450,300)
    await page.mouse("mouseMoved",560,420,true)
    await page.mouse("mouseReleased",560,420)
    await until(page,"document.querySelectorAll('.interaction-control__screen-ink path').length===1")
    await capture("ink",".interaction-draw-tools")
    const undo='.interaction-draw-tools [aria-label="Undo stroke"]'
    const visible=await page.evaluate(`(() => {const button=${element(undo)},r=button.getBoundingClientRect();return button.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2))})()`)
    if (visible) await select(page,undo)
    if (!visible) {
      await page.pressKey("Tab","Tab",9)
      await page.evaluate(`${element(undo)}.focus()`)
      await page.pressKey("Enter","Enter",13,"\r")
    }
    expect(await page.evaluate("document.querySelectorAll('.interaction-control__screen-ink path').length")).toBe(0)
    await page.pressEscape()
    await until(page,`!document.querySelector('.interaction-draw-tools') && document.activeElement.matches('[aria-label="Draw on this page"]')`)
    await capture("cleared",".interaction-idle")
    expect(visible,"Undo stroke must be reachable at its center above the review strip").toBe(true)
  })
  await unchanged("drawing", before)
},scenarioLimit)

test("Wide connected: review markers survive a new tab and Recheck all only clears this scope's 135 markers",async()=>{
  const before=await state()
  const totals=`document.querySelector('#checkedTotal').innerText.trim()`
  const primary=`document.querySelector('#directory .review-foot .primary').innerText.trim()`
  const marks=`Array.from(document.querySelectorAll('#directory .screen-check[aria-pressed=true]'),node=>Number(node.dataset.screen))`
  await visit("mark-all",async({page,capture})=>{
    await select(page,"#opsNav .index-launch")
    await until(page,index)
    await settle(page)
    expect(await page.evaluate(totals)).toBe("0 of 135 checked")
    for (const entry of evidence.entries) {
      const check=`#directory .screen-check[data-screen="${entry.number}"]`
      await select(page,check)
      expect(await page.evaluate(`${element(check)}.ariaPressed`)).toBe("true")
    }
    expect(await page.evaluate(primary)).toBe("Recheck all")
    await capture("checked","#directory:modal")
    await select(page,"#directory .index-close")
    await until(page, `!document.querySelector('#directory') && document.activeElement.matches('#opsNav .index-launch')`)
  })
  await visit("recheck",async({page,capture})=>{
    await select(page,editor)
    await typeText(page,"retain my draft")
    await select(page,"#opsNav .index-launch")
    await until(page,index)
    await settle(page)
    expect(await page.evaluate(marks)).toEqual(evidence.entries.map(entry=>entry.number))
    expect(await page.evaluate(totals)).toBe("135 of 135 checked")
    expect(await page.evaluate(primary)).toBe("Recheck all")
    await select(page,"#directory .review-foot .primary")
    await until(page,`location.hash==="#screen/1" && document.querySelector('#checkBar [data-action=check]').ariaPressed==='false'`)
    expect(await page.evaluate(`${input}.value`)).toBe("retain my draft")
    await select(page,"#checkBar [data-action=screens]")
    await until(page,index)
    await settle(page)
    expect(await page.evaluate(marks)).toEqual([])
    expect(await page.evaluate(primary)).toBe("Start review")
    await capture("cleared","#directory:modal")
    await page.pressEscape()
    await until(page,`!document.querySelector('#directory') && document.activeElement.matches('#checkBar [data-action=screens]')`)
    await select(page,"#checkBar [data-action=exit]")
    await until(page, `!location.hash && ${input}?.value==='retain my draft'`)
  })
  await unchanged("markers", before)
},scenarioLimit)

for (const [id,next,label] of [[79,71,"Session library"],[116,115,"Mac setup"]] as const) {
  test(`Wide connected: tool and interaction prerequisites recover to real scoped pages without invoking a tool or requesting a target: #${id} to #${next}`,async()=>{
    const before=await state()
    await visit(`prerequisite-${id}`,async({page,observer,capture})=>{
      await select(page,editor)
      await typeText(page,"unsent")
      await jump(page,id)
      const body=".suite-page .preferences__body"
      expect(await page.evaluate(`document.activeElement.matches('.suite-page h1')`)).toBe(true)
      await page.pressKey("/","Slash",191,"/")
      expect(await page.evaluate(`document.activeElement.ariaLabel`)).toBe("Find a page")
      await page.pressEscape()
      await until(page,`document.activeElement.matches('.suite-page h1')`)
      await page.pressEscape()
      await until(page,`!location.hash && ${input}?.value==='unsent' && document.activeElement.matches('.index-launch')`)
      await jump(page,id)
      if(id===116){
        await waitForReplies(observer)
        const start=observer.trace.length
        await click(page,named("Refresh interaction status",body))
        await settled(()=>Promise.resolve(observer.trace.slice(start).some(row=>row.event==="result" && row.operation==="session.interaction.status")),()=>"No new status receipt")
        await waitForReplies(observer)
        const refreshed=observer.trace.slice(start)
        verifyRead(refreshed,"session.interaction.status",sessionID)
        expect(refreshed.filter(row=>row.event==="request"&&row.operation==="session.interaction.status")).toHaveLength(1)
        await until(page,`${element(destination(id))}?.innerText.includes('No active target')`)
      }
      await waitForReplies(observer)
      const leave=observer.trace.length
      await click(page,named(label,body))
      await until(page,`location.hash==="#screen/${next}" && ${rendered(destination(next))}`)
      await settle(page)
      await observer.flush()
      expect(observer.trace.slice(leave).filter(row=>row.operation==="session.interaction.status" && row.event==="request")).toHaveLength(0)
      expect(await page.evaluate(rendered(destination(id)))).toBe(false)
      await waitForReplies(observer)
      if(next===115) verifyRead(observer.trace,"session.interaction.capabilities",sessionID)
      await capture("recovery",destination(next))
      if (next===71) {
        expect(await page.evaluate("location.pathname")).toBe("/remote/sessions")
        await jump(page,79)
        expect(await page.evaluate("location.pathname")).toBe("/remote/sessions")
        await until(page,rendered(destination(79)))
        await click(page,named(label,body))
        await until(page,`location.hash==="#screen/71" && ${rendered(destination(71))}`)
        await capture("same-route",destination(71))
        expect(await page.evaluate(rendered(destination(id)))).toBe(false)
        await waitForReplies(observer)
        expect(observer.trace.slice(leave).filter(row=>row.operation==="session.interaction.status")).toEqual([])
      }
    },[],sizes[1])
    await unchanged(`prerequisites-${id}`, before)
  },scenarioLimit)
}

for(const size of sizes) test(`Wide connected: ${size.join("×")} additional entry routes and local public navigation`,async()=>{
  const before=await state()
  const scope=await inTab(run,size,async(page,observer)=>openSelected(page,observer,run,sessionID))
  const extra = async(name:string,path:string,target:string,action?:(page:Page)=>Promise<void>)=>{
    await inTab(run,size,async(page,observer)=>{
      const key = `extra-${size[0]}-${name}`
      const url = new URL(path,run.origin)
      strict.equal(url.origin,run.origin)
      await page.navigate(url.href)
      await until(page,`location.origin === ${JSON.stringify(run.origin)} && location.pathname === ${JSON.stringify(url.pathname)} && ${rendered(target)}`)
      await settle(page)
      const record=async (name:string,selector:string)=>{
        const frame=await inspect(page,selector)
        const original=await evidence.capture(page,name)
        await observer.flush()
        if (observer.generation()) await waitForReplies(observer)
        const failures=page.networkFailures()
        await evidence.record(name,{path,target:selector,frame,original,audit:await audit(page),network:observer.trace,failures})
        expect(frame.phone).toBe(false)
        expect(frame.viewport).toEqual([...size,1])
        expect(frame.targetOnScreen).toBe(true)
        expect(frame.overflow).toBe(0)
        expect(frame.errors).toEqual([])
        expect(failures).toEqual([])
        verifyNetwork(scope,observer.trace)
        expect(observer.duplicates()).toEqual([])
      }
      if(name==="landing"){
        await until(page,rendered(".telemetry-consent"))
        await waitForReplies(observer)
        verifyRead(observer.trace,"workspace.list",undefined,row=>row.sessionsOnly===true)
        verifyRead(observer.trace,"session.list",undefined,row=>row.workspaceID===scope.workspaceID)
        expect(await page.evaluate("Array.from(document.querySelectorAll('.atelier-tabs [role=tab]'),n=>n.innerText.trim())")).toEqual(["Board","Focus","Timeline"])
      }
      await record(key,target)
      if(name==="landing"){
        const draft=element(target)
        const layout=await landingLayout(page)
        await evidence.record(key+"-layout",layout)
        verifyLanding(layout)
        await select(page,".landing__dock .landing-starter")
        await until(page,`document.activeElement===${draft}`)
        const text=await page.evaluate(`${draft}.value`,decodeString)
        expect(text).toBe("Explain this repository")
        expect(await page.evaluate(`[${draft}.selectionStart,${draft}.selectionEnd]`)).toEqual([text.length,text.length])
        await select(page,"#atelier-tab-board")
        await until(page,rendered('.new-session-composer .landing-view-empty[data-layout="board"]'))
        await settle(page)
        const board=await landingLayout(page)
        verifyLanding(board)
        expect(board.editorTop).toBe(layout.editorTop)
        await select(page,"#atelier-tab-focus")
        await until(page,`!(${rendered('.new-session-composer .landing-view-empty')})`)
        await settle(page)
        expect(await page.evaluate(`${draft}.value`)).toBe(text)
        await record(key+"-restored",target)
        const restored=await landingLayout(page)
        await evidence.record(key+"-views",{board,restored})
        verifyLanding(restored)
        expect(restored.editorTop).toBe(layout.editorTop)
      }
      if(action){
        await action(page)
        await settle(page)
        expect(await page.evaluate("location.origin")).toBe(run.origin)
        await record(key+"-after",name==="changelog"?".release__inline-filters [aria-pressed=true]":".docs-article h1")
      }
    })
  }
  await extra("landing","/remote",".new-session-composer textarea")
  await extra("invite","/remote/invite","[data-invite-card] [role=alert]")
  await extra("missing","/remote/missing-entry",".not-found h1")
  await extra("site","/",".hero__headline",async page=>{
    await click(page,named("Get started",".hero"))
    await until(page,`location.pathname==='/docs/getting-started' && document.querySelector('.docs-article h1')?.innerText==='Getting started'`)
  })
  await extra("docs","/docs",".docs--index h1",async page=>{
    await select(page,'.card-grid .card__link[href="/docs/installation"]')
    await until(page,`location.pathname==='/docs/installation' && document.querySelector('.docs-article h1')?.innerText==='Installation'`)
  })
  await extra("changelog","/changelog",".docs--changelog h1",async page=>{
    await click(page,named("Added",".release__inline-filters"))
    await until(page,`document.querySelector('.release__inline-filters [aria-pressed=true]')?.innerText==='Added'`)
    expect(await page.evaluate(`(() => { const tags=Array.from(document.querySelectorAll('.release__change h4'));return tags.length>0 && tags.every(n=>n.innerText.trim().toLowerCase()==='added') })()`)).toBe(true)
  })
  await unchanged(`extra-${size[0]}`, before)
},scenarioLimit)

async function settledInventory(page: Page, observer: PhoneObserver, scope: WideScope) {
  await settled(async () => {
    await observer.flush()
    return observer.trace.some(row => row.event === "request" && row.operation === "workspace.list" && row.sessionsOnly === false)
  }, () => "Missing initial workspace preload")
  await settle(page)
  await waitForReplies(observer)
  strict(observer.selected(scope.sessionID), "Lost the selected Session before acting")
  verifyNetwork(scope, observer.trace)
  verifyRead(observer.trace, "workspace.list", undefined, row => row.sessionsOnly === false)
  const inventory = verifyRead(observer.trace, "workspace.list", undefined, row => row.sessionsOnly === true)
  strict.deepEqual(inventory.workspaces, [{ id: scope.workspaceID, local: true }])
  verifyRead(observer.trace.slice(observer.trace.indexOf(inventory) + 1), "session.list", undefined, row => row.workspaceID === scope.workspaceID)
}

test("Wide connected: a real Session pin survives a separate view and unpin restores only that Session",async()=>{
  const before=await state()
  expect(before.pin).toBeNull()
  const more=".session-actions--page .session-page__more"
  const changePin=async ({page,observer,capture,scope}:Visit,action:"Pin"|"Unpin")=>{
    await jump(page,73)
    expect(await page.evaluate(`document.querySelector('.session-actions--page').dataset.sessionId`)).toBe(sessionID)
    await select(page,more+" summary")
    await until(page,`${named(action,more)}?.disabled === false`)
    if (action === "Unpin") await capture("reopened",more)
    await settledInventory(page,observer,scope)
    const operation = action === "Pin" ? "session.pin" : "session.unpin"
    const next = action === "Pin" ? "Unpin" : "Pin"
    await click(page,named(action,more))
    await until(page,`${named(next,more)}?.disabled === false`)
    await settled(async () => {
      await observer.flush()
      return observer.trace.some(row => row.event === "fact" && row.kind === `${operation}ned`)
    }, () => `No live fact for ${operation}`)
    await waitForReplies(observer, scope)
    verifyNetwork(scope,observer.trace,[operation])
    await capture("settledView",more)
  }
  await visit("pin",async context=>{
    await changePin(context,"Pin")
    const pinned=await state()
    expect(typeof pinned.pin).toBe("number")
    expect(pinned.neighbor).toBe(before.neighbor)
    expect(pinned.epoch).toBe(before.epoch)
    expect(pinned.lease.parts.autonomy).toBe(before.lease.parts.autonomy)
    await evidence.record("pin-state",{before,pinned})
  },["session.pin"])
  await visit("unpin",context=>changePin(context,"Unpin"),["session.unpin"])
  const final=await state()
  expect(final.pin).toBeNull()
  expect(final.neighbor).toEqual(before.neighbor)
  expect(final.epoch).toBe(before.epoch)
  expect(final.lease.parts.autonomy).toBe(before.lease.parts.autonomy)
  await evidence.record("unpin-state",final)
},scenarioLimit)

for (const kind of ["offline", "restart"] as const) {
  const action = kind === "offline" ? "take the browser offline" : "restart the private service"
  test(`Wide connected: ${action} and recover the same Session and draft without a send`, async () => {
    const before = await state()
    const name = kind === "offline" ? "offline" : "recover"
    await visit(name, async ({page, observer, capture, scope}) => {
      const started = await page.evaluate("performance.timeOrigin")
      const sessionURL = await page.evaluate("location.href", decodeString)
      const field = element(".composer-resident textarea.composer__input")
      const selection = `[${field}?.value,${field}?.selectionStart,${field}?.selectionEnd,${field}?.selectionDirection]`
      const draft = ["still unsent", 11, 12, "backward"]
      await select(page, editor)
      await typeText(page, "still unsent")
      await page.pressKey("ArrowLeft", "ArrowLeft", 37, undefined, 8)
      expect(await page.evaluate(selection)).toEqual(draft)
      await capture("before", editor)
      await settledInventory(page, observer, scope)
      const previous = observer.generation()
      const owner = run.serviceEpoch()
      const offset = observer.trace.length
      const boundary = { kind, offset }
      await evidence.record(`${name}-boundary`, { ...boundary, previous, owner, started, draft })
      if (kind === "offline") {
        try {
          await page.notifyOffline()
          await until(page, "!navigator.onLine")
          await settled(() => Promise.resolve(!observer.active().length && observer.trace.slice(offset).some(row =>
            row.event === "close" && row.generation === previous)), () => "The selected browser socket did not close while offline")
          await page.setOffline(true)
          await until(page, "!navigator.onLine")
          strict.equal(observer.generation(), previous)
          expect(await page.evaluate(selection)).toEqual(draft)
          await capture("disconnected", ".composer-resident textarea.composer__input")
          await observer.flush()
          strict.deepEqual(observer.active(), [])
          strict.equal(observer.generation(), previous)
          expect(await page.evaluate("navigator.onLine")).toBe(false)
        } finally { await page.setOffline(false) }
        await until(page, "navigator.onLine")
        strict.equal(run.serviceEpoch(), owner)
      } else {
        await run.restart()
        strict.notEqual(run.serviceEpoch(), owner)
      }
      const current = kind === "offline" ? previous + 1 : previous
      await settled(async () => {
        await observer.flush()
        const rows = observer.trace.slice(offset)
        return observer.generation() === current && observer.selected(sessionID) && recoveryReads.every(operation =>
          rows.some(row => row.event === "result" && row.generation === current && row.operation === operation))
      }, () => `Missing current subscriptions or reads after ${action}`)
      await until(page, `${pageTitle} && ${rendered(editor)} && ${rendered(".telemetry-consent")}`)
      await waitForReplies(observer)
      await settle(page)
      expect(await page.evaluate("performance.timeOrigin")).toBe(started)
      expect(await page.evaluate("location.href")).toBe(sessionURL)
      expect(await page.evaluate(selection)).toEqual(draft)
      expect(await page.evaluate(`new URLSearchParams(location.search).get('session_id')`)).toBe(sessionID)
      expect(await page.evaluate(`new URLSearchParams(location.search).get('device_id')`)).toBe(run.deviceID)
      await capture("after", editor)
      return boundary
    })
    const after = await state()
    await evidence.record(`${name}-state`, { before, after })
    if (kind === "offline") await run.assertUnchanged(before, after)
    if (kind === "restart") {
      expect(after.epoch).not.toBe(before.epoch)
      expect(after.snapshot).toBe(before.snapshot)
      expect(after.neighbor).toBe(before.neighbor)
      expect(after.pending).toBe(before.pending)
      expect(after.consent).toEqual(before.consent)
      expect(after.meetings).toBe(before.meetings)
      expect(after.interaction).toBe(before.interaction)
      expect(after.pin).toBe(before.pin)
    }
  }, 420_000)
}
