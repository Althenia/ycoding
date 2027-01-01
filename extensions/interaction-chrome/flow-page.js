export function clearFlowPage() {
  const job = globalThis.__ycodingInteraction?.flow
  if (!job) return
  job.epoch++
  job.staged = undefined
  job.upload?.clear()
  job.interrupt?.()
}

export async function flowPage(input) {
  const control = globalThis.__ycodingInteraction
  const flow = input.flow
  const failed = (code) => ({ state: "failed", code })
  const pause = (reason) => ({ state: "paused", reason })
  if (!control?.link.isConnected || control.flow && control.flow.jobID !== flow.jobID) return failed("policy")
  const job = control.flow ??= { jobID: flow.jobID, epoch: 0, previews: [], changes: new Set() }
  const epoch = job.epoch
  const current = () => globalThis.__ycodingInteraction === control && control.link.isConnected && control.flow === job &&
    job.epoch === epoch && Date.now() < input.deadline && location.origin === input.origin && location.pathname === input.pathname &&
    !location.search && !location.hash && window === window.top && !window.frames.length && !document.querySelector("iframe,frame,fencedframe")
  if (!current()) return failed("stale")
  const hash = async (data) => {
    const bytes = typeof data === "string" ? new TextEncoder().encode(data) : data
    return Array.from(new Uint8Array(await crypto.subtle.digest("SHA-256", bytes)), (byte) => byte.toString(16).padStart(2, "0")).join("")
  }
  const upload = job.upload
  if (flow.kind === "uploadChunk") {
    if (!upload || upload.transferID !== flow.transferID || upload.offset !== flow.offset || upload.sealed) return failed("transfer")
    const data = Uint8Array.fromBase64(flow.data, { lastChunkHandling: "strict" })
    if (data.length > 147_456 || !data.length || upload.offset + data.length > upload.bytes) return failed("transfer")
    upload.buffer.set(data, upload.offset)
    upload.offset += data.length
    upload.renew()
    return { state: "uploading", offset: upload.offset }
  }
  if (flow.kind === "uploadEnd" && input.phase !== "drop") {
    if (!upload || upload.transferID !== flow.transferID || upload.offset !== upload.bytes || upload.sealed) return failed("transfer")
    const bytes = upload.buffer
    const magic = (offset, values) => values.every((byte, i) => bytes[offset + i] === byte)
    const signature = (offset, n) => String.fromCharCode(...bytes.subarray(offset, offset + n))
    const correct = upload.mime === "image/png" ? magic(0, [137, 80, 78, 71, 13, 10, 26, 10]) :
      upload.mime === "image/jpeg" ? magic(0, [255, 216, 255]) :
      upload.mime === "image/webp" ? signature(0, 4) === "RIFF" && signature(8, 4) === "WEBP" :
      upload.mime === "video/mp4" && signature(4, 4) === "ftyp" && ["isom", "iso2", "mp41", "mp42", "avc1", "M4V "].includes(signature(8, 4))
    if (!correct || await hash(bytes) !== upload.digest || !current() || job.upload !== upload) {
      upload.clear()
      return failed("transfer")
    }
    upload.sealed = true
    return { state: "sealed" }
  }

  const visible = (node) => {
    if (!node?.isConnected || node.ownerDocument !== document || node.closest('[inert],[hidden],[aria-hidden="true"]')) return false
    const bounds = node.getBoundingClientRect()
    return bounds.width > 0 && bounds.height > 0 && node.checkVisibility({ opacityProperty: true, visibilityProperty: true })
  }
  const all = (root, selector) => {
    const values = root.querySelectorAll(selector)
    if (values.length > 4096) throw new Error("ambiguous")
    return Array.from(values).filter(visible)
  }
  const tidy = (value) => String(value ?? "").normalize("NFC").replace(/\s+/gu, " ").trim()
  const label = (node) => {
    const names = node.getAttribute("aria-labelledby")?.split(/\s+/).map((id) => document.getElementById(id)).filter(visible)
    return tidy(names?.map((name) => name.innerText).join(" ") || node.getAttribute("aria-label") || node.getAttribute("alt") ||
      Array.from(node.labels ?? []).filter(visible).map((name) => name.innerText).join(" ") || node.getAttribute("title") ||
      node.getAttribute("placeholder") || node.innerText)
  }
  const one = (values) => values.length === 1 ? values[0] : undefined
  const outside = (node) => !node.closest('article,[role="article"],[role="listitem"],textarea,[contenteditable]')
  const available = (node) => visible(node) && !node.matches(":disabled,[readonly]") &&
    !node.closest('[aria-disabled="true"],[aria-busy="true"],a[href],label[for]')
  const attributes = (node) => ["id", "name", "title", "aria-label", "placeholder", "class", "autocomplete"].map((name) => node.getAttribute(name)).join(" ")
  const sensitive = /password|passcode|passphrase|one[ _-]*time|verification[ _-]*code|security[ _-]*code|card[ _-]*(?:number|no)|cvv|cvc|secret|\botp\b|\bpin\b|cc-|รหัสผ่าน|รหัสยืนยัน/iu
  const risk = () => {
    const fields = all(document, 'input,textarea,[contenteditable],[role="textbox"]')
    if (fields.some((node) => node.matches('input[type="password" i],input[type="email" i],[data-sensitive],[data-private]') ||
      sensitive.test(`${attributes(node)} ${label(node)}`))) return "sensitive"
    const warnings = all(document, '[id],[class],[role="alert"],[aria-label],form,h1,h2').filter(outside)
    if (warnings.some((node) => /captcha|turnstile|human[ _-]*(?:check|verification)|verify[ _-]*(?:you are|human)|challenge-platform|ยืนยันว่าคุณเป็นมนุษย์/iu
      .test(attributes(node) + (node.matches('h1,h2,[role="alert"]') ? ` ${label(node)}` : "")))) return "captcha"
    if (all(document, 'dialog[open],[role="alertdialog"],[role="dialog"][aria-modal="true"]').length) return "dialog"
    return undefined
  }
  const held = risk()
  if (held) return pause(held)
  const click = (button, submit = false) => {
    if (!current() || risk() || !available(button) || !button.matches('button,[role="button"],[role="radio"],[role="option"],[role="tab"],[role="switch"],[role="menuitem"],input[type=radio],input[type=checkbox]')) return false
    if (button.form && button.type === "submit" && (!submit || button.hasAttribute("formaction") || button.hasAttribute("formtarget") ||
      button.form.action !== location.href || button.form.target && button.form.target !== "_self")) return false
    HTMLElement.prototype.click.call(button)
    return true
  }
  const entries = (root) => all(root, 'span,p,output,strong,small,b,div,li,button,h1,h2,h3,[role="status"],[aria-label]')
    .filter((node) => node.childElementCount === 0 || node.hasAttribute("aria-label"))
  const header = () => entries(document).filter((node) => outside(node) && !node.closest('form,[role="form"],menu,[role="menu"]'))
  const accountLabel = () => {
    const candidates = all(document, 'a[href],button[aria-label],[role="button"][aria-label]').filter((node) => outside(node) &&
      !node.closest('form,[role="form"]') && /^(?:Google Account|บัญชี Google)\s*:\s*\S/iu.test(label(node)) &&
      (node.matches('a[href]') ? node.origin === "https://accounts.google.com" : node.closest('header,[role="banner"],nav')))
    const name = one(candidates) && label(candidates[0])
    return name && name.length <= 512 ? name : undefined
  }
  const name = accountLabel()
  if (!name) {
    if (all(document, 'button,a[href],[role="button"]').some((node) => outside(node) && /^(?:sign in|log in|sign in with google|เข้าสู่ระบบ|ลงชื่อเข้าใช้)$/iu.test(label(node)))) return pause("sensitive")
    if (flow.kind === "prepare" && document.readyState !== "complete") return { state: "preparing" }
    return failed(job.account || flow.account ? "account" : "access")
  }
  const account = await hash(`account:${name}`)
  if (flow.account && flow.account !== account || job.account && job.account !== account || input.account && input.account !== account) return failed("account")
  const same = () => current() && name === accountLabel() && !risk()
  if (!same()) return failed("stale")
  job.account = account
  const number = (text) => {
    const latin = text.replace(/[๐-๙]/gu, (digit) => String(digit.charCodeAt(0) - 3664))
    if (!/^(?:\d{1,10}|\d{1,3}(?:,\d{3}){1,3})$/.test(latin)) return undefined
    const value = Number(latin.replaceAll(",", ""))
    return value <= 2_147_483_647 ? value : undefined
  }
  const amount = (nodes, rule) => {
    const values = nodes.map((node) => rule.exec(label(node))).filter(Boolean)
    return values.length === 1 ? number(values[0][1]) : undefined
  }
  const access = () => {
    const nodes = header()
    const plan = one(nodes.filter((node) => /^(?:Google AI (?:Plus|Pro|Ultra)(?: \(\d+x\))?|(?:แพ็กเกจ|สมาชิก) Google AI (?:Plus|Pro|Ultra))$/iu.test(label(node))))
    const remaining = amount(nodes, /^(?:เครดิต AI (?:ที่รวมอยู่)?คงเหลือ\s*)?([0-9๐-๙,]+)\s*(?:included (?:AI )?credits? remaining|included (?:AI )?credits? left|เครดิต AI ที่รวมอยู่คงเหลือ|เครดิต AI ที่รวมอยู่ที่เหลือ|เครดิต AI คงเหลือ)$/iu)
    return { plan: !!plan, remaining }
  }
  const path = input.pathname.replace(/\/$/, "")
  const projectPath = (a) => {
    if (a.origin !== location.origin || a.search || a.hash || a.username || a.password || a.download || a.target && a.target !== "_self") return undefined
    return /^\/fx\/tools\/flow\/project\/[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/.test(a.pathname) ? a.pathname : undefined
  }
  const projectKey = (value) => hash(`project:${account}:${location.origin}${value}`)
  if (!path.includes("/project/")) {
    if (flow.kind !== "prepare") return failed("project")
    if (!flow.resume) {
      const budget = access()
      if (!budget.plan) return failed("access")
      if (!budget.remaining) return failed("credits")
    }
    const links = all(document, "a[href]").filter((node) => projectPath(node))
    if (links.length > 256) return failed("ambiguous")
    const keys = await Promise.all(links.map((a) => projectKey(projectPath(a))))
    const matched = flow.project ? links.filter((_, index) => keys[index] === flow.project) : all(document, 'button,[role="button"]').filter((node) =>
      outside(node) && /^(?:\+?\s*(?:new project|create (?:a )?new project|new private project)|โปรเจ็กต์ใหม่|สร้างโปรเจ็กต์ใหม่)$/iu.test(label(node)))
    if (matched.length !== 1) return failed(matched.length > 1 ? "ambiguous" : "project")
    const open = matched[0]
    const pathname = flow.project ? projectPath(open) : undefined
    if (flow.project && (!pathname || await projectKey(pathname) !== flow.project)) return failed("project")
    if (input.phase !== "open") return { state: "opening", account, ...(pathname ? { pathname } : {}) }
    if (!same() || job.opened || !visible(open) || input.projectPath !== pathname || flow.project && pathname !== projectPath(open)) return failed("stale")
    job.opened = true
    if (flow.project) HTMLElement.prototype.click.call(open)
    else if (!click(open)) return failed("project")
    return { state: "preparing" }
  }
  const project = await projectKey(path)
  if (!same()) return failed("stale")
  if (flow.project && project !== flow.project || job.project && job.project !== project) return failed("project")
  const privateProject = () => {
    const nodes = header()
    return nodes.filter((node) => /^(?:private|only you|ส่วนตัว|คุณเท่านั้น)$/iu.test(label(node))).length === 1 &&
      !nodes.some((node) => /^(?:public|shared|anyone with the link|สาธารณะ|แชร์แล้ว)$/iu.test(label(node)))
  }
  if (!privateProject()) return failed("project")
  const itemPath = (node) => {
    const base = `${path}/edit/`
    if (node.origin !== location.origin || node.username || node.password || node.search || node.hash || !node.pathname.startsWith(base)) return undefined
    return /^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$/.test(node.pathname.slice(base.length)) ? node.pathname : undefined
  }
  const itemKey = (value) => hash(`item:${project}:${value}`)
  const tiles = () => all(document, 'article,[role="article"],[role="listitem"],li').flatMap((tile) => {
    if (tile.parentElement?.closest('article,[role="article"],[role="listitem"]') || tile.closest('form,[role="form"],menu,[role="menu"]')) return []
    const links = all(tile, "a[href]").filter(itemPath)
    if (!links.length) return []
    const ids = new Set(links.map(itemPath))
    if (ids.size !== 1) throw new Error("ambiguous")
    return [{ tile, path: itemPath(links[0]), links }]
  })
  const receipts = () => all(document, '[role="status"],[aria-live="polite"],[aria-live="assertive"]').filter(outside)
    .filter((node) => /^(?:generating|generation started|creating video|กำลังสร้าง|เริ่มสร้าง)/iu.test(tidy(node.innerText)))
    .flatMap((node) => all(node, "a[href]").filter((a) => /^(?:view generation|view video|ดูการสร้าง|ดูวิดีโอ)$/iu.test(label(a)) && itemPath(a)).map(itemPath))
  const prior = () => Array.from(new Set([...tiles().map((row) => row.path), ...receipts()])).sort((a, b) => a.localeCompare(b))
  const receipt = () => {
    const matching = one(receipts().filter((id) => !job.prior.includes(id)))
    if (!matching) return undefined
    const rows = tiles().filter((row) => row.path === matching)
    if (rows.length > 1 || rows.length && !rows[0].links.some((a) => tidy(a.innerText) === job.prompt)) return undefined
    return matching
  }
  if (flow.kind === "prepare") {
    if (!flow.project && !job.project && !input.created && !one(all(document, 'h1,[role="heading"][aria-level="1"]').filter((node) => outside(node) && /^YCoding(?: [a-f0-9-]{8,36})?$/u.test(label(node))))) return failed("project")
    if (input.created && !job.project && prior().length) return failed("project")
    job.project = project
    job.resume = !!flow.resume
    if (flow.resume) return { state: "ready", account, project }
  }
  if (!job.project || job.project !== project) return failed("project")
  const find = async (key) => {
    const rows = tiles()
    if (rows.length > 256) return undefined
    const keys = await Promise.all(rows.map((row) => itemKey(row.path)))
    const row = one(rows.filter((_, index) => keys[index] === key))
    if (!row || !same() || !privateProject() || !visible(row.tile)) return undefined
    return one(tiles().filter((value) => value.path === row.path && value.tile === row.tile))
  }
  const statuses = (row) => entries(row.tile).filter((node) => !node.closest('button,a,[role="button"],[role="menu"]'))
  const complete = (row) => statuses(row).some((node) => /^(?:complete|completed|ready|เสร็จสมบูรณ์|เสร็จแล้ว|พร้อม)$/iu.test(label(node))) &&
    !all(row.tile, 'progress,[role="progressbar"]').length
  const waitFor = (read) => new Promise((resolve) => {
    const stopReading = () => {
      observer.disconnect()
      document.removeEventListener("load", check, true)
      document.removeEventListener("loadedmetadata", check, true)
    }
    const finish = (result) => {
      if (job.interrupt !== interrupt) return
      clearTimeout(timer)
      stopReading()
      job.interrupt = undefined
      resolve(result)
    }
    const interrupt = () => finish(undefined)
    const check = () => {
      if (!current()) {
        interrupt()
        return
      }
      const value = read()
      if (!value) return
      stopReading()
      void Promise.resolve(value).then(finish, interrupt)
    }
    const observer = new MutationObserver(check)
    const timer = setTimeout(interrupt, Math.min(3500, Math.max(1, input.deadline - Date.now() - 500)))
    job.interrupt = interrupt
    observer.observe(document.body, { subtree: true, childList: true, characterData: true, attributes: true })
    document.addEventListener("load", check, true)
    document.addEventListener("loadedmetadata", check, true)
    check()
  })
  if (["track", "cancel", "download", "downloadStatus"].includes(flow.kind)) {
    if (job.resume && !job.item) job.item = flow.item
    if (!job.resume && !job.submitted || job.item && flow.item && job.item !== flow.item) return failed("stale")
    if (!job.item) {
      const id = receipt()
      if (!id) return tiles().some((row) => !job.prior.includes(row.path)) ? { state: "uncertain" } : { state: "generating" }
      job.item = await itemKey(id)
    }
    const item = job.item
    const row = await find(item)
    if (!row) return flow.kind === "track" ? { state: "uncertain" } : failed("stale")
    if (!job.resume && !row.links.some((a) => tidy(a.innerText) === job.prompt)) return { state: "uncertain" }
    const status = statuses(row)
    if (flow.kind === "track") {
      if (status.some((node) => /^(?:cancelled|canceled|ยกเลิกแล้ว)$/iu.test(label(node)))) return failed("cancelled")
      if (status.some((node) => /^(?:failed|generation failed|refused|blocked|ไม่สำเร็จ|ถูกบล็อก)$/iu.test(label(node)))) return failed("generation")
      if (complete(row)) {
        const credits = amount(status, /^(?:credits used: |charged: )?([0-9๐-๙,]+)\s*(?:(?:AI )?credits? (?:used|charged)|เครดิต AI ที่ใช้)$/iu)
        return { state: "complete", item, ...(credits === undefined ? {} : { credits }) }
      }
      const meters = all(row.tile, 'progress,[role="progressbar"]')
      if (meters.length > 1) return { state: "uncertain" }
      const meter = meters[0]
      const raw = meter?.getAttribute("value") ?? meter?.getAttribute("aria-valuenow")
      const max = Number(meter?.getAttribute("max") ?? meter?.getAttribute("aria-valuemax") ?? (meter?.tagName === "PROGRESS" ? 1 : 100))
      const progress = raw && max > 0 && Number(raw) >= 0 && Number(raw) <= max ? Math.floor(Number(raw) / max * 100) : undefined
      if (!meter && !status.some((node) => /^(?:queued|pending|generating|processing|กำลังสร้าง|รอดำเนินการ)$/iu.test(label(node)))) return { state: "uncertain" }
      return { state: "generating", item, ...(progress === undefined ? {} : { progress }) }
    }
    const buttons = all(row.tile, 'button,[role="button"]')
    if (flow.kind === "cancel") {
      const cancel = one(buttons.filter((node) => /^(?:cancel generation|cancel video|cancel|ยกเลิกการสร้าง|ยกเลิก)$/iu.test(label(node))))
      if (!cancel || complete(row) || !click(cancel)) return failed("unsupported")
      const confirmed = await waitFor(() => visible(row.tile) && row.links.some((a) => visible(a) && itemPath(a) === row.path) &&
        statuses(row).some((node) => /^(?:cancelled|canceled|ยกเลิกแล้ว)$/iu.test(label(node))))
      return confirmed && same() ? { state: "cancelled" } : failed("unavailable")
    }
    if (!complete(row)) return failed("download")
    if (flow.kind === "downloadStatus") return { state: "checking" }
    const download = one(buttons.filter((node) => /^(?:download|download video|ดาวน์โหลด|ดาวน์โหลดวิดีโอ)$/iu.test(label(node))))
    const menu = download?.getAttribute("aria-controls") && document.getElementById(download.getAttribute("aria-controls"))
    const scope = visible(menu) && menu.matches('[role="menu"],menu') ? menu : row.tile
    const links = all(scope, "a[href]")
    const matches = links.filter((a) => {
      const text = label(a)
      return /^(?:original|ต้นฉบับ)\s*[·()\- ]*MP4[·()\- ]*(?:360p|720p)\)?$|^(?:original|ต้นฉบับ)\s*[·()\- ]*(?:360p|720p)[·()\- ]*MP4\)?$/iu.test(text) &&
        text.toLowerCase().includes(flow.resolution) && !a.closest('[aria-disabled="true"],[aria-busy="true"]') &&
        !/upscale|credits?|ซื้อ|เครดิต|เพิ่มความละเอียด/iu.test(tidy(a.innerText))
    })
    if (matches.length > 1) return failed("ambiguous")
    if (matches.length === 1) return { state: "original", href: matches[0].href }
    if (!download || job.menu === flow.transferID || links.some((a) => a.hasAttribute("download")) || !click(download)) return failed("download")
    job.menu = flow.transferID
    return { state: "selecting" }
  }

  const ready = flow.kind === "prepare" ? flow.settings : job.settings
  if (!ready || job.resume || job.submitted) return failed("stale")
  const budget = access()
  if (!budget.plan) return failed("access")
  const forms = all(document, 'form,[role="form"],[role="region"],[role="group"]').filter((node) => outside(node) &&
    /^(?:standard (?:video )?composer|video composer|เครื่องมือสร้างวิดีโอมาตรฐาน|เครื่องมือสร้างวิดีโอ)$/iu.test(label(node)))
  const composer = one(forms)
  if (!composer) return failed(forms.length ? "ambiguous" : "settings")
  const controls = all(composer, 'button,[role="button"],[role="tab"],[role="radio"],[role="switch"],[role="option"],input[type="checkbox"],input[type="radio"]').filter(outside)
  const selected = (node) => node.checked === true || node.matches('[aria-pressed="true"],[aria-selected="true"],[aria-checked="true"]')
  const match = (rule) => controls.filter((node) => rule.test(label(node)))
  if (match(/^(?:agent|ตัวแทน)$/iu).some(selected) || [composer, ...entries(composer), ...header()].some((node) =>
    /auto[- ]?recharge|paid (?:credits|overage)|pay as you go|buy credits|purchase credits|เติมเงินอัตโนมัติ|ซื้อเครดิต/iu.test(label(node)))) return failed("policy")
  const estimate = amount(entries(composer), /^(?:cost|estimated cost|ค่าใช้จ่าย|ค่าใช้จ่ายโดยประมาณ)\s*:?\s*([0-9๐-๙,]+)\s*(?:(?:AI )?credits?|เครดิต AI)$/iu)
  if (estimate === undefined || budget.remaining === undefined || budget.remaining < estimate || flow.kind !== "prepare" && estimate !== job.estimate) return failed("credits")
  const promptFields = all(composer, 'textarea,input[type="text"],[contenteditable="true"],[contenteditable="plaintext-only"]').filter((node) =>
    /^(?:prompt|video prompt|describe (?:your |a )?video|what do you want to create\??|พรอมต์|อธิบายวิดีโอ|คุณต้องการสร้างอะไร\??)$/iu.test(label(node)))
  const generates = match(/^(?:generate(?: video)?|create video|สร้าง|สร้างวิดีโอ)$/iu)
  if (generates.length > 1 || promptFields.length > 1) return failed("ambiguous")
  const prompt = promptFields[0]
  const generate = generates[0]
  if (!generate || !available(prompt) || prompt.closest("[data-private],[data-sensitive]")) return failed("settings")
  const zones = {
    first: /^(?:add (?:a )?(?:start|first) frame|เพิ่มเฟรมแรก|เพิ่มเฟรมเริ่มต้น)$/iu,
    last: /^(?:add (?:an )?(?:end|last) frame|เพิ่มเฟรมสุดท้าย|เพิ่มเฟรมสิ้นสุด)$/iu,
    reference: /^(?:add (?:an? )?(?:reference(?: image)?|ingredient)(?: \d)?|เพิ่มรูปภาพอ้างอิง|เพิ่มส่วนประกอบ)$/iu,
    source: /^(?:add (?:a )?(?:source )?(?:video|clip)|upload (?:a )?video|เพิ่มวิดีโอ|เพิ่มคลิป)$/iu,
  }
  const zone = (role) => one(all(composer, 'button,[role="button"],[role="group"],[aria-label]').filter((node) => zones[role].test(label(node))))
  const labels = {
    generate: /^(?:text to video|text-to-video|ข้อความเป็นวิดีโอ)$/iu,
    animate: /^(?:frames to video|frames-to-video|animate|เฟรมเป็นวิดีโอ)$/iu,
    reference: /^(?:ingredients to video|ingredients-to-video|references|ส่วนประกอบเป็นวิดีโอ)$/iu,
    edit: /^(?:edit(?: video)?|แก้ไขวิดีโอ|แก้ไข)$/iu,
    extend: /^(?:extend(?: video)?|ขยายวิดีโอ|ต่อวิดีโอ|ขยาย)$/iu,
  }
  const model = ready.model === "omni_flash_1_2" ? /^(?:Gemini )?Omni Flash 1\.2$/iu : /^Veo 3\.1 Lite$/iu
  const choices = [
    [/^(?:video|image|วิดีโอ|รูปภาพ)$/iu, (name) => /^(?:video|วิดีโอ)$/iu.test(name)],
    [/^(?:Gemini )?(?:Omni|Veo)\b/iu, (name) => model.test(name)],
    [/^(?:\d+:\d+|(?:portrait|landscape) \d+:\d+)$/iu, (name) => name.endsWith(ready.aspectRatio)],
    [/^\d{3,4}p$/iu, (name) => name.toLowerCase() === ready.resolution],
    [/^\+?\d+\s*(?:s|seconds?|วินาที)$/iu, (name) => Number.parseInt(name, 10) === ready.duration],
    [/^(?:\d+ (?:outputs?|videos?|ผลลัพธ์)|x\d+|\d+x)$/iu, (name) => /^(?:1 |x1$|1x$)/iu.test(name)],
  ]
  const modes = controls.filter((node) => Object.values(labels).some((rule) => rule.test(label(node))))
  if (modes.length || ["edit", "extend"].includes(ready.operation)) choices.splice(1, 0, [undefined, (name) => labels[ready.operation].test(name)])
  const changes = []
  const active = [composer, prompt, generate]
  for (const [rule, accepts] of choices) {
    const group = rule ? match(rule) : modes
    const chosen = group.filter(selected)
    const expected = group.filter((node) => accepts(label(node)))
    if (chosen.length > 1 || expected.length > 1) return failed("ambiguous")
    if (chosen.length !== 1 || expected.length !== 1) return failed("settings")
    active.push(chosen[0])
    if (chosen[0] !== expected[0]) changes.push(expected[0])
  }
  const audioControls = match(/^(?:audio|generate audio|sound|เสียง|สร้างเสียง)$/iu)
  const audio = one(audioControls)
  if (!audio || !audio.matches('input[type="checkbox"],[aria-checked="true"],[aria-checked="false"],[aria-pressed="true"],[aria-pressed="false"]')) return failed(audioControls.length > 1 ? "ambiguous" : "settings")
  active.push(audio)
  if (ready.audio !== undefined && selected(audio) !== ready.audio) changes.push(audio)
  if (changes.length) {
    const button = changes[0]
    const action = label(button)
    if (flow.kind !== "prepare" || job.changes.has(action) || !same() || !click(button)) return failed("settings")
    job.changes.add(action)
    return { state: "preparing" }
  }
  const thumbnails = () => all(composer, "img,video").filter((node) => !node.closest('button[aria-label="Google Account"]') &&
    !!(node.currentSrc || node.getAttribute("src") || node.getAttribute("poster")))
  const source = (node) => node.currentSrc || node.getAttribute("src") || node.getAttribute("poster")
  const previewMatches = () => {
    const live = thumbnails()
    return job.previews.length === live.length && job.previews.every((entry, i) => live[i] === entry.node && entry.src === source(live[i]) &&
      entry.zone.contains(entry.node) && visible(entry.zone) && entry.label === label(entry.zone))
  }
  if (!previewMatches()) return failed("preview")
  const settings = { ...ready, audio: selected(audio) }
  const text = () => prompt.isContentEditable ? prompt.innerText : prompt.value
  if (flow.kind === "prepare") {
    if (text()?.trim()) return failed("stale")
    if (ready.operation === "animate" && !zone("first") || ready.operation === "reference" && !zone("reference")) return failed("settings")
    job.settings = settings
    job.estimate = estimate
    return { state: "ready", account, project, settings, estimate, remaining: budget.remaining, subscription: true, paid: false }
  }
  const preview = async (file, target) => {
    const next = await waitFor(() => {
      const live = thumbnails()
      const node = live[file.index]
      if (!node || live.length !== file.index + 1 || !target.contains(node) || !visible(target)) return undefined
      const src = source(node)
      if (node.tagName === "VIDEO") return file.role === "source" && node.videoWidth && node.videoHeight ? { node, src } : undefined
      if (!node.complete || !node.naturalWidth || !node.naturalHeight) return undefined
      return createImageBitmap(node, { resizeWidth: 1, resizeHeight: 1 }).then((bitmap) => {
        bitmap.close()
        return { node, src }
      })
    })
    if (!next || !same() || !visible(next.node) || source(next.node) !== next.src || file.index !== job.previews.length) return false
    job.previews.push({ zone: target, label: label(target), ...next, role: file.role, digest: file.digest, item: file.item })
    return previewMatches()
  }
  if (flow.kind === "select") {
    const row = await find(flow.item)
    const slot = zone("source")
    if (!row || !slot || !complete(row)) return failed("preview")
    const use = one(all(row.tile, 'button,[role="button"]').filter((node) => /^(?:use as source|use this clip|ใช้เป็นวิดีโอต้นฉบับ)$/iu.test(label(node))))
    if (!use || !same() || !click(use) || !await preview(flow, slot)) return failed("preview")
    return { state: "selected", index: flow.index, item: flow.item }
  }
  if (flow.kind === "uploadStart") {
    const slot = zone(flow.role)
    if (!slot || !available(slot) || slot.matches("input,label") || slot.closest("label")) return pause("file_chooser")
    if (upload || flow.index !== job.previews.length || text()?.trim()) return failed("stale")
    const state = { ...flow, slot, offset: 0, buffer: new Uint8Array(flow.bytes) }
    state.clear = () => {
      clearTimeout(state.timer)
      state.buffer = undefined
      if (job.upload === state) job.upload = undefined
    }
    state.renew = () => {
      clearTimeout(state.timer)
      state.timer = setTimeout(() => state.clear(), 30_000)
    }
    job.upload = state
    state.renew()
    return { state: "uploading", offset: 0 }
  }
  if (flow.kind === "uploadEnd") {
    if (!upload?.sealed || upload.transferID !== flow.transferID || upload.slot !== zone(upload.role) || !available(upload.slot) || !same()) return failed("transfer")
    const extension = { "image/png": "png", "image/jpeg": "jpg", "image/webp": "webp", "video/mp4": "mp4" }[upload.mime]
    const files = new DataTransfer()
    files.items.add(new File([upload.buffer], `input-${upload.index + 1}.${extension}`, { type: upload.mime }))
    upload.clear()
    const event = (type) => new DragEvent(type, { dataTransfer: files, bubbles: true, cancelable: true, composed: true })
    if (upload.slot.dispatchEvent(event("dragover"))) return pause("file_chooser")
    if (!same() || upload.slot !== zone(upload.role) || !available(upload.slot) || !previewMatches()) return failed("stale")
    upload.slot.dispatchEvent(event("drop"))
    if (!await preview(upload, upload.slot)) return failed("preview")
    return { state: "uploaded", index: upload.index, digest: upload.digest }
  }
  const selectedInputs = job.previews.map((entry, index) => ({ index, role: entry.role, ...(entry.item ? { item: entry.item } : { digest: entry.digest }) }))
  if (flow.kind === "stage") {
    if (job.staged || text()?.trim() || !same() || estimate !== flow.estimate || selectedInputs.length !== flow.inputs.length ||
      selectedInputs.some((entry, i) => Object.keys(entry).some((key) => entry[key] !== flow.inputs[i][key]))) return failed("stale")
    if (prompt.isContentEditable) prompt.textContent = flow.prompt
    else {
      const field = prompt instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype
      if (!Reflect.set(field, "value", flow.prompt, prompt)) return failed("settings")
    }
    prompt.dispatchEvent(new InputEvent("input", { bubbles: true, composed: true, inputType: "insertReplacementText" }))
    if (!same() || text() !== flow.prompt || !available(generate) || !previewMatches()) return failed("stale")
    const before = prior()
    const proof = await hash(JSON.stringify([crypto.randomUUID(), flow.jobID, account, project, settings, estimate, flow.prompt, selectedInputs, before]))
    if (!same() || !active.every(visible) || text() !== flow.prompt || !previewMatches()) return failed("stale")
    job.staged = { proof, prompt: flow.prompt, before, active }
    return { state: "staged", proof }
  }
  const staged = job.staged
  job.staged = undefined
  if (flow.kind !== "submit" || !staged || flow.proof !== staged.proof || staged.prompt !== text() ||
    staged.active.length !== active.length || active.some((node, i) => node !== staged.active[i]) ||
    JSON.stringify(staged.before) !== JSON.stringify(prior()) || !same()) return failed("stale")
  job.submitted = true
  job.prompt = tidy(staged.prompt)
  job.prior = staged.before
  if (!click(generate, true)) return failed("stale")
  const id = receipt()
  if (id) job.item = await itemKey(id)
  return { state: "submitted", ...(job.item ? { item: job.item } : {}) }
}
