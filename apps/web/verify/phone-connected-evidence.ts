import { strict } from "node:assert"
import { createHash } from "node:crypto"
import { mkdir, mkdtemp, readFile, readdir, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { isAbsolute, join } from "node:path"
import { decodeArray, decodeNumber, decodeRecord, decodeString, type Page, until } from "./cdp"
import { idle, nav, tabs } from "./phone-connected-actions"
import type { PhoneRuntime } from "./phone-connected-runtime"

export const dimensions = [
  [320, 568],
  [375, 812],
  [390, 844],
  [430, 932],
] as const
export type Destination = {
  id: string
  number: number
  title: string
  page: number
  group: string
  specimens: string[]
  sourceCommands: string[]
}
export type Evidence = Awaited<ReturnType<typeof startEvidence>>
export type PhoneAudit = Awaited<ReturnType<typeof phoneAudit>>
const hash = (data: Uint8Array) => createHash("sha256").update(data).digest("hex")

export async function phoneAudit(path: string | undefined, frozen: Record<string, unknown>) {
  strict(path && isAbsolute(path) && path === frozen.auditPath, "Use the pinned phone render audit path")
  const bytes = await readFile(path)
  const sha256 = hash(bytes)
  strict.equal(sha256, frozen.auditRender, "Phone render audit changed")
  const script = bytes.toString("utf8")
  strict(script.includes("globalThis.auditRender = auditRender;"), "Missing render audit entry point")
  return async (page: { evaluate(expression: string): Promise<unknown> }, frame: Record<string, unknown>) => {
    const audit = decodeRecord(await page.evaluate(`(() => {
      if ('auditRender' in globalThis) throw Error('Unexpected render audit on this page')
      const startedAt = performance.now()
      try {
        ${script}
        return { ...globalThis.auditRender(), startedAt, checkedAt:performance.now(), screen:document.querySelector('.phone')?.dataset.phoneScreen,
          viewport:[innerWidth,innerHeight], scroll:document.querySelector('.phone__scroll')?.scrollTop }
      } finally { delete globalThis.auditRender }
    })()`))
    const viewport = decodeRecord(frame.viewport)
    strict.equal(audit.screen, frame.screen)
    strict.deepEqual(audit.viewport, [viewport.width, viewport.height])
    strict.equal(audit.scroll, decodeRecord(frame.scroll).top)
    strict(decodeNumber(frame.atMs) <= decodeNumber(audit.startedAt) && decodeNumber(audit.startedAt) <= decodeNumber(audit.checkedAt))
    const findings = decodeArray(decodeRecord)(audit.findings)
    const counts = decodeRecord(audit.counts)
    const levels = ["error", "warning", "info"]
    for (const level of levels) strict.equal(counts[level], findings.filter(row => row.level === level).length)
    strict(findings.every(row => levels.includes(decodeString(row.level)) && decodeString(row.code).length > 0))
    return { ...audit, sha256 }
  }
}

async function contract() {
  const path = process.env.YCODING_PHONE_LAYOUT
  if (!path || !isAbsolute(path))
    throw new Error("Set YCODING_PHONE_LAYOUT to the absolute path of the approved layout.json")
  const bytes = await readFile(path)
  strict.equal(
    hash(bytes),
    "1958e93b126eefbd05a91b19d7127741658192bfe06b9a6fefd5b8adadf225f0",
    "The approved layout changed",
  )
  const reference = decodeRecord(JSON.parse(bytes.toString("utf8")))
  strict.equal(reference.approvedArchive, "bcd30f88b5a6e1d2709fec6b9050271709d2ab8bdb9a8ccd3a63233f8f9a40bf")
  const collections = decodeRecord(reference.collections)
  const destinations = decodeArray(decodeRecord)(reference.pairs).map((item, index): Destination => {
    const id = decodeString(item.id)
    strict.match(id, /^[a-z][a-zA-Z]*$/)
    strict.equal(item.page, index + 4)
    strict.equal(item.number, index + 1)
    const specimens = decodeArray(decodeArray(decodeString))(collections[id] ?? []).map((row) => decodeString(row[0]))
    return {
      id,
      number: index + 1,
      page: index + 4,
      title: decodeString(item.title),
      group: decodeString(item.group),
      sourceCommands: decodeArray(decodeString)(item.sourceCommands),
      specimens,
    }
  })
  strict.equal(destinations.length, 157)
  strict.equal(new Set(destinations.map((item) => item.id)).size, 157)
  strict.equal(new Set(destinations.flatMap((item) => item.sourceCommands)).size, 138)
  strict.equal(destinations.filter((item) => item.sourceCommands.length).length, 84)
  strict.equal(destinations.flatMap((item) => item.specimens).length, 53)
  return { destinations, reference: hash(bytes) }
}

export async function startEvidence(run: PhoneRuntime) {
  const inventory = await contract()
  const directory = await mkdtemp(join(tmpdir(), "connected-"))
  const record = async (key: string, data: unknown) => {
    strict.match(key, /^[a-zA-Z0-9-]+$/)
    await writeFile(join(directory, key + ".json"), JSON.stringify(data, null, 2) + "\n", { flag: "wx", mode: 0o600 })
  }
  const capture = async (page: Page, name: string) => {
    strict.match(name, /^[a-zA-Z0-9-]+$/)
    const png = Buffer.from(await page.screenshot(), "base64")
    const path = `originals/${name}.png`
    await writeFile(join(directory, path), png, { flag: "wx", mode: 0o600 })
    strict(png.subarray(0, 8).equals(Buffer.from([137, 80, 78, 71, 13, 10, 26, 10])))
    strict.equal(png.subarray(12, 16).toString("ascii"), "IHDR")
    const actual = await readFile(join(directory, path))
    strict.equal(hash(actual), hash(png))
    return { path, sha256: hash(png), width: png.readUInt32BE(16), height: png.readUInt32BE(20) }
  }
  await mkdir(join(directory, "originals"), { mode: 0o700 })
  const state = async (page: Page, id: string, state: string) => {
    const key = `state-${id}-${state}`
    const frame = await inspectPhone(page)
    const original = await capture(page, key)
    await record(key, { build: run.build, id, state, frame, original, events: await events(page) })
    strict.equal(frame.screen, id)
  }
  const assets = process.env.YCODING_RELAY_ACCEPTANCE_ASSETS ?? join(import.meta.dir, "../dist")
  const files: Record<string, string> = {}
  for (const path of (await readdir(assets, { recursive: true })).sort()) {
    const file = Bun.file(join(assets, path))
    if ((await file.stat()).isFile()) files[path] = hash(await file.bytes())
  }
  strict.equal(files["index.html"]?.slice(0, 16), run.build)
  await record("build", { build: run.build, files, version: run.version, platform: process.platform, architecture: process.arch })
  await record("inventory", {
    ...inventory,
    build: run.build,
    browser: "Chromium mobile emulation",
    dimensions,
    expectedLayouts: 636,
  })
  console.info(`Connected phone evidence: ${directory}`)
  return { directory, destinations: inventory.destinations, record, capture, state }
}

export async function tracePhone(page: Page, sheet = false) {
  await page.injectOnNewDocument(`(() => {
    const events = []
    const layers = ${sheet}
    const push = event => {
      if (!event.isTrusted || events.length >= 2048) return
      if (event.type === 'keydown' && event.key !== 'Escape') return
      const point = event.changedTouches?.[0] ?? event
      const node = event.target?.closest?.('button, a, input, textarea, dialog, [role=switch], [data-session-id], [data-message-id]')
      events.push({atMs:performance.now(), stamp:event.timeStamp, action:event.type, x:point.clientX,y:point.clientY,
        ...(layers ? {key:event.key, touches:event.touches?.length, finger:point.identifier,
          bubble:event.target?.matches?.('.phone-prompt__bubble')===true,
          selected:getSelection()?.isCollapsed===false, label:node?.getAttribute('aria-label') ?? (node?.localName==='button' ? node.innerText.trim().slice(0,128) : undefined),
          shellID:node?.closest('[data-shell-id]')?.dataset.shellId,dialog:document.querySelector('dialog[open]')?.getAttribute('aria-label') ?? null} : {}),
        screen:document.querySelector('.phone')?.dataset.phoneScreen,kind:node?.localName,
        destination:node?.dataset.destination, sessionID:node?.closest('[data-session-id]')?.dataset.sessionId,
        messageID:node?.closest('[data-message-id]')?.dataset.messageId, inputType:event.inputType,
        scrollTop:event.type === 'scroll' ? event.target.scrollTop : undefined})
    }
    for (const event of [...(layers ? ['keydown','cancel','touchstart','touchmove','touchcancel','touchend'] : []),'pointerdown','pointerup','pointercancel','click','input','scroll','offline','online','resize','popstate']) addEventListener(event,push,true)
    if (layers) {
      const dialogs = new MutationObserver(changes=>{
        for (const change of changes) {
          const node=change.target
          if (events.length>=2048 || node.localName!=='dialog' || !node.open || change.oldValue!==null)continue
          events.push({action:'modal',atMs:performance.now(),screen:document.querySelector('.phone')?.dataset.phoneScreen,
            dialog:node.getAttribute('aria-label'),kind:'dialog'})
        }
      })
      dialogs.observe(document,{attributes:true,attributeOldValue:true,attributeFilter:['open'],subtree:true})
      addEventListener('pagehide',()=>dialogs.disconnect(),{once:true})
    }
    Object.defineProperty(window,'__observedPhoneEvents',{value:events})
  })()`)
}

export const events = (page: Page) => page.evaluate(`window.__observedPhoneEvents`, decodeArray(decodeRecord))

const loadingLabels = [
  "Opening folder…", "Checking agents and resources…", "Loading projects…", "Looking for chats…",
  "Checking account and connecting to machine…", "Reading the selected family…", "Opening chat…", "Opening this workspace…",
  "Checking workspaces…", "Reading the catalog…", "Loading meetings…", "Reading runtime health…", "Checking push support…",
  "Loading Dots connection…", "Reading servers and templates…", "Reading agent defaults…", "Reading provider profiles…",
]

const destinationState = `(() => {
  const host = document.querySelector('.phone[data-phone-screen]')
  const page = host?.querySelector('.phone__page')
  const id = host?.dataset.phoneScreen
  const selected = {
    deviceID: host?.dataset.phoneDevice ?? null,
    workspaceID: host?.dataset.phoneWorkspace ?? null,
    sessionID: host?.dataset.phoneSession ?? null,
    viewID: host?.dataset.phoneView ?? null,
    connected: host?.dataset.phoneConnected === 'true',
  }
  const busy = page?.getAttribute('aria-busy') !== 'false' || !!page?.querySelector('[aria-busy="true"],.loading-placeholder')
  const settled = () => {
    if (busy || !selected.connected || !selected.workspaceID || !page?.innerText.trim() || document.querySelector('dialog[open]')) return false
    if ([...page.querySelectorAll('.phone-notice')].some(node => ${JSON.stringify(loadingLabels)}.includes(node.innerText.trim()))) return false
    if (id === 'focus') return !!selected.viewID && !!page.querySelector('ol[aria-label="Conversation"]')
    if (id === 'directory') return !!page.querySelector('input[aria-label="Filter folders"]')
    if (id === 'mention') return !!page.querySelector('input[aria-label="Search mentions"]') && !!page.querySelector('.pd-rows :is(button,.phone-notice)')
    if (id === 'newproject') return !!page.querySelector('form[aria-label="Create project"]')
    if (['projects', 'project', 'members', 'projectsettings', 'remove'].includes(id)) return !!page.querySelector('button[aria-label="Refresh projects"],[data-project-id]')
    if (id === 'usage') return !!page.querySelector('.usage-features')
    if (id === 'explore' || id === 'search') return page.querySelectorAll('[data-destination]').length === 157
    return true
  }
  return { screen:id ?? null, selected, busy, ready:settled(),
    sessionID:new URLSearchParams(location.search).get('session_id'), deviceID:new URLSearchParams(location.search).get('device_id') }
})()`

export async function waitForDestination(page: Page, id: string) {
  await until(page, `((state) => state.screen === ${JSON.stringify(id)} && state.ready)(${destinationState})`)
}

const inspect = `(() => {
  const host = document.querySelector('.phone[data-phone-screen]')
  const page = host?.querySelector('.phone__page')
  const scroller = host?.querySelector('.phone__scroll')
  const menu = document.querySelector('${nav}')
  const dialog = document.querySelector('dialog[open]')
  const scope = dialog ?? host ?? document.body
  const bounds = node => {
    const r = node.getBoundingClientRect()
    return {x:r.x,y:r.y,width:r.width,height:r.height}
  }
  const name = node => node.getAttribute('aria-label') || node.labels?.[0]?.innerText || node.innerText?.trim() || node.getAttribute('title') || ''
  const show = node => node.getClientRects().length && !node.closest('[inert],[hidden],[aria-hidden=true]') && getComputedStyle(node).visibility === 'visible'
  const seen = rect => rect.y + rect.height > 0 && rect.x + rect.width > 0 && rect.x < innerWidth && rect.y < innerHeight
  const probe=document.createElement('div')
  probe.style.cssText='position:fixed;visibility:hidden;pointer-events:none;contain:strict;width:0;height:0;inset:0 auto auto 0;padding:env(safe-area-inset-top) env(safe-area-inset-right) env(safe-area-inset-bottom) env(safe-area-inset-left)'
  document.documentElement.append(probe)
  const safeArea = ['Top','Right','Bottom','Left'].map(side=>parseFloat(getComputedStyle(probe)['padding'+side]))
  probe.remove()
  const layer = node => node.closest('dialog') ? 'sheet' : scroller?.contains(node) ? 'content' : 'fixed'
  const owner = node => Object.fromEntries(['session-id','message-id','task-id','shell-id','call-id','destination','action','tab','project-id','revision'].flatMap(key=>{
    const id = node.closest('[data-'+key+']')?.getAttribute('data-'+key)
    return id ? [[key,id]] : []
  }))
  const clippedBounds = (node,r) => {
    let left=Math.max(0,r.x),top=Math.max(0,r.y),right=Math.min(innerWidth,r.x+r.width),bottom=Math.min(innerHeight,r.y+r.height)
    for(let n=node.parentElement;n;n=n.parentElement){
      const cs=getComputedStyle(n),box=n.getBoundingClientRect()
      if(cs.overflowX!=='visible'){left=Math.max(left,box.left);right=Math.min(right,box.right)}
      if(cs.overflowY!=='visible'){top=Math.max(top,box.top);bottom=Math.min(bottom,box.bottom)}
      if(n===scope) break
    }
    return right>left && bottom>top ? [left,top,right-left,bottom-top] : null
  }
  const controls = Array.from(scope.querySelectorAll('a[href],button,input:not([type=hidden]),select,textarea,summary,[role=switch],[role=button],[role=tab],[role=checkbox],[role=radio],[role=option]')).filter(show)
  const details = controls.map((node,i) => {
    const r = bounds(node), cs = getComputedStyle(node)
    const center = document.elementFromPoint(r.x + r.width/2, r.y + r.height/2)
    const inline = node.matches('a[href]') && cs.display === 'inline' && node.closest('p,li,article') !== null
    const icon = node.querySelector('svg,img')
    return {i, role: node.getAttribute('role') ?? node.localName, name: name(node).slice(0,128), id:node.dataset.destination,
      ...r, visibleBox:clippedBounds(node,r), owner:owner(node), layer:layer(node),header:Boolean(node.closest('.phone__header')),
      messageMenu:node.hasAttribute('data-message-menu'),description:node.getAttribute('aria-description'), checked:node.getAttribute('aria-checked'), pressed:node.getAttribute('aria-pressed'),
      aria:node.getAttribute('aria-label'), kind:node.getAttribute('type'), classes:node.getAttribute('class'),
      ink:cs.color, fill:cs.backgroundColor, radius:cs.borderRadius, size:cs.fontSize, weight:cs.fontWeight,
      disabled:node.matches(':disabled,[aria-disabled=true]'), inline, visible:seen(r), hit:node.contains(center),
      icon: icon ? bounds(icon) : null, tab:menu?.contains(node) ?? false, current:node.getAttribute('aria-current')}
  })
  const overlaps = []
  const text = []
  const walker = document.createTreeWalker(scope, NodeFilter.SHOW_TEXT)
  const canvas = document.createElement('canvas').getContext('2d')
  for(let t = walker.nextNode(); t; t = walker.nextNode()) {
    const p = t.parentElement, value = t.nodeValue.trim()
    if (!p || !value || !show(p) || p.closest('script,style,svg')) continue
    const range = document.createRange()
    range.selectNodeContents(t)
    const style = getComputedStyle(p), boxes = Array.from(range.getClientRects())
    if (!boxes.length) continue
    const r = range.getBoundingClientRect()
    if (!seen(r) || !r.width || !r.height) continue
    const clipped = p.closest('[style*="text-overflow"]') || style.textOverflow === 'ellipsis' || style.overflowX === 'hidden' || style.overflowX === 'clip'
    const control = controls.findIndex(c=>c.contains(t))
    canvas.font = [style.fontStyle,style.fontWeight,style.fontSize,style.fontFamily].join(' ')
    const metric = canvas.measureText(value)
    const baseline = r.y + (r.height + metric.fontBoundingBoxAscent - metric.fontBoundingBoxDescent) / 2
    const inkMid = baseline + (metric.actualBoundingBoxDescent - metric.actualBoundingBoxAscent)/2
    text.push({control,layer:layer(p),owner:owner(p),header:Boolean(p.closest('.phone__header')),classes:p.getAttribute('class'),
      inkTop:boxes.length===1?baseline-metric.actualBoundingBoxAscent:null, inkBottom:boxes.length===1?baseline+metric.actualBoundingBoxDescent:null,
      label:value.slice(0,96),x:r.x,y:r.y,width:r.width,height:r.height,lines:boxes.length,
      clipped:Boolean(clipped), family:style.fontFamily, weight:style.fontWeight, size:style.fontSize, color:style.color,
      baseline:boxes.length===1?baseline:null, inkMid:boxes.length===1?inkMid:null})
  }
  for (const a of details) for (const b of details.slice(a.i+1)) {
    if (!a.visible || !b.visible || a.inline || b.inline || controls[a.i].contains(controls[b.i])) continue
    if (a.x+a.width>b.x+0.1 && b.x+b.width>a.x+0.1 && a.y+a.height>b.y+0.1 && b.y+b.height>a.y+0.1) {
      const x=(Math.max(a.x,b.x)+Math.min(a.x+a.width,b.x+b.width))/2
      const y=(Math.max(a.y,b.y)+Math.min(a.y+a.height,b.y+b.height))/2
      const stack = document.elementsFromPoint(x,y)
      if (stack.includes(controls[a.i]) && stack.includes(controls[b.i])) overlaps.push([a.name,b.name])
    }
  }
  const small = details.filter(c=>!c.inline && (c.width<44 || c.height<44)).map(c=>[c.name,c.width,c.height])
  const escaped = details.filter(c=>!c.inline && c.visible && (c.x<-.5 || c.x+c.width>innerWidth+.5)).map(c=>[c.name,c.x,c.width])
  const exposed = details.filter(c=>c.visible && c.width>0 && c.height>0 && !c.inline && !c.disabled && !c.hit && c.y>=0 && c.y+c.height<=innerHeight)
    .filter(c=>!scroller || !scroller.contains(controls[c.i]) || (c.y>=bounds(scroller).y && c.y+c.height<=bounds(scroller).y+bounds(scroller).height))
    .map(c=>[c.name,c.x,c.y])
  const labels = text.filter(t=>!t.clipped && (t.x<-.5 || t.x+t.width>innerWidth+.5)).map(t=>[t.label,t.x,t.width])
  const tabHits = details.filter(c=>c.tab)
  const tabLabels = tabHits.map(c=>{const label=text.find(t=>t.control===c.i);return {name:c.name, height:c.height,
    x:c.x+c.width/2, y:c.y, iconX:c.icon?c.icon.x+c.icon.width/2:null, iconY:c.icon?c.icon.y+c.icon.height/2-c.y:null,
    labelX:label?label.x+label.width/2:null, labelY:label?.inkMid!=null?label.inkMid-c.y:null, color:c.ink, current:c.current}})
  const sheet = () => {
    if (!dialog) return null
    const surface=dialog.querySelector('.overlay__surface'), header=dialog.querySelector('.phone-sheet__head')
    const title=header?.querySelector('h2'), close=header?.querySelector('button'), body=surface?.querySelector('.overlay__body')
    if (!surface || !header || !body || !title || !close) return null
    const panel=bounds(surface), region=bounds(dialog), grip=getComputedStyle(header,'::before')
    const css=getComputedStyle(surface), content=getComputedStyle(body)
    const headerBox=bounds(header), y=headerBox.y + parseFloat(grip.top) + parseFloat(grip.height)/2
    const headDrag={x:headerBox.x,y:headerBox.y,width:bounds(close).x-headerBox.x,height:headerBox.height}
    const rows=[...body.querySelectorAll('.phone-row, .pd-source, .pd-switch')].filter(show)
    return {surface:panel, header:headerBox, headDrag, title:title.innerText.trim(),font:getComputedStyle(title).fontSize,
      fill:css.backgroundColor,radii:[css.borderTopLeftRadius,css.borderTopRightRadius],
      close:bounds(close),closeCount:[...dialog.querySelectorAll('button')].filter(n=>n.getAttribute('aria-label')?.startsWith('Close ')).length,
      handle:{width:parseFloat(grip.width), height:parseFloat(grip.height),offset:parseFloat(grip.top),hit:header.contains(document.elementFromPoint(innerWidth/2,y))},
      scrim:{x:region.x,y:region.y,width:region.width,height:panel.y-region.y,hit:document.elementFromPoint(innerWidth/2,(region.y+panel.y)/2)===dialog},
      body:bounds(body),padding:parseFloat(content.paddingBottom),inset:parseFloat(css.paddingBottom), containment:content.overscrollBehaviorY,
      details:[...body.querySelectorAll('[data-message-id][data-shell-id]')].map(node=>({messageID:node.dataset.messageId,shellID:node.dataset.shellId})),
      excerpt:body.querySelector('.phone-excerpt')?.innerText ?? null,
      offset:body.scrollTop,extent:body.scrollHeight-body.clientHeight,overflow:body.scrollWidth-body.clientWidth,
      rows:rows.map(node=>({index:controls.indexOf(node),...bounds(node)})), focused:dialog.contains(document.activeElement),
      modal:dialog.matches(':modal'),dialogs:document.querySelectorAll('dialog[open]').length}
  }
  const documentWidth = document.documentElement.clientWidth
  return { atMs:performance.now(),safeArea,sheet:sheet(),scroller:scroller?bounds(scroller):null,
    ...${destinationState},
    theme:document.documentElement.dataset.theme, reducedMotion:matchMedia('(prefers-reduced-motion:reduce)').matches,
    standalone:matchMedia('(display-mode:standalone)').matches, online:navigator.onLine,
    focused:controls.indexOf(document.activeElement),dialog:dialog?.getAttribute('aria-label') ?? null,
    roots:document.querySelectorAll('.phone[data-phone-screen]').length,
    desktop:document.querySelectorAll('.workspace__scroll,.top-bar__switcher').length,
    viewport:{width:innerWidth,height:innerHeight,documentWidth,visualWidth:visualViewport.width,visualHeight:visualViewport.height,
      scale:visualViewport.scale,dpr:devicePixelRatio,coarse:matchMedia('(pointer:coarse)').matches},
    frame:host?bounds(host):null,canvas:host?getComputedStyle(host).backgroundColor:null,
    header:host?.querySelector('.phone__header')?bounds(host.querySelector('.phone__header')):null,
    gutters:page?[getComputedStyle(page).paddingLeft,getComputedStyle(page).paddingRight]:null,
    overflow: Math.max(document.documentElement.scrollWidth-documentWidth,host?host.scrollWidth-host.clientWidth:0,scroller?scroller.scrollWidth-scroller.clientWidth:0),
    scroll:scroller?{top:scroller.scrollTop,extent:scroller.scrollHeight-scroller.clientHeight}:null,
    prompts:dialog?[]:[...scope.querySelectorAll('.phone-prompt__bubble')].filter(show).map(node=>{
      const r=bounds(node)
      return {...r,owner:owner(node),visibleBox:clippedBounds(node,r),radius:getComputedStyle(node).borderRadius}
    }),
    tabLabels,controls:details,text,issues:{small,overlaps,escaped,exposed,labels,unnamed:details.filter(d=>!d.name).map(d=>d.i)},
    specimenLabels:page?Array.from(page.querySelectorAll('*')).filter(e=>show(e)&&e.childElementCount===0).map(e=>e.innerText?.trim()).filter(Boolean):[]}
})()`

export async function inspectPhone(page: Page) {
  await idle(page)
  return page.evaluate(inspect, decodeRecord)
}

export function checkDestination(frame: Record<string, unknown>, id: string, deviceID: string, sessionID: string | null) {
  strict.equal(frame.screen, id)
  strict.equal(frame.busy, false)
  strict.equal(frame.ready, true)
  strict(deviceID && (id === "focus" ? !!sessionID : sessionID === null))
  const workspaceID = decodeString(decodeRecord(frame.selected).workspaceID)
  strict(workspaceID.trim(), "No selected workspace")
  strict.deepEqual(frame.selected, { deviceID, workspaceID, sessionID, viewID: sessionID, connected: true })
  strict.equal(frame.sessionID, sessionID)
  strict(!decodeArray(decodeString)(frame.specimenLabels).some(label => loadingLabels.includes(label)), "A read is still in flight")
  if (id === "focus" || frame.deviceID !== null) strict.equal(frame.deviceID, deviceID)
  return { deviceID, workspaceID, sessionID }
}

export async function captureDestination(page: Page, evidence: Evidence, name: string, frame: Record<string, unknown>) {
  const original = await evidence.capture(page, name)
  strict.equal(original.width, 1170)
  strict.equal(original.height, 2532)
  const after = await inspectPhone(page)
  const binding = ["screen", "selected", "sessionID", "deviceID", "busy", "ready", "scroll", "viewport", "frame", "header", "scroller", "theme", "safeArea", "tabLabels", "specimenLabels", "controls", "text", "issues", "roots", "desktop", "canvas", "focused", "dialog", "online"]
  for (const key of binding) strict.deepEqual(after[key], frame[key], `${name}: ${key} changed while capturing`)
  return { ...original, checkedAt: after.atMs, frameAt: frame.atMs }
}

export function checkLayout(frame: Record<string, unknown>, id: string, width: number, height: number, bottom: number) {
  strict.deepEqual(frame.viewport, {
    width,
    height,
    documentWidth: width,
    visualWidth: width,
    visualHeight: height,
    scale: 1,
    dpr: 3,
    coarse: true,
  })
  strict.deepEqual(frame.safeArea, [9, 0, bottom, 0])
  strict.equal(frame.screen, id)
  strict.equal(frame.roots, 1)
  strict.equal(frame.desktop, 0)
  strict.deepEqual(frame.frame, { x: 0, y: 0, width, height })
  strict.equal(frame.overflow, 0)
  strict.equal(frame.canvas, "rgb(13, 14, 19)")
  strict.deepEqual(frame.issues, { small: [], overlaps: [], escaped: [], exposed: [], labels: [], unnamed: [] })
  for (const item of decodeArray(decodeRecord)(frame.controls)) {
    if (!item.hit || item.inline) continue
    const box = decodeArray(decodeNumber)(item.visibleBox)
    strict.equal(box.length, 4)
    const centerX = decodeNumber(item.x) + decodeNumber(item.width) / 2
    const centerY = decodeNumber(item.y) + decodeNumber(item.height) / 2
    strict(centerX >= box[0]! && centerX < box[0]! + box[2]! && centerY >= box[1]! && centerY < box[1]! + box[3]!)
  }
  const labels = decodeArray(decodeRecord)(frame.tabLabels)
  strict.deepEqual(
    labels.map((row) => row.name),
    id === "focus" ? [] : tabs,
  )
  if (id === "focus") return
  strict.equal(labels.filter((row) => row.current === "page").length, 1)
  for (const [index, row] of labels.entries()) {
    const mid = ((index + 0.5) * width) / 5
    strict.equal(row.y, height - 72 - bottom)
    strict.equal(row.height, 72)
    strict.equal(row.color, row.current === "page" ? "rgb(115, 227, 189)" : "rgb(152, 153, 172)")
    for (const [key, expected] of Object.entries({ x: mid, iconX: mid, iconY: 26, labelX: mid, labelY: 52 })) {
      strict(
        Math.abs(decodeNumber(row[key]) - expected) <= 0.51,
        `${decodeString(row.name)}: ${key} expected ${expected}, got ${String(row[key])}`,
      )
    }
  }
}
