import { strict } from "node:assert"
import { readFile } from "node:fs/promises"
import { isAbsolute } from "node:path"
import { decodeArray, decodeNumber, decodeRecord, decodeString, type Page, settled, until } from "./cdp"
import { element, idle, point } from "./phone-connected-actions"
import { blankTargets, checkReads, observePhone, type PhoneObserver } from "./phone-connected-observer"
import { supersededPages } from "./connected-inventory"
import type { PhoneRuntime } from "./phone-connected-runtime"
import { destination, editor, verifyFrame, verifyNetwork, verifyRead, verifyScreenReads, verifyVisit, type WideEvidence, type WideScope } from "./wide-connected-evidence"

export const title = "Local reading room"
export const fileName = "reading-room.txt"
export const contents = "Keep this line.\nตรวจสอบบรรทัดนี้ 🌱\n"
export const index = `document.querySelector('#directory:modal') && document.querySelectorAll('#directory .jump-to').length === 135 && document.activeElement.id === 'idxQ'`
export const panel = "#session-companion-panel:not([inert])"
export const rendered = (selector: string) => `Array.from(document.querySelectorAll(${JSON.stringify(selector)})).some(n => n.getClientRects().length && n.checkVisibility({visibilityProperty:true}) && !n.closest('[inert],[hidden],[aria-hidden=true]'))`
const review = (id: number) => `location.hash === '#screen/${id}' && !document.querySelector('#directory[open]') && window.__wide.events.includes(${id})`
const trace = `(() => {
  const state = {events:[], errors:[], input:[], frames:[], transitions:[], animations:[]}
  Object.defineProperty(window, '__wide', {value:state})
  addEventListener('error', event => state.errors.push(
    ['ResizeObserver loop completed with undelivered notifications.', 'ResizeObserver loop limit exceeded'].includes(event.message)
      ? 'resize observer loop' : 'uncaught'))
  addEventListener('unhandledrejection', () => state.errors.push('unhandled rejection'))
  addEventListener('ycoding-screen', event => state.events.push(event.detail))
  const key = n => n?.id || n?.getAttribute?.('aria-label') || n?.getAttribute?.('class') || n?.tagName
  for (const type of ['pointerdown','pointerup','click','keydown','focusin','focusout','input','scroll','animationstart','animationcancel','animationend','transitionrun','transitioncancel','transitionend']) {
    document.addEventListener(type, event => {
      if (!state.started) return
      const item = [event.timeStamp-state.started,type,key(event.target),event.isTrusted]
      if (type.startsWith('transition') || type.startsWith('animation')) state.transitions.push([...item,event.animationName || event.propertyName,event.elapsedTime])
      else state.input.push([...item,type === 'scroll' ? event.target.scrollTop : type === 'keydown' && event.key.length > 1 ? event.key : undefined])
    }, true)
  }
  state.start = selector => {
    for (const key of ['events','input','frames','transitions','animations']) state[key].length=0
    const start = state.started = performance.now(), seen = new Set()
    const frame = at => {
      if (state.started !== start || at-start>4800) return
      const target = Array.from(document.querySelectorAll(selector)).find(n=>n.getClientRects().length && !n.closest('[inert],[hidden]'))
      if (target) {
        const r=target.getBoundingClientRect(), style=getComputedStyle(target)
        state.frames.push([at-start,r.x,r.y,r.width,r.height,Number(style.opacity),style.transform,style.filter])
      }
      for (const motion of document.getAnimations()) {
        if (!motion.effect || seen.has(motion)) continue
        seen.add(motion)
        const timing=motion.effect.getTiming()
        state.animations.push({at:at-start,name:motion.animationName||motion.transitionProperty,target:key(motion.effect.target),
          started:motion.startTime===null?null:motion.startTime-start,duration:timing.duration,easing:timing.easing,delay:timing.delay,
          iterations:timing.iterations===Infinity?'continuous':timing.iterations,
          curve:motion.effect.getKeyframes().map(k=>[k.offset,k.easing,k.opacity,k.transform,k.width,k.height,k.filter])})
      }
      requestAnimationFrame(frame)
    }
    requestAnimationFrame(frame)
  }
})()`
export const startMotion = (page: Page, selector: string) => page.evaluate(`window.__wide.start(${JSON.stringify(selector)})`)
export const motion = (page: Page) => page.evaluate(`(() => {
  const state=window.__wide, elapsed=performance.now()-state.started
  state.started=0
  return {elapsed,frames:state.frames,animations:state.animations,input:state.input,transitions:state.transitions,errors:state.errors}
})()`, decodeRecord)

export async function click(page: Page, expression: string) {
  const target = await point(page, expression)
  await page.mouse("mouseMoved",target.x,target.y)
  strict.equal(await page.evaluate(`(${expression})?.contains(document.elementFromPoint(${target.x},${target.y}))`),true,"Pointer target moved on hover")
  await page.mouse("mousePressed",target.x,target.y)
  await page.mouse("mouseReleased",target.x,target.y)
}
export const select = (page: Page, selector: string) => click(page,element(selector))

export async function settle(page: Page) {
  await idle(page)
  await page.evaluate(`new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(()=>resolve(true))))`)
}

export async function jump(page: Page, id: number) {
  if (!await page.evaluate(`!!document.querySelector('#directory:modal')`)) {
    const launcher = await page.evaluate(`document.querySelector('#checkBar') ? '#checkBar [data-action=screens]' : '#opsNav .index-launch'`,decodeString)
    await select(page,launcher)
  }
  await until(page,index)
  await settle(page)
  await startMotion(page,destination(id))
  await select(page,`#directory .jump-to[data-screen="${id}"]`)
  await until(page,review(id))
  await settle(page)
}

const anchors = {
  top: ".top-bar,.sign-in__bar,.audio-bar", tabs: ".atelier-tabs", nav: "#opsNav", main: ".workspace,#remote-main", scroll: ".workspace__scroll",
  composer: ".composer__body,.mini-composer", editor, dock: panel, popup: ":popover-open,[role=menu]", directory: "#directory",
  indexHead: "#directory .index-head", find: "#idxQ", grid: "#directory .screen-grid", indexRow: "#directory .screen-link", jump: "#directory .jump-to", indexFoot: "#directory .review-foot",
  strip: "#checkBar", stripTitle: "#checkBar strong", heading: ".preferences__heading h1,.component-state__title,.usage-head h1,.sign-in__heading h1,.meeting-home h1,.hero h1",
  shell: ".preferences,.component-state", rail: ".preferences__rail,.component-state__rail", search: ".preferences__rail>label,.component-state__find",
  page: ".preferences__body,.component-state__body", details: ".preferences__inner,.component-state__inner", themes: ".preferences__themes", themeCard: ".preferences__theme-pic",
  signIn: ".sign-in__panel", record: ".meeting-record-cta", ribbon: ".meeting-ribbon", status: ".status-footer,.connect-footer", scene: ".focus-scenery",
  control: ".interaction-control--pill,.interaction-idle", primary: ".preferences__heading button", guide: "#tourBar", consent: ".telemetry-consent",
}
const pending = `Array.from(document.querySelectorAll('[aria-busy=true],[role=status],.usage-head__freshness,.loading-placeholder')).filter(n=>n.getClientRects().length && !n.closest('[hidden],[inert],[aria-hidden=true]') && (n.ariaBusy==='true'||n.matches('.loading-placeholder')||/^(?:Loading|Opening|Connecting|Gathering|Checking|Reading|Preparing)\\b[^.]*…/u.test(n.innerText.trim()))).map(n=>n.className||n.tagName)`
export async function inspect(page: Page, target: string) {
  return page.evaluate(`(() => {
    const visible = el => el.getClientRects().length && el.checkVisibility({visibilityProperty:true,opacityProperty:true}) && !el.closest('[hidden],[inert],[aria-hidden=true]')
    const all = selector => Array.from(document.querySelectorAll(selector)).filter(visible)
    const first = selector => all(selector)[0]
    const point = n => Math.round(n*1000)/1000
    const box = e => { const r=e.getBoundingClientRect();return [r.x,r.y,r.width,r.height].map(point) }
    const tidy = s => s?.replace(/\\s+/g,' ').trim()
    const label = n => tidy(n?.getAttribute('aria-label') || n?.innerText)?.slice(0,100)
    const boxes={}, styles={}, scroll={}
    for (const [key,selector] of Object.entries(${JSON.stringify({...anchors,target})})) {
      const el=first(selector); if (!el) continue
      const c=getComputedStyle(el);boxes[key]=box(el)
      styles[key]=[c.fontFamily,c.fontSize,c.fontWeight,c.lineHeight,c.backgroundColor,c.color,c.borderRadius,c.animationName,c.animationDuration,c.animationTimingFunction]
      if (el.scrollTop||el.scrollHeight>el.clientHeight+1||el.scrollWidth>el.clientWidth+1) scroll[key]=[point(el.scrollLeft),point(el.scrollTop),el.clientWidth,el.scrollWidth,el.clientHeight,el.scrollHeight]
    }
    const controls=all('button,a[href],input:not([type=hidden]),textarea,summary,select,[role=tab],[role=switch],[role=separator]').map(n=>{
      const rect=box(n),[x,y,w,h]=rect,hit=document.elementFromPoint(x+w/2,y+h/2)
      return {role:n.getAttribute('role')||n.tagName,label:label(n),box:rect,hit:n.contains(hit),inPage:!!n.closest(".preferences__body"),inView:x>=0&&y>=0&&x+w<=innerWidth&&y+h<=innerHeight,
        disabled:n.matches(':disabled,[aria-disabled=true]'),pressed:n.getAttribute('aria-pressed'),selected:n.getAttribute('aria-selected'),expanded:n.getAttribute('aria-expanded'),checked:n.getAttribute('aria-checked')}
    })
    const hitTarget = node => {
      const box=node.getBoundingClientRect()
      const left=Math.max(0,box.left),top=Math.max(0,box.top),right=Math.min(innerWidth,box.right),bottom=Math.min(innerHeight,box.bottom)
      if(right<=left||bottom<=top)return false
      return [.5,.25,.75].some(fx=>[.5,.25,.75].some(fy=>node.contains(document.elementFromPoint(left+(right-left)*fx,top+(bottom-top)*fy))))
    }
    const features=first('.usage-page .usage-features'), more=first('.usage-page details.usage-more')
    const params=new URLSearchParams(location.search)
    const check=first('#checkBar [data-action=check]')
    const rail=first('.component-state__rail-nav,.suite-page .preferences__rail nav[aria-label="All pages"]')
    const selected=rail?.querySelector('[aria-current="page"]')
    const inside=(node,parent)=>{
      const rect=node.getBoundingClientRect(), bounds=parent.getBoundingClientRect()
      return rect.top>=bounds.top-1 && rect.bottom<=bounds.bottom+1 && rect.left>=bounds.left-1 && rect.right<=bounds.right+1
    }
    const companion=first('#session-companion-panel:not([inert])')
    const empty=first('.meeting-surface .meeting-empty-view')
    const idle=first('.interaction-idle')
    const workspace=first('.session-tool-page [aria-label="Workspaces"] [aria-current="true"] strong')
    const locationTitle=first('.session-tool-page .focus-scenery .access-banner__title')
    const fits=(node,container)=>node.scrollWidth<=node.clientWidth+1 && inside(node,node.closest(container))
    const available=selector=>Boolean(idle?.querySelector(selector))
    return {path:location.pathname,hash:location.hash,sessionID:params.get('session_id'),deviceID:params.get('device_id'),events:window.__wide.events,errors:window.__wide.errors,
      theme:document.documentElement.dataset.theme,viewport:[innerWidth,innerHeight,devicePixelRatio],reduced:matchMedia('(prefers-reduced-motion: reduce)').matches,
      editor:Boolean(boxes.editor),phone:Boolean(first('.phone')),review:tidy(first('#checkBar strong')?.innerText),directory:Boolean(first('#directory:modal')),
      scoped:Boolean(check && !check.disabled),managed:first('.session-actions--page')?.dataset.sessionId,localFile:Boolean(first('.workspace-files__row[title="${fileName}"]')),
      issued:Boolean(document.querySelector('[data-enrollment-code]')),answer:first('.conversation-pane .transcript-navigation__history-error')?.innerText,
      prerequisite:tidy(first('.suite-page [data-suite-surface] [role=status]')?.innerText),
      group:tidy(first('.suite-page .audio-access__group')?.textContent),selectedPage:tidy(selected?.innerText),
      pageList:Boolean(rail && first('.suite-page input[aria-label="Find a page"]')),
      selectedVisible:Boolean(selected && inside(selected,rail) && hitTarget(selected)),
      companion:companion && [tidy(companion.querySelector('.reader-panel__bar h2')?.textContent),tidy(companion.querySelector('.rl-pane-kicker')?.textContent),companion.ariaLabel,companion.querySelectorAll('[aria-label="Close Session companion"]').length],
      meeting:empty && [tidy(empty.querySelector('.meeting-empty-band__eyebrow')?.innerText),tidy(empty.querySelector('h1')?.innerText),...all('.meeting-empty-view .meeting-empty-actions button:enabled').map(label)],
      pathsFit:Boolean(workspace && locationTitle && workspace.textContent===locationTitle.textContent && fits(workspace,'button') && fits(locationTitle,'.focus-scenery')),
      idle:idle && [...box(idle),Math.max(...all('.app__head,.telemetry-consent').map(n=>n.getBoundingClientRect().bottom)),
        Math.min(...all('.composer-resident,#checkBar').map(n=>n.getBoundingClientRect().top)),
        !first('.interaction-control') && available('input[placeholder="Ask YCoding…"]:enabled') && available('button[aria-label="Close Live Control"]:enabled') &&
          available('button[aria-label="Send to this Session"]:disabled') && available('.interaction-pill__skin') && all('.interaction-idle :is(button,input)').every(n=>inside(n,idle) && hitTarget(n))],
      heading:tidy(first('.usage-head h1,.preferences__heading h1')?.innerText),usage:all('.usage-dock [aria-pressed=true]').map(n=>n.innerText.trim()),
      collection:first('.usage-features__summary span')?.innerText.trim(),publication:first('.usage-features__summary time')?.dateTime,
      featureBeforeMore:Boolean(features && more && (features.compareDocumentPosition(more)&Node.DOCUMENT_POSITION_FOLLOWING) && features.getBoundingClientRect().bottom<=more.getBoundingClientRect().top),
      alerts:all('[role=alert],[role=status]').map(label).filter(Boolean),focus:document.activeElement.id||label(document.activeElement)||document.activeElement.tagName,
      target:Boolean(boxes.target),targetOnScreen:all(${JSON.stringify(target)}).some(hitTarget),busy:${pending},strip:boxes.strip,overflow:document.documentElement.scrollWidth-innerWidth,boxes,styles,controls,scroll,
      fonts:[...new Set([...document.fonts].filter(font=>font.status==='loaded').map(font=>font.family))]}
  })()`,decodeRecord)
}

export function landingLayout(page: Page) {
  return page.evaluate(`(() => {
    const root=document.querySelector('.workspace__scroll'), landing=root.querySelector('.route-panel:not([inert]) > .new-session-composer')
    const bounds=root.getBoundingClientRect(), editor=landing.querySelector('textarea')
    const controls=[editor,...landing.querySelectorAll('.new-session-composer__surface button[aria-label]')]
    const visible=controls.filter(node=>node.getClientRects().length).map(node=>{
      const box=node.getBoundingClientRect()
      return { label:node.ariaLabel, fits:box.width>0&&box.height>0&&box.top>=bounds.top&&box.bottom<=bounds.bottom&&box.left>=bounds.left&&box.right<=bounds.right,
        hit:node.contains(document.elementFromPoint(box.x+box.width/2,box.y+box.height/2)) }
    })
    const rows=Array.from(landing.querySelectorAll('.landing-card')).map(row=>{
      const box=selector=>row.querySelector(selector).getBoundingClientRect()
      const name=box('.landing-card__title'), status=box('.sheet-status'), meta=box('.landing-card__meta')
      return { titleWidth:name.width, gap:status.left-name.right, metaGap:meta.left-status.right }
    })
    return { editorTop:editor.getBoundingClientRect().top, scroll:root.scrollTop, controls:visible, rows }
  })()`, decodeRecord)
}

export async function audit(page: Page) {
  const path=process.env.YCODING_WIDE_RENDER_AUDIT
  strict(path && isAbsolute(path),"Supply the local Daedalus render checker")
  const source=await readFile(path,"utf8")
  return page.evaluate(`(() => {${source}\nconst result=globalThis.auditRender();delete globalThis.auditRender;return result})()`,decodeRecord)
}

export async function inTab<T>(run: PhoneRuntime, size: readonly [number,number], check: (page: Page, observer: PhoneObserver) => Promise<T>) {
  const before=await blankTargets(run.debugPort)
  const page=await run.browser.openPage()
  try {
    const observer=await observePhone(page,run,before)
    try {
      await page.onlyLocalOrigin(run.origin)
      await page.setViewport(...size)
      await page.setColorScheme("dark")
      await page.injectOnNewDocument(trace)
      return await check(page,observer)
    } finally { await observer.close() }
  } finally { await page.close() }
}

export async function waitForReplies(observer: Pick<PhoneObserver, "trace" | "active" | "duplicates" | "generation" | "flush">, pin?: WideScope) {
  const key = (row: Record<string, unknown>) => `${decodeNumber(row.generation)}:${decodeString(row.request)}`
  const pending = () => {
    const ended = new Set(observer.trace.filter(row => row.event === "result" || row.event === "cancel" && row.matched === true).map(key))
    return observer.trace.filter(row => row.event === "request" && !ended.has(key(row))).map(row => row.operation)
  }
  await settled(async () => {
    await observer.flush()
    const trace = observer.trace
    strict(!trace.some(row => row.event === "lateResult"), "Late reply after cancellation")
    const last = trace.findLastIndex(row => row.event === "cancel")
    if (last >= 0) {
      const cancel = trace[last]!
      strict(pin && cancel.operation === "session.list" && cancel.matched === true && cancel.outgoing === true && cancel.target === "request",
        "Unexpected cancellation before a completed visit")
      if (!trace.slice(last + 1).some(row => row.event === "request" && row.operation === "session.list" && row.workspaceID === pin.workspaceID)) return false
    }
    return pending().length === 0 && observer.active().includes("index")
  }, () => `Missing index subscription or unsettled operations: ${pending().join(", ")}`)
  strict.deepEqual(observer.duplicates(), [])
  if (pin) {
    strict.deepEqual(observer.active(), ["index", `session/${pin.sessionID}/live`])
    strict.equal(observer.generation(), observer.trace.find(row => row.event === "open")?.generation)
    supersededPages(observer.trace, pin.workspaceID)
  }
}

export async function openSelected(page: Page, observer: PhoneObserver, run: PhoneRuntime, sessionID: string, hash="") {
  await page.navigate(run.url(sessionID)+hash)
  await until(page,`location.origin === ${JSON.stringify(run.origin)} && ${rendered(".top-bar__switcher")} && document.body.innerText.includes(${JSON.stringify(title)}) && ${rendered(editor)} && ${rendered(".telemetry-consent")}`)
  return selectedScope(run,observer,sessionID,page)
}

export async function selectedScope(run: PhoneRuntime, observer: PhoneObserver, sessionID: string, page: Page) {
  await settled(() => Promise.resolve(observer.selected(sessionID)),()=>"Expected a single live Session and index")
  await settle(page)
  await waitForReplies(observer)
  const inventory=verifyRead(observer.trace,"workspace.list",undefined,row=>row.sessionsOnly === true)
  const workspaces=decodeArray(decodeRecord)(inventory.workspaces)
  strict.equal(workspaces.length,1)
  strict.equal(workspaces[0]?.local,true)
  const scope={deviceID:run.deviceID,sessionID,workspaceID:decodeString(workspaces[0]?.id)}
  checkReads("focus",scope,observer.trace,observer.active())
  strict.deepEqual(observer.duplicates(),[])
  verifyNetwork(scope,observer.trace)
  return scope
}

export function checkScreenReads(scope: WideScope, observer: PhoneObserver, id: number) {
  verifyNetwork(scope,observer.trace)
  checkReads("focus",scope,observer.trace,observer.active())
  strict.deepEqual(observer.duplicates(),[])
  verifyScreenReads(id,scope,observer.trace)
}

export async function sweep(run: PhoneRuntime, evidence: WideEvidence, sessionID: string, size: readonly [number,number]) {
  const rows: { number: number; file: string; error?: string }[]=[]
  for (const entry of evidence.entries) {
    const id=entry.number
    const key=`${size[0]}-${String(id).padStart(3,"0")}`
    const target=destination(id)
    const proof: Record<string,unknown> & { scope?: WideScope; error?: string } = {entry,size,target,action:"Open the Session, choose Screens, then choose this entry"}
    await inTab(run,size,async(page,observer)=>{
      try {
        const scope=await openSelected(page,observer,run,sessionID)
        proof.scope=scope
        await jump(page,id)
        await until(page,`(${pending}).length === 0`)
        if (id === 96) await until(page,rendered(`.workspace-files__row[title="${fileName}"]`))
        if (id === 117) await until(page,rendered(".usage-features__summary,.usage-features .usage-message[role=alert],.usage-features .usage-message[role=status]"))
        await waitForReplies(observer)
        await settle(page)
        const transition=await motion(page)
        proof.motion=transition
        const initial=await inspect(page,target)
        if (id===65 && !initial.targetOnScreen) {
          proof.entryFrame=initial
          proof.entryImage=await evidence.capture(page,key+"-entry")
          await page.wheel(size[0]*0.68,size[1]*0.6,0,450)
          await settled(async ()=>(await inspect(page,target)).targetOnScreen,()=>"Signed-in account not reachable by scrolling")
          await settle(page)
        }
        const frame=proof.entryFrame ? await inspect(page,target) : initial
        proof.frame=frame
        const media=await page.evaluate(`(async()=>({microphone:(await navigator.permissions.query({name:'microphone'})).state,speaking:speechSynthesis.speaking,playing:Array.from(document.querySelectorAll('audio,video')).filter(n=>n.srcObject||!n.paused).length}))()`,decodeRecord)
        proof.media=media
        strict(["prompt","denied"].includes(decodeString(media.microphone)) && media.speaking===false && media.playing===0,"Entry started media")
        proof.original=await evidence.capture(page,key)
        proof.audit=await audit(page)
        await waitForReplies(observer)
        proof.tracks=observer.active()
        checkScreenReads(scope,observer,id)
        verifyFrame(entry,scope,frame,size)
        verifyVisit(transition,page.networkFailures())
      } finally {
        proof.duplicates=observer.duplicates()
        proof.network=observer.trace
        proof.failures=page.networkFailures()
        if (!proof.frame) proof.failureState=await inspect(page,target).catch(()=>null)
        if (!proof.original) proof.failureImage=await evidence.capture(page,key+"-failure").catch(()=>null)
      }
    }).then(()=>rows.push({number:id,file:key+".json"}),(cause:unknown)=>{
      const error=cause instanceof Error?cause.message.slice(0,480):"Unknown destination error"
      proof.error=error
      rows.push({number:id,file:key+".json",error})
    })
    await evidence.record(key,proof)
    if (proof.error && rows.filter(row=>row.error).length===1) console.error("First entry failure",key,proof.error.slice(0,140))
    if (proof.scope && proof.network) verifyNetwork(proof.scope,decodeArray(decodeRecord)(proof.network))
    if (proof.error && !proof.scope) throw new Error(`Private Web setup failed at ${key}: ${proof.error}`)
  }
  await evidence.record(`matrix-${size[0]}`,rows)
  strict.equal(rows.length,135)
  strict.deepEqual(rows.filter(row=>row.error).map(row=>row.number),[],"See individual Web destination receipts")
}
