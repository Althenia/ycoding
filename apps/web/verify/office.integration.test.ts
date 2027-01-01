import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { mkdtempSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { launchBrowser, decodeArray, decodeBoolean, decodeDictionary, decodeNumber, decodeRecord, decodeString } from "./cdp"
import { worldHeight, worldWidth } from "../src/remote/office/map"
import { entityCatalog } from "../src/remote/office/entities"

const port = 45_000 + Math.floor(Math.random() * 10_000)
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
const captures = mkdtempSync(join(tmpdir(), "ycoding-office-workspace-"))

type Browser = Awaited<ReturnType<typeof launchBrowser>>
type Page = Awaited<ReturnType<Browser["openPage"]>>

let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Browser | undefined

beforeAll(async () => {
  server = Bun.spawn(["bunx", "vite", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], {
    cwd: import.meta.dir.replace(/\/verify$/, ""),
    env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: "ignore",
    stderr: "ignore",
  })
  for (let attempt = 0; attempt < 300 && !(await ready()); attempt += 1) await Bun.sleep(100)
  if (!(await ready())) throw new Error("Vite did not start the remote fixture server")
  browser = await launchBrowser(browserPath, 1440, 900)
}, 60_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
  console.log(`Office workspace captures: ${captures}`)
}, 30_000)

describe("remote Office presentation", () => {
  test("Fit keeps the whole floor inside the real shell with notices, short heights and resize", async () => {
    const page = await openRemote("view=chat&promptOutcome=unknown&inspectOffice=1#answer=dev_studio/ses_fixture/msg_absent/0/cooler")
    try {
      await page.evaluate(`document.querySelector('.fixture__banner').style.display='none';document.querySelector('.fixture__controls').style.display='none'`)
      expect(await until(page, `document.querySelector('.composer__input')!==null`)).toBe(true)
      expect(await until(page, `document.querySelector('.workspace__scroll > .notice-strip')?.textContent.includes('This answer is not available on this device') === true`)).toBe(true)
      await page.evaluate(`[...document.querySelectorAll('.fixture__controls button')].find(button=>button.textContent.toLowerCase().includes('disconnect and reconnect')).click()`)
      expect(await until(page, `document.querySelector('[role="status"][aria-label="Connection update"]')?.textContent.includes('Reconnected.') === true`)).toBe(true)
      expect(await page.evaluate(`document.querySelectorAll('.workspace__scroll > .notice-strip').length`)).toBe(1)
      await choosePresentation(page, "Office")
      expect(await until(page, `!!window.__officeGame?.scene.getScene('office').latestFrames.length`, 150)).toBe(true)
      expect(await until(page, `document.querySelector('.office-workspace').parentElement.getAnimations().every(animation=>animation.playState==='finished')`)).toBe(true)
      for (const [width, height] of [[1440, 900], [1440, 560], [1024, 640], [820, 1180], [1440, 900]] as const) {
        await page.setViewport(width, height)
        await page.evaluate(`document.querySelector('button[aria-label="Fit office"]').click()`)
        expect(await until(page, `(() => {const canvas=document.querySelector('canvas'),box=canvas.getBoundingClientRect(),camera=window.__officeGame.scene.getScene('office').cameras.main;return Math.abs(canvas.width/box.width-window.devicePixelRatio)<0.1&&Math.abs(canvas.height/box.height-window.devicePixelRatio)<0.1&&Math.abs(camera.height-box.height*window.devicePixelRatio)<2})()`)).toBe(true)
        expect(await until(page, `(() => {const camera=window.__officeGame.scene.getScene('office').cameras.main;return Math.abs(camera.worldView.width-camera.width/camera.zoom)<1})()`)).toBe(true)
        const geometry = await page.evaluate(`(() => {
          const canvas=document.querySelector('.office-canvas-host').getBoundingClientRect(),office=document.querySelector('.office-workspace').getBoundingClientRect(),scroll=document.querySelector('.workspace__scroll'),camera=window.__officeGame.scene.getScene('office').cameras.main;
          return {bottom:office.bottom,availableBottom:scroll.getBoundingClientRect().bottom-parseFloat(getComputedStyle(scroll).paddingBottom),noticeTop:document.querySelector('.notice-strip').getBoundingClientRect().top,scrollTop:scroll.getBoundingClientRect().top,noticeBottom:document.querySelector('.notice-strip').getBoundingClientRect().bottom,officeTop:office.top,height:canvas.height,pageHeight:document.documentElement.scrollHeight,zoom:camera.zoom,fit:Math.min(camera.width/${worldWidth},camera.height/${worldHeight}),bounds:[camera.worldView.left,camera.worldView.top,camera.worldView.right,camera.worldView.bottom]}
        })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, bottom: (decodeNumber)(record["bottom"]), availableBottom: (decodeNumber)(record["availableBottom"]), noticeTop: (decodeNumber)(record["noticeTop"]), scrollTop: (decodeNumber)(record["scrollTop"]), noticeBottom: (decodeNumber)(record["noticeBottom"]), officeTop: (decodeNumber)(record["officeTop"]), height: (decodeNumber)(record["height"]), pageHeight: (decodeNumber)(record["pageHeight"]), zoom: (decodeNumber)(record["zoom"]), fit: (decodeNumber)(record["fit"]), bounds: (decodeArray(decodeNumber))(record["bounds"]) } })
        console.log("Office shell geometry", width, height, geometry)
        await Bun.write(join(captures, `notices-${width}x${height}.png`), Buffer.from(await page.screenshot(), "base64"))
        expect(geometry.bottom).toBeLessThanOrEqual(geometry.availableBottom + 1)
        expect(geometry.bottom).toBeGreaterThanOrEqual(geometry.availableBottom - 1)
        expect(geometry.noticeTop).toBeGreaterThanOrEqual(geometry.scrollTop)
        expect(geometry.officeTop).toBeGreaterThanOrEqual(geometry.noticeBottom)
        expect(geometry.height).toBeGreaterThan(120)
        expect(geometry.pageHeight).toBeLessThanOrEqual(height + 1)
        expect(geometry.zoom).toBeCloseTo(geometry.fit, 2)
        expect(geometry.bounds[0]!).toBeLessThanOrEqual(1)
        expect(geometry.bounds[1]!).toBeLessThanOrEqual(1)
        expect(geometry.bounds[2]!).toBeGreaterThanOrEqual(worldWidth - 1)
        expect(geometry.bounds[3]!).toBeGreaterThanOrEqual(worldHeight - 1)
      }
    } finally { await page.close() }
  }, 60_000)

  test("wheel, trackpad and focused arrow keys pan the zoomed floor without changing the selected Session", async () => {
    const page = await openRemote("view=chat&presentation=office&inspectOffice=1")
    try {
      await page.evaluate(`document.querySelector('.fixture__banner').style.display='none';document.querySelector('.fixture__controls').style.display='none'`)
      expect(await until(page, `!!window.__officeGame?.scene.getScene('office').latestFrames.length`, 150)).toBe(true)
      await page.evaluate(`document.querySelector('button[aria-label="Fit office"]').click();for(let index=0;index<5;index++)document.querySelector('button[aria-label="Zoom in"]').click()`)
      expect(await until(page, `(() => {const camera=window.__officeGame.scene.getScene('office').cameras.main;return Math.abs(camera.worldView.width-camera.width/camera.zoom)<1})()`)).toBe(true)
      const host = await page.evaluate(`(() => {const box=document.querySelector('.office-canvas-host').getBoundingClientRect();return {x:box.left+box.width/2,y:box.top+box.height/2}})()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, x: (decodeNumber)(record["x"]), y: (decodeNumber)(record["y"]) } })
      const view = `(() => {const camera=window.__officeGame.scene.getScene('office').cameras.main;return {x:camera.worldView.x,y:camera.worldView.y,bottom:camera.worldView.bottom,right:camera.worldView.right}})()`
      const before = await page.evaluate(view, (value: unknown) => { const record = decodeRecord(value); return { ...record, x: (decodeNumber)(record["x"]), y: (decodeNumber)(record["y"]), bottom: (decodeNumber)(record["bottom"]), right: (decodeNumber)(record["right"]) } })
      const session = await page.evaluate(`document.querySelector('.office-roster__row[aria-current="true"]').dataset.sessionId`)
      await page.wheel(host.x, host.y, 160, 180)
      expect(await until(page, `(${view}).x>${before.x + 10}&&(${view}).y>${before.y + 10}`, 10)).toBe(true)
      await page.wheel(host.x, host.y, 10_000, 10_000)
      expect(await until(page, `(${view}).bottom>=${worldHeight - 1}&&(${view}).right>=${worldWidth - 1}`, 10)).toBe(true)
      await page.evaluate(`document.querySelector('.office-canvas-host').focus()`)
      expect(await page.evaluate(`document.activeElement===document.querySelector('.office-canvas-host')`)).toBe(true)
      const edge = await page.evaluate(view, (value: unknown) => { const record = decodeRecord(value); return { ...record, x: decodeNumber(record.x), y: decodeNumber(record.y) } })
      await page.pressKey("ArrowUp", "ArrowUp", 38)
      await page.pressKey("ArrowLeft", "ArrowLeft", 37)
      expect(await until(page, `(${view}).x<${edge.x - 10}&&(${view}).y<${edge.y - 10}`, 10)).toBe(true)
      expect(await page.evaluate(`document.querySelector('.office-roster__row[aria-current="true"]').dataset.sessionId`)).toBe(session)
      await page.evaluate(`document.querySelector('button[aria-label="Fit office"]').click()`)
      expect(await until(page, `(${view}).bottom>=${worldHeight - 1}&&(${view}).right>=${worldWidth - 1}&&(${view}).x<=1&&(${view}).y<=1`, 10)).toBe(true)
    } finally { await page.close() }
  }, 45_000)

  test("switches Conversation and Office 50 times without reconnecting, resending, or losing the draft", async () => {
    const page = await openRemote("view=chat")
    try {
      expect(await until(page, `document.querySelector('.top-bar__title') !== null && document.querySelector('.composer textarea') !== null`)).toBe(true)
      expect(await page.evaluate(`(() => { const bar = document.querySelector('.top-bar'); return bar?.closest('.app__head')?.parentElement === document.querySelector('.app') && bar?.querySelector('.presentation-switch') === null && bar?.querySelector('[aria-label="Open Team"]') === null && document.querySelector('.composer-toolbar .app-header__team[aria-label="Open Team"]') !== null && !document.querySelector('.workspace__scroll')?.contains(bar) })()`)).toBe(true)
      await page.evaluate(`(() => {
        window.officeErrors = []
        addEventListener('error', (event) => window.officeErrors.push(String(event.message)))
        addEventListener('unhandledrejection', (event) => window.officeErrors.push(String(event.reason)))
        const field = document.querySelector('.composer textarea')
        field.value = 'Unsent office draft'
        field.dispatchEvent(new Event('input', { bubbles: true }))
      })()`)
      const before = await page.evaluate(`remoteOperationReport()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, transports: (decodeNumber)(record["transports"]), operations: (decodeDictionary(decodeNumber))(record["operations"]) } })
      const title = await page.evaluate(`document.querySelector('.top-bar__title').textContent`)

      for (let index = 0; index < 50; index += 1) {
        await choosePresentation(page, "Office")
        expect(await until(page, `document.querySelector('.office-workspace') !== null`)).toBe(true)
        expect(await officeHidesComposerAndInspector(page)).toBe(true)
        if (index % 2 === 0) expect(await until(page, `document.querySelectorAll('.office-workspace canvas').length === 1`, 150)).toBe(true)
        await choosePresentation(page, "Conversation")
        expect(await until(page, `document.querySelector('.office-workspace') === null`)).toBe(true)
      }

      expect(await until(page, `document.querySelectorAll('canvas').length === 0`)).toBe(true)
      const after = await page.evaluate(`remoteOperationReport()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, transports: (decodeNumber)(record["transports"]), operations: (decodeDictionary(decodeNumber))(record["operations"]) } })
      expect(after.transports).toBe(before.transports)
      expect(after.operations["session.subscribe"] ?? 0).toBe(before.operations["session.subscribe"] ?? 0)
      expect(after.operations["session.prompt"] ?? 0).toBe(0)
      expect(await page.evaluate(`document.querySelector('.composer textarea').value`)).toBe("Unsent office draft")
      expect(await page.evaluate(`document.querySelectorAll('.composer').length`)).toBe(1)
      expect(await page.evaluate(`document.querySelectorAll('.top-bar .presentation-switch').length`)).toBe(0)
      expect(await page.evaluate(`document.querySelectorAll('.top-bar [aria-label="Open Team"]').length`)).toBe(0)
      expect(await page.evaluate(`[...document.querySelectorAll('[aria-label="Open Team"]')].filter(control => control.getClientRects().length > 0 && control.closest('.status-footer, .composer-toolbar') !== null).length`)).toBe(1)
      expect(await page.evaluate(`document.querySelector('.top-bar__title').textContent`)).toBe(title)
      expect(await page.evaluate(`window.officeErrors`)).toEqual([])
    } finally {
      await page.close()
    }
  }, 180_000)

  test("restores the Conversation scroller after Office switches and viewport changes without observer errors", async () => {
    const page = await openRemote("view=chat")
    try {
      expect(await until(page, `document.querySelector('.transcript-navigation') !== null`)).toBe(true)
      await page.evaluate(`(() => {
        window.officeResizeErrors = []
        addEventListener('error', (event) => window.officeResizeErrors.push(String(event.message)))
      })()`)
      for (let index = 0; index < 20; index += 1) {
        await page.setViewport([1440, 1024, 820, 1440][index % 4]!, 900)
        await choosePresentation(page, "Office")
        expect(await until(page, `document.querySelector('.office-workspace canvas') !== null`)).toBe(true)
        await choosePresentation(page, "Conversation")
        expect(await until(page, `document.querySelector('.transcript-navigation')?.getBoundingClientRect().height > 0 && document.querySelector('.office-workspace') === null`)).toBe(true)
      }
      expect(await page.evaluate(`window.officeResizeErrors`)).toEqual([])
    } finally { await page.close() }
  }, 120_000)

  test("selects and follows a family member from the roster without opening a transcript", async () => {
    const page = await openRemote("view=chat&presentation=office")
    try {
      expect(await until(page, `document.querySelectorAll('.office-roster__row').length === 2 && document.querySelector('.office-workspace canvas') !== null`)).toBe(true)
      expect(await page.evaluate(`document.querySelectorAll('.office-roster__room').length===0 && ![...document.querySelectorAll('button')].some(button=>button.textContent.trim()==='Inspect office objects')`)).toBe(true)
      await page.evaluate(`document.querySelector('.office-roster__row[data-session-id="ses_child"]').click()`)
      expect(await until(page, `document.querySelector('.office-roster__row[data-session-id="ses_child"]')?.getAttribute('aria-current') === 'true'`)).toBe(true)
      expect(await page.evaluate(`document.querySelectorAll('.office-roster__row[aria-current="true"]').length`)).toBe(1)
      expect(await page.evaluate(`!!document.querySelector('.office-roster__row[data-session-id="ses_fixture"]')`)).toBe(true)
      expect(await page.evaluate(`location.pathname`)).toBe("/remote/session")
      expect(await page.evaluate(`document.querySelector('.presentation-switch [aria-checked="true"]').textContent.trim() === 'Office'`)).toBe(true)
      expect(await officeHidesComposerAndInspector(page)).toBe(true)
    } finally {
      await page.close()
    }
  }, 60_000)

  test("inspects an occupied office object from the canvas with its current user and state", async () => {
    const page = await openRemote("view=chat&presentation=office&inspectOffice=1")
    try {
      expect(await until(page, `document.querySelector('.office-workspace canvas')!==null&&document.querySelectorAll('.office-roster__row').length>0`, 150)).toBe(true)
      expect(await page.evaluate(`!document.querySelector('.office-entity-list') && ![...document.querySelectorAll('button')].some(button=>button.textContent.trim()==='Inspect office objects')`)).toBe(true)
      await page.evaluate(`document.querySelector('.fixture__banner').style.display='none';document.querySelector('.fixture__controls').style.display='none'`)
      await page.evaluate(`document.querySelector('button[aria-label="Fit office"]').click()`)
      expect(await until(page, `(() => {const scene=window.__officeGame.scene.getScene('office'),camera=scene.cameras.main;return scene.entityClaims.size>0&&Math.abs(camera.matrixCombined.a-camera.zoom)<0.0001&&Math.abs(camera.worldView.width-camera.width/camera.zoom)<1})()`, 150)).toBe(true)
      const target = await page.evaluate(`(() => {
        const game=window.__officeGame,scene=game.scene.getScene('office'),camera=scene.cameras.main,scale=game.scale,rect=game.canvas.getBoundingClientRect();
        for(const [id,users] of scene.entityClaims){
          if(!id.startsWith('developerDesk'))continue;
          const image=scene.entityImages.get(id),area=image.input.hitArea;
          for(const fy of [0.5,0.25,0.75])for(const fx of [0.5,0.25,0.75]){
            const world=image.getWorldTransformMatrix().transformPoint(area.x+area.width*fx-image.displayOriginX,area.y+area.height*fy-image.displayOriginY);
            const point=camera.matrixCombined.transformPoint(world.x,world.y);
            const x=Math.round(scale.canvasBounds.left+point.x/scale.displayScale.x-scrollX),y=Math.round(scale.canvasBounds.top+point.y/scale.displayScale.y-scrollY);
            const probe={x:scale.transformX(x+scrollX),y:scale.transformY(y+scrollY),camera};
            const hits=scene.input.sortGameObjects(scene.input.hitTestPointer(probe),probe).map(object=>object.name);
            const expected=camera.getWorldPoint(probe.x,probe.y);
            if(hits[0]===id&&x>rect.left&&x<rect.right&&y>rect.top&&y<rect.bottom)return {id,user:scene.latestFrames.find(frame=>frame.actor.id===users[0]).actor.name,x,y,worldX:expected.x,worldY:expected.y,hits};
          }
        }
        throw new Error('No claimed desk has a reachable topmost interactive sample');
      })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, id: (decodeString)(record["id"]), user: (decodeString)(record["user"]), x: (decodeNumber)(record["x"]), y: (decodeNumber)(record["y"]), worldX: (decodeNumber)(record["worldX"]), worldY: (decodeNumber)(record["worldY"]), hits: (decodeArray(decodeString))(record["hits"]) } })
      expect(target.user).toBe("Theo Mason")
      expect(target.hits[0]).toBe(target.id)
      await page.mouse("mouseMoved", target.x, target.y)
      const pointer = await page.evaluate(`(() => {const scene=window.__officeGame.scene.getScene('office'),pointer=scene.input.activePointer,hits=scene.input.sortGameObjects(scene.input.hitTestPointer(pointer),pointer).map(object=>object.name);return {x:pointer.worldX,y:pointer.worldY,hits}})()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, x: (decodeNumber)(record["x"]), y: (decodeNumber)(record["y"]), hits: (decodeArray(decodeString))(record["hits"]) } })
      expect(pointer.x).toBeCloseTo(target.worldX, 1)
      expect(pointer.y).toBeCloseTo(target.worldY, 1)
      expect(pointer.hits[0]).toBe(target.id)
      expect(await until(page, `document.querySelector('.office-entity-card')!==null`)).toBe(true)
      const entity = entityCatalog.find((entity) => entity.id === target.id)!
      const card = await page.evaluate(`document.querySelector('.office-entity-card').textContent`)
      expect(await page.evaluate(`document.querySelector('.office-entity-card').getAttribute('aria-label')`)).toBe(`${entity.name} inspection`)
      expect(card).toContain("Room")
      expect(card).toContain("State")
      expect(card).toContain("Using")
      expect(await page.evaluate(`Object.fromEntries([...document.querySelectorAll('.office-entity-card dt')].map(term=>[term.textContent,term.nextElementSibling.textContent]))`)).toMatchObject({ Room: entity.room, State: "occupied", Using: target.user, Description: entity.description })
      expect(card).not.toContain("No one")
      await page.evaluate(`document.dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',bubbles:true}))`)
      expect(await until(page, `document.querySelector('.office-entity-card')===null`)).toBe(true)
    } finally { await page.close() }
  }, 60_000)

  test("keeps one Office scene and roster through child, root, and child selection", async () => {
    const page = await openRemote("view=chat&presentation=office")
    try {
      expect(await until(page, `document.querySelectorAll('.office-roster__row').length === 2 && !!document.querySelector('.office-canvas-host canvas')`)).toBe(true)
      const storage = await page.evaluate(`Object.keys(localStorage).sort().map(key=>[key,localStorage.getItem(key)])`)
      await page.evaluate(`(() => {
        const canvas=document.querySelector('.office-canvas-host canvas'),rows=[...document.querySelectorAll('.office-roster__row')];
        window.officeContinuity={canvas,rows:new Map(rows.map(row=>[row.dataset.sessionId,row])),names:new Map(rows.map(row=>[row.dataset.sessionId,row.querySelector('.office-roster__name').textContent])),mounts:0};
        new MutationObserver(records=>{for(const record of records)for(const node of record.addedNodes)if(node.nodeName==='CANVAS'||node.querySelector?.('.office-canvas-host canvas'))window.officeContinuity.mounts++}).observe(document.body,{subtree:true,childList:true});
      })()`)
      for (const sessionID of ["ses_child", "ses_fixture", "ses_child"]) {
        await page.evaluate(`document.querySelector('.office-roster__row[data-session-id=${JSON.stringify(sessionID)}]')?.click()`)
        expect(await until(page, `document.querySelector('.office-roster__row[data-session-id=${JSON.stringify(sessionID)}]')?.getAttribute('aria-current')==='true'`)).toBe(true)
        expect(await page.evaluate(`(() => {const probe=window.officeContinuity,rows=[...document.querySelectorAll('.office-roster__row')];return {canvas:document.querySelector('.office-canvas-host canvas')===probe.canvas,rows:rows.length===probe.rows.size&&rows.every(row=>row===probe.rows.get(row.dataset.sessionId)),names:rows.every(row=>row.querySelector('.office-roster__name').textContent===probe.names.get(row.dataset.sessionId)),mounts:probe.mounts}})()`)).toEqual({ canvas: true, rows: true, names: true, mounts: 0 })
      }
      expect(await page.evaluate(`Object.keys(localStorage).sort().map(key=>[key,localStorage.getItem(key)])`)).toEqual(storage)
    } finally { await page.close() }
  }, 60_000)

  test("keeps the seven-actor Office mounted while selecting members through a same-family reload", async () => {
    const page = await openRemote("view=chat&presentation=office&team=office-large-family&latency=200&inspectOffice=1")
    try {
      expect(await until(page, `window.__officeGame?.scene.getScene('office').latestFrames.length===7&&document.querySelector('.office-canvas-host canvas')!==null`, 150)).toBe(true)
      await page.evaluate(`(() => {const scene=window.__officeGame.scene.getScene('office');window.officeReloadContinuity={game:window.__officeGame,scene,canvas:document.querySelector('.office-canvas-host canvas'),positions:scene.latestFrames.map(frame=>[frame.actor.id,Math.floor(frame.position.x/32),Math.floor(frame.position.y/32)]),minimum:7,placeholder:false};const sample=()=>{const current=window.__officeGame?.scene.getScene('office');if(current){window.officeReloadContinuity.minimum=Math.min(window.officeReloadContinuity.minimum,current.latestFrames.length);window.officeReloadContinuity.placeholder||=!!document.querySelector('.office-stage .loading-placeholder')}requestAnimationFrame(sample)};requestAnimationFrame(sample);[...document.querySelectorAll('.fixture__controls button')].find(button=>button.textContent.toLowerCase().includes('disconnect and reconnect'))?.click()})()`)
      expect(await until(page, `remoteOperationReport().operations['session.subagent.list'] > 1`, 150)).toBe(true)
      expect(await page.evaluate(`document.querySelector('.office-roster .loading-placeholder') === null`)).toBe(true)
      const ids = await page.evaluate(`[...document.querySelectorAll('.office-roster__row')].map(row=>row.dataset.sessionId).filter(id=>id?.startsWith('ses_office_child_'))`, decodeArray(decodeString))
      expect(ids.length).toBe(5)
      for (const id of ids) {
        await page.evaluate(`document.querySelector('.office-roster__row[data-session-id=${JSON.stringify(id)}]').click()`)
        expect(await until(page, `document.querySelector('.office-roster__row[data-session-id=${JSON.stringify(id)}]')?.getAttribute('aria-current')==='true'`, 150)).toBe(true)
      }
      await page.evaluate(`new Promise(resolve=>setTimeout(resolve,1500))`)
      const continuity = await page.evaluate(`(() => {const prior=window.officeReloadContinuity,scene=window.__officeGame.scene.getScene('office');return {game:window.__officeGame===prior.game,scene:scene===prior.scene,canvas:document.querySelector('.office-canvas-host canvas')===prior.canvas,
        minimum:prior.minimum,positions:scene.latestFrames.map(frame=>[frame.actor.id,Math.floor(frame.position.x/32),Math.floor(frame.position.y/32)]),
        placeholder:prior.placeholder,count:scene.latestFrames.length,
      }})()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, game: (decodeBoolean)(record["game"]), scene: (decodeBoolean)(record["scene"]), canvas: (decodeBoolean)(record["canvas"]), minimum: (decodeNumber)(record["minimum"]), positions: ((value: unknown) => value)(record["positions"]), placeholder: (decodeBoolean)(record["placeholder"]), count: (decodeNumber)(record["count"]) } })
      expect(continuity).toMatchObject({ game: true, scene: true, canvas: true, minimum: 7, placeholder: false, count: 7 })
      expect(continuity.positions).toEqual(await page.evaluate(`window.officeReloadContinuity.positions`))
    } finally { await page.close() }
  }, 60_000)

  test("two working children retain one Office scene while selection crosses the idle root", async () => {
    const page = await openRemote("view=chat&presentation=office&team=two&inspectOffice=1")
    try {
      expect(await until(page, `document.querySelectorAll('.office-roster__row').length===3&&window.__officeGame?.scene.getScene('office').latestFrames.length===3&&document.querySelector('.office-roster__row[data-session-id="ses_child"] .office-roster__status')?.textContent==='Running bun test'`, 150)).toBe(true)
      expect(await until(page, `window.__officeGame.scene.getScene('office').latestFrames.some(frame=>frame.actor.sessionID==='ses_fixture'&&frame.room==='lounge'&&!frame.moving&&frame.pose==='play'&&Math.floor(frame.position.x/32)===14&&Math.floor(frame.position.y/32)===26)`, 150)).toBe(true)
      await page.evaluate(`(() => {
        const game=window.__officeGame,scene=game.scene.getScene('office'),rows=[...document.querySelectorAll('.office-roster__row')];
        window.officeContinuity={game,scene,canvas:document.querySelector('.office-canvas-host canvas'),camera:scene.cameras.main,
          actors:new Map(scene.director.actors),rows:new Map(rows.map(row=>[row.dataset.sessionId,row])),names:new Map(rows.map(row=>[row.dataset.sessionId,row.querySelector('.office-roster__name').textContent]))};
        document.querySelector('button[aria-label="Zoom in"]').click();
        window.officeContinuity.zoom=scene.cameras.main.zoom;
      })()`)
      for (const sessionID of ["ses_child", "ses_fixture", "ses_second"]) {
        await page.evaluate(`document.querySelector('.office-roster__row[data-session-id=${JSON.stringify(sessionID)}]')?.click()`)
        expect(await until(page, `document.querySelector('.office-roster__row[data-session-id=${JSON.stringify(sessionID)}]')?.getAttribute('aria-current')==='true'`)).toBe(true)
        expect(await page.evaluate(`(() => {const p=window.officeContinuity,s=window.__officeGame.scene.getScene('office'),rows=[...document.querySelectorAll('.office-roster__row')];return {
          sameGame:window.__officeGame===p.game,sameScene:s===p.scene,sameCanvas:document.querySelector('.office-canvas-host canvas')===p.canvas,mounts:window.__officeMounts,
          sameCamera:s.cameras.main===p.camera,zoom:s.cameras.main.zoom,rows:rows.length===3&&rows.every(row=>row===p.rows.get(row.dataset.sessionId)&&row.querySelector('.office-roster__name').textContent===p.names.get(row.dataset.sessionId)),
          actors:[...s.director.actors].every(([id,state])=>state===p.actors.get(id)&&!state.leaving&&state.opacityAge===400),
          root:s.latestFrames.find(frame=>frame.actor.sessionID==='ses_fixture')?.room,
          actions:Object.fromEntries(rows.filter(row=>row.dataset.sessionId!=='ses_fixture').map(row=>[row.dataset.sessionId,row.querySelector('.office-roster__status')?.textContent])),
        }})()`)).toEqual({ sameGame: true, sameScene: true, sameCanvas: true, mounts: 1, sameCamera: true,
          zoom: await page.evaluate(`window.officeContinuity.zoom`, decodeNumber), rows: true, actors: true, root: "lounge", actions: { ses_child: "Running bun test", ses_second: "Reading projection.ts" } })
      }
      for (const theme of ["light", "dark"] as const) {
        await page.evaluate(`document.documentElement.dataset.theme=${JSON.stringify(theme)}`)
        await Bun.write(join(captures, `family-1440x900-${theme}.png`), Buffer.from(await page.screenshot(), "base64"))
      }
    } finally { await page.close() }
  }, 60_000)

  test("silent idle gatherings preserve runtime labels and scene identity across selection and reconnect", async () => {
    const page = await openRemote("view=chat&presentation=office&team=two&gathering=1&inspectOffice=1")
    try {
      expect(await until(page, `window.__officeGame?.scene.getScene('office').latestFrames.length===3&&window.__officeGame.scene.getScene('office').latestFrames.every(frame=>frame.actor.status==='idle')`)).toBe(true)
      const projection = await page.evaluate(`window.__officeGame.scene.getScene('office').latestFrames.map(frame=>({id:frame.actor.id,status:frame.actor.status,text:frame.actor.statusText}))`)
      const operations = await page.evaluate(`remoteOperationReport()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, transports: (decodeNumber)(record["transports"]), operations: (decodeDictionary(decodeNumber))(record["operations"]) } })
      expect(await until(page, `window.__officeGame.scene.getScene('office').latestFrames.some(frame=>window.__officeGame.scene.getScene('office').director.gatheringPhase(frame.actor.id)?.stage==='talk')`, 420)).toBe(true)
      const identity = await page.evaluate(`(() => {const scene=window.__officeGame.scene.getScene('office');window.gatheringScene={scene,canvas:document.querySelector('.office-canvas-host canvas')};return {canvas:true,actors:scene.latestFrames.map(frame=>frame.actor.id)}})()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, canvas: (decodeBoolean)(record["canvas"]), actors: (decodeArray(decodeString))(record["actors"]) } })
      await page.evaluate(`document.querySelector('.office-roster__row[data-session-id="ses_child"]').click()`)
      expect(await until(page, `document.querySelector('.office-roster__row[data-session-id="ses_child"]')?.getAttribute('aria-current')==='true'`)).toBe(true)
      await page.evaluate(`[...document.querySelectorAll('.fixture__controls button')].find(button=>button.textContent.includes('Simulate disconnect and reconnect')).click()`)
      expect(await until(page, `document.querySelector('.office-workspace canvas')!==null&&window.__officeGame.scene.getScene('office').latestFrames.length===3&&window.__officeGame.scene.getScene('office').latestFrames.every(frame=>frame.actor.source==='projection')`, 150)).toBe(true)
      expect(await page.evaluate(`window.__officeGame.scene.getScene('office')===window.gatheringScene.scene&&document.querySelector('.office-workspace canvas')===window.gatheringScene.canvas`)).toBe(true)
      expect(await until(page, `JSON.stringify(window.__officeGame.scene.getScene('office').latestFrames.map(frame=>({id:frame.actor.id,status:frame.actor.status,text:frame.actor.statusText})))===${JSON.stringify(JSON.stringify(projection))}`, 150)).toBe(true)
      const after = await page.evaluate(`remoteOperationReport()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, transports: (decodeNumber)(record["transports"]), operations: (decodeDictionary(decodeNumber))(record["operations"]) } })
      expect(Object.keys(after.operations).filter((operation) => /standup|meeting|tool\./i.test(operation))).toEqual([])
      expect(after.operations["session.prompt"] ?? 0).toBe(operations.operations["session.prompt"] ?? 0)
      expect(identity.actors).toHaveLength(3)
    } finally { await page.close() }
  }, 90_000)

  test("activity bubbles and the idle root render at tablet and desktop sizes in both themes", async () => {
    for (const [width, height] of [[820, 1180], [1440, 900]] as const) {
      const page = await openRemote("view=chat&presentation=office&team=two&inspectOffice=1", width)
      try {
        await page.setViewport(width, height)
        expect(await until(page, `window.__officeGame?.scene.getScene('office').latestFrames.some(frame=>frame.actor.sessionID==='ses_fixture'&&frame.room==='lounge'&&!frame.moving)`, 150)).toBe(true)
        await page.evaluate(`document.querySelector('button[aria-label="Fit office"]').click()`)
        expect(await until(page, `window.__officeGame.scene.getScene('office').children.list.some(node=>node.type==='Text'&&node.visible&&node.text==='Reading projection.ts')`)).toBe(true)
        const activity = await page.evaluate(`(() => {
          const scene=window.__officeGame.scene.getScene('office');return {root:scene.latestFrames.find(frame=>frame.actor.sessionID==='ses_fixture').actor.status,
            roster:[...document.querySelectorAll('.office-roster__row .office-roster__status')].map(node=>node.textContent),
            bubbles:scene.children.list.filter(node=>node.type==='Text'&&node.visible).map(node=>node.text)};
        })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, root: (decodeString)(record["root"]), roster: (decodeArray(decodeString))(record["roster"]), bubbles: (decodeArray(decodeString))(record["bubbles"]) } })
        expect(activity.root).toBe("idle")
        expect(activity.roster).toContain("Reading projection.ts")
        expect(activity.roster).toContain("Running bun test")
        expect(activity.bubbles).toContain("Reading projection.ts")
        expect(activity.bubbles).toContain("Running bun test")
        expect(activity.bubbles).not.toContain("TASK")
        expect(activity.bubbles).not.toContain("Idle")
        expect(await until(page, `document.querySelector('.office-canvas-host canvas')?.getBoundingClientRect().height>180`)).toBe(true)
        await page.evaluate(`document.querySelector('.office-roster__toggle[aria-expanded="false"]')?.click()`)
        for (const theme of ["light", "dark"] as const) {
          await page.evaluate(`document.documentElement.dataset.theme=${JSON.stringify(theme)}`)
          await Bun.sleep(100)
          await Bun.write(join(captures, `family-${width}x${height}-${theme}.png`), Buffer.from(await page.screenshot(), "base64"))
        }
      } finally { await page.close() }
    }
  }, 60_000)

  test("hiding Office suspends family activity reads until the tab is visible", async () => {
    const page = await openRemote("view=chat&presentation=office&team=two")
    try {
      expect(await until(page, `(remoteOperationReport().operations['session.family.activity']??0)>=1`)).toBe(true)
      await page.evaluate(`Object.defineProperty(document,'hidden',{configurable:true,value:true});document.dispatchEvent(new Event('visibilitychange'))`)
      const before = await page.evaluate(`remoteOperationReport().operations['session.family.activity']??0`, decodeNumber)
      await Bun.sleep(3_150)
      expect(await page.evaluate(`remoteOperationReport().operations['session.family.activity']??0`)).toBe(before)
      await page.evaluate(`Object.defineProperty(document,'hidden',{configurable:true,value:false});document.dispatchEvent(new Event('visibilitychange'))`)
      expect(await until(page, `(remoteOperationReport().operations['session.family.activity']??0)>${before}`)).toBe(true)
      expect(await until(page, `providerAuthState().familyActivity?.status==='ready'`)).toBe(true)
      await choosePresentation(page, "Conversation")
      const stopped = await page.evaluate(`remoteOperationReport().operations['session.family.activity']??0`)
      await Bun.sleep(3_150)
      expect(await page.evaluate(`remoteOperationReport().operations['session.family.activity']??0`)).toBe(stopped)
    } finally { await page.close() }
  }, 20_000)

  test("an older connector asks for an update instead of inventing agent activity", async () => {
    const page = await openRemote("view=chat&presentation=office&familyActivity=unsupported")
    try {
      expect(await until(page, `document.querySelector('.office-roster__note[role="status"]')?.textContent.includes('Update YCoding')??false`)).toBe(true)
      expect(await page.evaluate(`[...document.querySelectorAll('.office-roster__status')].map(node=>node.textContent)`)).toEqual(["Needs your decision"])
      expect(await page.evaluate(`remoteOperationReport().operations['session.family.activity']??0`)).toBe(1)
    } finally { await page.close() }
  }, 30_000)

  test("updates the office from the stream and retains the transcript in Conversation", async () => {
    const page = await openRemote("scenario=conversation-tool-terminal-output-1440&presentation=office")
    try {
      expect(await until(page, `document.querySelector('.office-roster__row[aria-current="true"] .office-roster__status')?.textContent === 'Editing store.ts' && document.querySelectorAll('.office-workspace canvas').length === 1`, 150)).toBe(true)
      const before = await page.evaluate(`remoteOperationReport()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, transports: (decodeNumber)(record["transports"]), operations: (decodeDictionary(decodeNumber))(record["operations"]) } })
      await page.evaluate(`[...document.querySelectorAll('.fixture__controls button')].find((button) => button.textContent.includes('Simulate streaming step')).click()`)

      expect(await until(page, `document.querySelector('.office-roster__row[aria-current="true"] .office-roster__status')?.textContent === 'Editing store.ts'`)).toBe(true)
      expect(await officeHidesComposerAndInspector(page)).toBe(true)
      await choosePresentation(page, "Conversation")
      expect(await until(page, `document.querySelector('.conversation-pane')?.textContent.includes('Streaming through the relay with bounded tool output.') ?? false`)).toBe(true)
      const after = await page.evaluate(`remoteOperationReport()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, transports: (decodeNumber)(record["transports"]), operations: (decodeDictionary(decodeNumber))(record["operations"]) } })
      expect(after.operations["session.subscribe"] ?? 0).toBe(before.operations["session.subscribe"] ?? 0)
      expect(after.transports).toBe(before.transports)
    } finally {
      await page.close()
    }
  }, 60_000)

  test("points to pending requests from the office and keeps replies on the existing cards", async () => {
    const page = await openRemote("scenario=permission-guardrail-form-requests-1440&presentation=office")
    try {
      expect(await until(page, `document.querySelector('.office-attention') !== null`)).toBe(true)
      expect(await page.evaluate(`document.querySelector('.office-attention').textContent`)).toMatch(/need(s)? your reply/)
      await page.evaluate(`document.querySelector('.office-attention').click()`)
      expect(await until(page, `document.activeElement?.id === 'pending-requests'`)).toBe(true)

      const before = await page.evaluate(`remoteOperationReport()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, transports: (decodeNumber)(record["transports"]), operations: (decodeDictionary(decodeNumber))(record["operations"]) } })
      const sending = await page.evaluate(`(() => {
        const button = [...document.querySelectorAll('#pending-requests button')].find(button => button.textContent.trim() === 'Allow once')
        const request = button.closest('.request--permission')
        button.click()
        return request.textContent.includes('Sending human decision') && button.disabled
      })()`)
      expect(sending).toBe(true)
      expect(await until(page, `!document.querySelector('#pending-requests .request--permission')`)).toBe(true)
      expect(await page.evaluate(`remoteOperationReport().operations['session.permission.reply']`)).toBe((before.operations["session.permission.reply"] ?? 0) + 1)
    } finally {
      await page.close()
    }
  }, 60_000)

  test("keeps an unknown prompt outcome visible across presentation switches without resending it", async () => {
    const page = await openRemote("view=chat&promptOutcome=unknown&presentation=office")
    try {
      expect(await until(page, `document.querySelector('.office-roster__row[aria-current="true"]') !== null`)).toBe(true)
      expect(await officeHidesComposerAndInspector(page)).toBe(true)
      await choosePresentation(page, "Conversation")
      expect(await until(page, `document.querySelector('.composer__input') !== null`)).toBe(true)
      await page.evaluate(`(() => {
        const input = document.querySelector('.composer__input')
        input.value = 'Work on the office'
        input.dispatchEvent(new InputEvent('input', { bubbles: true }))
        document.querySelector('button[aria-label="Send prompt"]').click()
      })()`)
      expect(await until(page, `document.querySelector('.delivery-status[data-state="unknown"]') !== null && document.querySelector('.mutation-toast') === null`)).toBe(true)
      await choosePresentation(page, "Office")
      expect(await until(page, `document.querySelector('.office-roster__row[aria-current="true"]')?.textContent.includes('Outcome unknown') ?? false`)).toBe(true)

      for (let index = 0; index < 6; index += 1) {
        await choosePresentation(page, index % 2 === 0 ? "Conversation" : "Office")
        expect(await until(page, index % 2 === 0 ? `document.querySelector('.delivery-status[data-state="unknown"]') !== null && document.querySelector('.mutation-toast') === null` : `document.querySelector('.office-roster__row[aria-current="true"]')?.textContent.includes('Outcome unknown') ?? false`)).toBe(true)
      }
      await choosePresentation(page, "Conversation")
      expect(await until(page, `document.querySelector('.delivery-status[data-state="unknown"]') !== null && document.querySelector('.mutation-toast') === null`)).toBe(true)
      expect(await page.evaluate(`remoteOperationReport().operations['session.prompt'] ?? 0`)).toBe(1)
    } finally {
      await page.close()
    }
  }, 60_000)

  test("keeps the workspace usable and offers Conversation when the office renderer cannot load", async () => {
    const page = await openRemote("view=chat&presentation=office", 1440, (next) => next.blockURLs(["*create-game*"]))
    try {
      expect(await until(page, `document.querySelector('.office-workspace [role="alert"]')?.textContent.includes('could not start') ?? false`, 100)).toBe(true)
      expect(await page.evaluate(`document.querySelectorAll('.office-workspace canvas').length`)).toBe(0)
      expect(await page.evaluate(`document.querySelectorAll('.office-roster__row').length`)).toBeGreaterThan(0)
      expect(await officeHidesComposerAndInspector(page)).toBe(true)

      await page.evaluate(`[...document.querySelectorAll('.office-workspace [role="alert"] button')].find((button) => button.textContent.includes('normal view')).click()`)
      expect(await until(page, `document.querySelector('.office-workspace') === null && document.querySelector('.conversation-pane') !== null`)).toBe(true)
      expect(await page.evaluate(`document.querySelector('.composer textarea')?.disabled === false`)).toBe(true)
      expect(await page.evaluate(`document.querySelector('.presentation-switch') === null`)).toBe(true)
      expect(await page.evaluate(`localStorage.getItem('ycoding.remote.presentation')`)).toBe("conversation")
    } finally {
      await page.close()
    }
  }, 60_000)

  test("fills the main area with a responsive canvas and accessible roster at each breakpoint and theme", async () => {
    for (const [width, height] of [[820, 1180], [1024, 768], [1440, 560], [1440, 900], [1920, 1080]] as const) {
      const page = await openRemote("view=chat&presentation=office&inspectOffice=1", width)
      try {
        await page.evaluate(`document.querySelector('.fixture__banner').style.display='none';document.querySelector('.fixture__controls').style.display='none'`)
        await page.setCoarsePointer(width < 1024)
        await page.setViewport(width, height)
        expect(await until(page, `document.querySelectorAll('.office-roster__row').length >= 1 && document.querySelectorAll('.office-workspace canvas').length === 1`, 150)).toBe(true)
        const minimumStage = height < 600 ? 180 : width >= 1024 ? 300 : 220
        expect(await until(page, `document.querySelector('.office-workspace__canvas')?.getBoundingClientRect().height >= ${minimumStage}`, 150)).toBe(true)
        if (width >= 768 && width < 1024) {
          expect(await page.evaluate(`document.querySelector('.office-roster__toggle')?.getAttribute('aria-expanded') === 'false'`)).toBe(true)
          await page.evaluate(`document.querySelector('.office-roster__toggle').click()`)
          expect(await until(page, `document.querySelector('.office-roster__toggle')?.getAttribute('aria-expanded') === 'true' && document.querySelector('.office-roster__row')?.getBoundingClientRect().height >= 44`)).toBe(true)
        }
        const layout = await page.evaluate(`(() => {
          const stage=document.querySelector('.office-workspace__canvas').getBoundingClientRect()
          const roster=document.querySelector('.office-roster')
          const rosterRect=roster.getBoundingClientRect()
          return {
            overflow: document.documentElement.scrollWidth > innerWidth,
            verticalOverflow: document.documentElement.scrollHeight > innerHeight + 1,
            stage:stage.height,main:document.querySelector('.workspace__scroll').getBoundingClientRect().height,
            side:rosterRect.left >= stage.right-1,
            independentlyScrollable:getComputedStyle(roster).overflowY==='auto',
            rows: [...document.querySelectorAll('.office-roster__row')].map((row) => row.getBoundingClientRect().height),
            controls: [...document.querySelectorAll('.office-camera-controls button')].map((button) => button.getBoundingClientRect().height),
          }
        })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, overflow: (decodeBoolean)(record["overflow"]), verticalOverflow: (decodeBoolean)(record["verticalOverflow"]), stage: (decodeNumber)(record["stage"]), main: (decodeNumber)(record["main"]), side: (decodeBoolean)(record["side"]), independentlyScrollable: (decodeBoolean)(record["independentlyScrollable"]), rows: (decodeArray(decodeNumber))(record["rows"]), controls: (decodeArray(decodeNumber))(record["controls"]) } })
        expect(layout.overflow).toBe(false)
        expect(layout.verticalOverflow).toBe(false)
        expect(await officeHidesComposerAndInspector(page)).toBe(true)
        expect(layout.stage).toBeGreaterThanOrEqual(minimumStage)
        expect(layout.stage).toBeGreaterThan(layout.main * 0.45)
        expect(layout.side).toBe(width >= 1024)
        if (width >= 1024) expect(layout.independentlyScrollable).toBe(true)
        expect(layout.rows.every((row) => row >= 44)).toBe(true)
        expect(layout.controls.every((target) => Math.round(target) >= 44)).toBe(true)
        expect(await until(page, `[...document.querySelectorAll('.office-roster__row')].every(row=>row.getAnimations().every(animation=>animation.playState==='finished'))`)).toBe(true)
        for (const theme of ["light", "dark"] as const) {
          await page.evaluate(`document.documentElement.dataset.theme=${JSON.stringify(theme)}`)
          await Bun.sleep(600)
          const capture = join(captures, `${width}x${height}-${theme}.png`)
          await Bun.write(capture, Buffer.from(await page.screenshot(), "base64"))
          expect((await Bun.file(capture).arrayBuffer()).byteLength).toBeGreaterThan(12_000)
        }
        await page.setReducedMotion(true)
        await page.evaluate(`document.querySelector('button[aria-label="Fit office"]').click()`)
        expect(await until(page, `(() => {const scene=window.__officeGame.scene.getScene('office'),camera=scene.cameras.main;return scene.latestFrames.every(frame=>!frame.moving)&&camera.worldView.left<=1&&camera.worldView.top<=1&&camera.worldView.right>=${worldWidth - 1}&&camera.worldView.bottom>=${worldHeight - 1}})()`)).toBe(true)
        for (const theme of ["light", "dark"] as const) {
          await page.evaluate(`document.documentElement.dataset.theme=${JSON.stringify(theme)}`)
          await Bun.sleep(600)
          await Bun.write(join(captures, `${width}x${height}-${theme}-fit-reduced.png`), Buffer.from(await page.screenshot(), "base64"))
        }
      } finally {
        await page.close()
      }
    }
  }, 90_000)

  test("phone presentation remains Conversation even when Office is preferred", async () => {
    const page = await openRemote("view=chat&presentation=office", 390, async (target) => {
      await target.setCoarsePointer(true)
      await target.setViewport(390, 844)
    }, 'main.phone[data-phone-screen="focus"] .phone__page[aria-busy="false"]')
    try {
      expect(await until(page, `document.querySelector('.phone-compose')!==null&&document.querySelector('.composer__input')!==null`)).toBe(true)
      expect(await page.evaluate(`document.querySelectorAll('.office-workspace,.office-canvas-host canvas').length`)).toBe(0)
    } finally { await page.close() }
  }, 30_000)

  test("200% zoom uses the phone Conversation surface without horizontal overflow", async () => {
    const page = await openRemote("view=chat&presentation=office", 720, async (target) => {
      await target.setViewport(720, 450)
    }, 'main.phone[data-phone-screen="focus"] .phone__page[aria-busy="false"]')
    try {
      expect(await until(page, `document.querySelector('.phone-compose')!==null&&document.querySelector('.composer__input')!==null`, 150)).toBe(true)
      const layout = await page.evaluate(`(() => {
        return {
          overflow: document.documentElement.scrollWidth > innerWidth,
          targets: [...document.querySelectorAll('.phone-compose button')].map((element) => element.getBoundingClientRect().height),
        }
      })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, overflow: (decodeBoolean)(record["overflow"]), targets: (decodeArray(decodeNumber))(record["targets"]) } })
      expect(layout.overflow).toBe(false)
      expect(await page.evaluate(`document.querySelectorAll('.office-workspace,.office-canvas-host canvas').length`)).toBe(0)
      expect(layout.targets.some((height) => height >= 44)).toBe(true)
    } finally {
      await page.close()
    }
  }, 60_000)

  test("returning to Office after leaving it shows known members in place without replaying the entrance", async () => {
    const page = await openRemote("view=chat&presentation=office&team=two&inspectOffice=1")
    try {
      const placements = `window.__officeGame.scene.getScene('office').latestFrames.map(frame=>({id:frame.actor.sessionID,x:Math.floor(frame.position.x/32),y:Math.floor(frame.position.y/32),moving:frame.moving,leaving:frame.leaving})).sort((a,b)=>a.id.localeCompare(b.id))`
      expect(await until(page, `window.__officeGame?.scene.getScene('office').latestFrames.length===3&&window.__officeGame.scene.getScene('office').latestFrames.every(frame=>!frame.moving)`, 150)).toBe(true)
      const before = await page.evaluate(placements)
      await page.evaluate(`(() => {window.__entrances=[];const tick=()=>{for(const frame of window.__officeGame?.scene.getScene('office')?.latestFrames??[]){const y=Math.floor(frame.position.y/32);if(frame.moving||y>=37)window.__entrances.push({id:frame.actor.sessionID,moving:frame.moving,y})}requestAnimationFrame(tick)};tick()})()`)
      for (const [away, back] of [["/remote/settings", "/remote/session?session_id=ses_fixture&device_id=dev_studio"], ["/remote/usage", "/remote/session?session_id=ses_fixture&device_id=dev_studio"]] as const) {
        const mounts = await page.evaluate(`window.__officeMounts`, decodeNumber)
        await goTo(page, away === "/remote/settings" ? "settings" : "usage")
        expect(await until(page, `document.querySelectorAll('.office-canvas-host canvas').length===0`, 100)).toBe(true)
        await goTo(page, "chat", back)
        expect(await until(page, `window.__officeMounts===${mounts + 1}&&window.__officeGame.scene.getScene('office').latestFrames.length===3`, 150)).toBe(true)
        await Bun.sleep(700)
        expect(await page.evaluate(placements)).toEqual(before)
        expect(await page.evaluate(`!document.querySelector('.office-notice[role=status]')`)).toBe(true)
      }
      expect(await page.evaluate(`window.__entrances`)).toEqual([])
    } finally { await page.close() }
  }, 90_000)

  test("shows the selected Session's real subagent once and announces only live verified handoffs", async () => {
    const page = await openRemote("view=chat&presentation=office")
    try {
      const childRow = `document.querySelector('.office-roster__row[data-session-id="ses_child"]')`
      expect(await until(page, `${childRow}?.querySelector('.office-roster__name')?.textContent.includes('· general') ?? false`)).toBe(true)
      expect(await page.evaluate(`${childRow}.querySelector('.office-roster__status').textContent`)).toBe("Running bun test")
      expect(await until(page, `${childRow}?.querySelector('.office-roster__room') === null`, 150)).toBe(true)
      expect(await until(page, `document.querySelector('.office-roster__row[data-session-id="ses_fixture"] .office-roster__room') === null`)).toBe(true)
      expect(await page.evaluate(`document.querySelectorAll('.office-roster__row').length`)).toBe(2)
      expect(await page.evaluate(`document.querySelector('.office-roster [role="status"]').textContent`)).toBe("")
      await page.evaluate(`(() => {window.officeAnnouncements=[];new MutationObserver(()=>{for(const status of document.querySelectorAll('.office-roster [role="status"]'))if(['Delegated to subagent Fix flaky suite.','Subagent Fix flaky suite reported completed.'].includes(status.textContent))window.officeAnnouncements.push(status.textContent)}).observe(document.body,{childList:true,characterData:true,subtree:true})})()`)

      await page.evaluate(`[...document.querySelectorAll('.fixture__controls button')].find((button) => button.textContent.includes('Simulate subagent handoff')).click()`)
      expect(await until(page, `document.querySelector('.office-roster [role="status"]')?.textContent === 'Delegated to subagent Fix flaky suite.'`)).toBe(true)
      expect(await until(page, `document.querySelector('.office-roster [role="status"]').textContent === 'Subagent Fix flaky suite reported completed.'`)).toBe(true)
      const handoff = await page.evaluate(`(() => {const report=remoteOperationReport();return {transcriptLoads:report.operations['session.snapshot']??0,prompts:report.operations['session.prompt']??0,announcements:window.officeAnnouncements.filter(text=>text==='Delegated to subagent Fix flaky suite.'||text==='Subagent Fix flaky suite reported completed.').length}})()`)
      await page.evaluate(`[...document.querySelectorAll('.fixture__controls button')].find((button) => button.textContent.includes('disconnect and reconnect')).click()`)
      expect(await until(page, `remoteOperationReport().operations['session.subagent.list'] > 1`)).toBe(true)
      await page.evaluate(`Object.defineProperty(document,'hidden',{configurable:true,value:true});document.dispatchEvent(new Event('visibilitychange'));Object.defineProperty(document,'hidden',{configurable:true,value:false});document.dispatchEvent(new Event('visibilitychange'))`)
      expect(await page.evaluate(`(() => {const report=remoteOperationReport();return {transcriptLoads:report.operations['session.snapshot']??0,prompts:report.operations['session.prompt']??0,announcements:window.officeAnnouncements.filter(text=>text==='Delegated to subagent Fix flaky suite.'||text==='Subagent Fix flaky suite reported completed.').length}})()`)).toEqual(handoff)
      expect(await until(page, `${childRow} === null`, 350)).toBe(true)
      expect(await page.evaluate(`document.querySelector('.office-workspace') !== null && document.querySelector('.office-roster__row[data-session-id="ses_fixture"]') !== null`)).toBe(true)
    } finally {
      await page.close()
    }
  }, 60_000)

  test("shows one agent when no subagents are reported and preserves the Conversation route", async () => {
    const unsupported = await openRemote("view=chat&presentation=office&team=unsupported")
    try {
      expect(await until(unsupported, `document.querySelector('.office-roster')?.textContent.includes('The connected machine does not report subagents.') ?? false`)).toBe(true)
      expect(await unsupported.evaluate(`document.querySelectorAll('.office-roster__row').length`)).toBe(1)
    } finally {
      await unsupported.close()
    }

    const page = await openRemote("view=chat&presentation=office&team=none")
    try {
      expect(await until(page, `document.querySelectorAll('.office-roster__row').length === 1 && document.querySelector('.office-workspace canvas') !== null`)).toBe(true)
      expect(await page.evaluate(`document.querySelector('.office-roster__row').dataset.sessionId`)).toBe("ses_fixture")
      await page.evaluate(`document.querySelector('button[aria-label="Back to conversation"]').click()`)
      expect(await until(page, `document.querySelector('.office-workspace') === null && document.querySelector('.top-bar__title')?.textContent === 'Stream remote output safely'`)).toBe(true)
    } finally {
      await page.close()
    }
  }, 60_000)

  test("persists Office settings, resets the whole Office page from its header, and opens the chosen presentation", async () => {
    const page = await openRemote("view=settings&presentation=conversation")
    try {
      await openOfficeSettings(page)
      expect(await until(page, `document.querySelector('#office-settings') !== null`)).toBe(true)
      await chooseSetting(page, "office-view", "Office")
      await chooseSelect(page, "office-quality", "Battery · 20 FPS")
      await chooseSelect(page, "office-bubbles", "Completed text")
      expect(await page.evaluate(`localStorage.getItem('ycoding.remote.presentation')`)).toBe("office")
      expect(JSON.parse(await page.evaluate(`localStorage.getItem('ycoding.office')`, decodeString))).toMatchObject({ version: 1, quality: "battery", bubbles: "excerpt" })

      await page.evaluate(`document.querySelector('button[aria-label="Reset Office"]').click()`)
      expect(await until(page, `document.querySelector('[aria-labelledby="office-settings"] [role="status"]')?.textContent === 'Office settings reset.'`)).toBe(true)
      expect(JSON.parse(await page.evaluate(`localStorage.getItem('ycoding.office')`, decodeString))).toEqual({
        version: 1, motion: "system", bubbles: "status", labels: true, followSelected: true, quality: "standard",
      })
      expect(await page.evaluate(`localStorage.getItem('ycoding.remote.presentation')`)).toBe("conversation")
      await chooseSetting(page, "office-view", "Office")

      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&presentation=keep`)
      expect(await until(page, `document.querySelector('.office-workspace') !== null`)).toBe(true)
    } finally {
      await page.close()
    }
  }, 60_000)
})

async function officeHidesComposerAndInspector(page: Page) {
  return page.evaluate(`(() => document.querySelector('.office-workspace__inspector') === null && [...document.querySelectorAll('.composer')].every((composer) => { const host = composer.closest('.composer-resident'); return host && (getComputedStyle(host).display === 'none' || getComputedStyle(host).contentVisibility === 'hidden' || host.inert && host.getAttribute('aria-hidden') === 'true') }))()`, decodeBoolean)
}

async function goTo(page: Page, destination: string, href?: string) {
  expect(await until(page, `document.querySelector('.overlay--sessions-sheet') === null`)).toBe(true)
  await page.evaluate(`document.querySelector('.top-bar:not([inert]) .top-bar__switcher').click()`)
  const link = `.overlay--sessions-sheet[open] .destinations a[data-destination="${destination}"]${href === undefined ? "" : `[href=${JSON.stringify(href)}]`}`
  expect(await until(page, `document.querySelector(${JSON.stringify(link)}) !== null`)).toBe(true)
  await page.evaluate(`document.querySelector(${JSON.stringify(link)}).click()`)
}

async function openOfficeSettings(page: Page) {
  const entry = `[...document.querySelectorAll('nav[aria-label="Settings sections"] button')].find((button) => button.textContent.trim() === "Office")`
  expect(await until(page, `!!${entry}`)).toBe(true)
  await page.evaluate(`${entry}.click()`)
}

async function chooseSetting(page: Page, id: string, label: string) {
  await page.evaluate(`[...document.querySelectorAll('[aria-labelledby="${id}-label"] [role="radio"]')].find((button) => button.textContent.trim() === ${JSON.stringify(label)}).click()`)
  expect(await until(page, `[...document.querySelectorAll('[aria-labelledby="${id}-label"] [role="radio"]')].find((button) => button.textContent.trim() === ${JSON.stringify(label)}).getAttribute('aria-checked') === 'true'`)).toBe(true)
}

async function chooseSelect(page: Page, id: string, label: string) {
  await page.evaluate(`document.querySelector('#${id} .custom-select__trigger').click()`)
  const option = `[...document.querySelectorAll('.custom-select__option')].find((item) => item.textContent.includes(${JSON.stringify(label)}))`
  expect(await until(page, `${option} !== undefined`)).toBe(true)
  await page.evaluate(`${option}.click()`)
  expect(await until(page, `document.querySelector('#${id} .custom-select__trigger').textContent.includes(${JSON.stringify(label)})`)).toBe(true)
}

async function choosePresentation(page: Page, label: "Conversation" | "Office") {
  if (label === "Conversation") {
    await page.evaluate(`[...document.querySelectorAll('.presentation-switch [role="radio"]')].find((button) => button.textContent.trim() === "Conversation").click()`)
    return
  }
  expect(await page.evaluate(`document.querySelector('.presentation-switch') === null`)).toBe(true)
  await goTo(page, "settings")
  await openOfficeSettings(page)
  expect(await until(page, `document.querySelector('[aria-labelledby="office-view-label"] [role="radio"]') !== null`)).toBe(true)
  await chooseSetting(page, "office-view", "Office")
  await goTo(page, "chat")
}

async function until(page: Page, expression: string, attempts = 300): Promise<boolean> {
  for (let attempt = 0; attempt < attempts; attempt += 1) {
    if (await page.evaluate(expression)) return true
    await Bun.sleep(100)
  }
  return false
}

async function openRemote(query: string, width = 1440, prepare?: (page: Page) => Promise<unknown>, mount = ".app") {
  if (!browser) throw new Error("Browser was not initialized")
  const page = await browser.openPage()
  await page.setViewport(width, 900)
  await prepare?.(page)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?${query}`)
  await page.evaluate(`document.readyState === 'complete' || new Promise(resolve => window.addEventListener('load', () => resolve(true), { once: true }))`)
  for (let attempt = 0; attempt < 300; attempt += 1) {
    if (await page.evaluate(`document.querySelector(${JSON.stringify(mount)}) !== null`)) return page
    await Bun.sleep(100)
  }
  await page.close()
  throw new Error(`${query}: remote workspace did not render`)
}

async function ready() {
  return fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((response) => response.ok).catch(() => false)
}

async function officeJump(page: Page, screen: number) {
  await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-navigate', { detail: ${screen} }))`)
}

async function pressOffice(page: Page, selector: string) {
  const center = await page.evaluate(`(async () => {
    await document.fonts.ready
    await Promise.allSettled(document.getAnimations().filter(animation => Number.isFinite(animation.effect.getTiming().iterations)).map(animation => animation.finished))
    const button = document.querySelector(${JSON.stringify(selector)})
    button.scrollIntoView({block:'nearest'})
    const b = button.getBoundingClientRect(), x = b.x + b.width/2, y = b.y + b.height/2
    return button.contains(document.elementFromPoint(x,y)) ? [x,y] : []
  })()`, decodeArray(decodeNumber))
  expect(center.length, selector).toBe(2)
  await page.mouse("mousePressed", center[0]!, center[1]!)
  await page.mouse("mouseReleased", center[0]!, center[1]!)
}

test("Office map reloads keep the exact room roster and return only the current Session actor to the floor", async () => {
  const query = "view=chat&team=two&childTranscript=ready&presentation=office&device_id=dev_studio&session_id="
  const page = await browser!.openPage()
  try {
    for (const id of ["ses_child", "ses_fixture", "ses_child"]) {
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?${query}${id}`)
      expect(await until(page, `Array.from(document.querySelectorAll('.office-rooms__count')).reduce((total, row) => total + Number(row.innerText), 0) === 3`, 150)).toBe(true)
      expect(await page.evaluate(`Array.from(document.querySelectorAll('.office-roster__row'), row => row.dataset.sessionId).sort()`)).toEqual(["ses_child", "ses_fixture", "ses_second"])
      expect(await page.evaluate(`document.querySelector('.office-roster__row[aria-current=true]')?.dataset.sessionId`)).toBe(id)
      await page.evaluate(`location.hash = '#screen/87'`)
      expect(await until(page, `document.querySelectorAll('.office-floor__desk').length === 3`)).toBe(true)
      expect(await page.evaluate(`Array.from(document.querySelectorAll('.office-floor__desk[aria-pressed=true]'), desk => desk.dataset.sessionId)`)).toEqual([id])
      expect(await page.evaluate(`document.querySelector('.office-floor__task')?.dataset.sessionId`)).toBe(id)
      expect(await page.evaluate(`remoteMutationReport()`)).toEqual([])
    }
  } finally { await page.close() }
}, 45_000)

test("Office floor selects the exact live task without opening the map or changing the saved view", async () => {
  const page = await openRemote("view=chat&team=two&childTranscript=ready&presentation=conversation&theme=dark")
  try {
    expect(await until(page, `!!document.querySelector('#opsNav')`)).toBe(true)
    await officeJump(page, 87)
    expect(await until(page, `document.querySelectorAll('.office-floor__desk').length === 3`)).toBe(true)
    expect(await page.evaluate(`!!document.querySelector('.office-canvas-host canvas')`)).toBe(false)
    expect(await page.evaluate(`getComputedStyle(document.querySelector('.office-floor .preferences__inner')).animationDuration`)).toBe("0.26s")
    await pressOffice(page, '.office-floor__desk[data-session-id="ses_second"]')
    expect(await until(page, `document.querySelector('.office-floor__task')?.textContent.includes('Inspect source')`)).toBe(true)
    expect(await page.evaluate(`document.querySelector('.office-floor__desk[aria-pressed=true]')?.textContent.trim()`)).toBe("researcher")
    await pressOffice(page, '.office-floor__task')
    expect(await until(page, `document.querySelector('[data-detail=agent] .team-ops__detail-desc')?.textContent === 'Inspect source'`)).toBe(true)
    await pressOffice(page, '.op-page__back')
    expect(await until(page, `!!document.querySelector('.office-floor__desk[data-session-id="ses_second"][aria-pressed=true]')`)).toBe(true)
    expect(await page.evaluate(`document.activeElement.dataset.sessionId`)).toBe("ses_second")
    await pressOffice(page, '.office-floor__team')
    expect(await until(page, `!!document.querySelector('[data-ops-workspace=team] .team-ops__tree')`)).toBe(true)
    await officeJump(page, 87)
    await officeJump(page, 1)
    expect(await until(page, `!!document.querySelector('.conversation-pane') && !document.querySelector('.app--office')`)).toBe(true)
    expect(await page.evaluate(`remoteOperationReport().operations['session.prompt'] ?? 0`)).toBe(0)
  } finally { await page.close() }
}, 45_000)

test("Office floor fits the three reference sizes, routes to settings and follows a room occupant", async () => {
  const page = await openRemote("view=chat&team=two&childTranscript=ready&presentation=conversation&theme=dark&inspectOffice=1")
  try {
    await page.setReducedMotion(true)
    expect(await until(page, `!!document.querySelector('#opsNav')`)).toBe(true)
    await officeJump(page, 87)
    expect(await until(page, `document.querySelectorAll('.office-floor__desk').length === 3`)).toBe(true)
    for (const [width, height, span, tall] of [[950, 816, 613, 306], [1363, 936, 924, 306]] as const) {
      await page.setViewport(width, height)
      expect(await until(page, `(() => { document.querySelector('.team-control__panel:not(.team-control--exiting) .reader-panel__collapse')?.click(); return !document.querySelector('.team-control__panel') })()`)).toBe(true)
      expect(await until(page, `(() => {
        const room=document.querySelector('.office-floor__desks'), b=room?.getBoundingClientRect()
        return b && Math.abs(b.width-${span}) < 1 && Math.abs(b.height-${tall}) < 1 && room.scrollWidth<=room.clientWidth && document.documentElement.scrollWidth<=innerWidth
      })()`), `Office geometry at ${width}`).toBe(true)
      await Bun.write(join(captures, `desks-${width}.png`), Buffer.from(await page.screenshot(), "base64"))
    }
    await page.setViewport(950, 816)
    expect(await page.evaluate(`getComputedStyle(document.querySelector('.office-floor .preferences__inner')).animationName`)).toBe("none")
    await pressOffice(page, '.office-floor__desk[data-session-id="ses_second"]')
    await pressOffice(page, '.office-floor__settings')
    expect(await until(page, `!!document.querySelector('#office-settings')`)).toBe(true)
    await pressOffice(page, '.top-bar__settings-close')
    expect(await until(page, `!!document.querySelector('.office-floor__map')`)).toBe(true)
    expect(await page.evaluate(`document.querySelector('.office-floor__task')?.dataset.sessionId`)).toBe("ses_second")
    await page.evaluate(`document.querySelector('.office-floor__more').open = true`)
    await pressOffice(page, '.office-floor__map')
    expect(await until(page, `!!document.querySelector('.office-workspace canvas') && !!document.querySelector('.office-rooms__chip[data-room=block] .office-rooms__count')?.textContent.match(/[1-9]/)`, 150)).toBe(true)
    expect(await page.evaluate(`document.querySelector('.office-roster__row[aria-current=true]')?.dataset.sessionId`)).toBe("ses_second")
    expect(await page.evaluate(`document.querySelector('.office-workspace').scrollWidth <= innerWidth`)).toBe(true)
    await pressOffice(page, '.office-rooms__chip[data-room=block]')
    expect(await until(page, `!!document.querySelector('.office-room-card [data-session-id="ses_child"]')`, 100)).toBe(true)
    await pressOffice(page, '.office-room-card [data-session-id="ses_child"]')
    expect(await until(page, `document.querySelector('.office-floor__task')?.textContent.includes('Fix flaky suite')`)).toBe(true)
    await pressOffice(page, '.office-floor__task')
    expect(await until(page, `document.querySelector('[data-detail=agent] .team-ops__detail-desc')?.textContent === 'Fix flaky suite'`)).toBe(true)
    await page.setViewport(375, 812)
    expect(await until(page, `document.querySelector('main.phone') !== null && document.querySelector('.office-floor') === null && document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
  } finally { await page.close() }
}, 60_000)

test("Office floor uses a single header and an unclipped close button with the selected page in view", async () => {
  const page = await openRemote("view=chat&team=two&presentation=conversation&theme=light", 950)
  try {
    expect(await until(page, `!!document.querySelector('#opsNav')`)).toBe(true)
    await officeJump(page, 87)
    expect(await until(page, `document.querySelectorAll('.office-floor__desk').length === 3`)).toBe(true)
    for (const width of [950, 1363]) {
      await page.setViewport(width, 900)
      expect(await until(page, `(() => {
        const bar = document.querySelector('.office-bar'), row = document.querySelector('.office-floor .preferences__rail [aria-current=page]')
        const bounds = row.closest('nav').getBoundingClientRect(), selected = row.getBoundingClientRect()
        return !document.querySelector('.app__head .top-bar')?.getClientRects().length && bar.lastElementChild.getBoundingClientRect().right <= innerWidth &&
          selected.top >= bounds.top && selected.bottom <= bounds.bottom
      })()`, 15), `header and selected row at ${width}`).toBe(true)
    }

    await page.evaluate(`document.querySelector('.office-floor__desk[data-session-id="ses_second"]').focus()`)
    await page.pressKey("Enter", "Enter", 13, "\r")
    expect(await page.evaluate(`document.querySelector('.office-floor__task')?.dataset.sessionId`)).toBe("ses_second")
    await page.evaluate(`[...document.querySelectorAll('.fixture__controls button')].find(button => button.textContent.includes('disconnect and reconnect')).click()`)
    expect(await until(page, `remoteOperationReport().operations['session.subagent.list'] > 1 && document.querySelector('.office-floor__task:not(:disabled)')?.dataset.sessionId === 'ses_second'`)).toBe(true)
    await page.pressEscape()
    expect(await until(page, `!!document.querySelector('.conversation-pane') && !document.querySelector('.office-floor')`)).toBe(true)
    expect(await page.evaluate(`performance.getEntriesByType('resource').some(entry => entry.name.includes('/office/create-game'))`)).toBe(false)
    await page.setViewport(375, 900)
    expect(await until(page, `document.querySelector('main.phone') !== null && document.querySelector('.office-floor') === null && document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
  } finally { await page.close() }
}, 35_000)

test("Office floor returns to a preferred detailed map without rewriting the saved presentation", async () => {
  const page = await openRemote("view=chat&presentation=office&team=two&inspectOffice=1")
  try {
    expect(await until(page, `!!document.querySelector('.office-workspace canvas')`, 150)).toBe(true)
    await pressOffice(page, '.office-rooms__chip:not([data-room])')
    expect(await until(page, `!!document.querySelector('.office-floor__desk')`)).toBe(true)
    await pressOffice(page, '.office-bar [aria-label="Close Office floor"]')
    expect(await until(page, `!!document.querySelector('.office-workspace canvas')`, 100)).toBe(true)
    expect(await page.evaluate(`document.querySelector('.presentation-switch [aria-checked=true]')?.textContent.trim()`)).toBe("Office")
    await officeJump(page, 87)
    expect(await until(page, `!!document.querySelector('.office-floor__map')`)).toBe(true)
    await page.evaluate(`document.querySelector('.office-floor__more').open = true`)
    await pressOffice(page, '.office-floor__map')
    await pressOffice(page, '.presentation-switch [aria-checked=false]')
    expect(await until(page, `!!document.querySelector('.conversation-pane') && !document.querySelector('.office-workspace')`)).toBe(true)
  } finally { await page.close() }
}, 45_000)
