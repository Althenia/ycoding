export const MARK = `<svg xmlns="http://www.w3.org/2000/svg" width="256" height="256" viewBox="0 0 256 256"><rect width="256" height="256" rx="48" fill="#24282F"/><path fill="#67D7A4" d="M40 40h32v64H40zm144 0h32v64h-32zM40 112h64v64H72v-32H40zm112 0h64v32h-32v32h-32zm-40 72h32v32h-32z"/></svg>`

export function pageOperation(input) {
  const storeKey = "__ycodingInteraction"
  if (input.origin !== location.origin || input.pathname !== location.pathname) return { refusal: "target_lost" }
  const control = globalThis[storeKey]
  if (input.operation === "markCheck") {
    const image = new Image()
    image.src = input.icon
    return image.decode().then(() => ({ available: image.naturalWidth > 0 }), () => ({ available: false }))
  }
  if (input.operation === "mark") {
    if (!document.head || control) return { refusal: "permission" }
    const link = document.createElement("link")
    link.rel = "icon"
    link.href = input.icon
    const store = { link, deadline: Date.now() + 8000, refs: new Map(), timer: 0, originals: new Set() }
    const hideIcons = () => {
      for (const icon of document.head.querySelectorAll('link[rel~="icon" i]')) {
        if (icon === store.link) continue
        if (store.originals.size >= 32) return false
        const value = icon.getAttribute("rel")
        icon.setAttribute("rel", "ycoding-held-icon")
        store.originals.add({ icon, value })
      }
      if (!store.link.isConnected) document.head.append(store.link)
      return true
    }
    const clear = () => {
      clearInterval(store.timer)
      const held = [...store.originals].filter(({ icon }) => icon.isConnected && icon.getAttribute("rel") === "ycoding-held-icon")
      const live = [...document.querySelectorAll('link[rel~="icon" i]')].some((icon) => icon !== store.link)
      if (store.link.isConnected && !held.length && !live) store.link.href = `${location.origin}/favicon.ico`
      store.link.remove()
      for (const { icon, value } of held) icon.setAttribute("rel", value)
      delete globalThis[storeKey]
    }
    globalThis[storeKey] = store
    store.clear = clear
    store.hideIcons = hideIcons
    if (!hideIcons()) {
      clear()
      return { refusal: "permission" }
    }
    store.timer = setInterval(() => { if (Date.now() >= store.deadline) clear() }, 1000)
    return { marked: link.isConnected && link.getAttribute("href") === input.icon }
  }
  if (input.operation === "clear") {
    control?.preview?.observer.disconnect()
    control?.overlay?.remove()
    control?.unwatch?.()
    control?.clear()
    return { cleared: true }
  }
  if (window.frames.length > 0 || document.querySelector("iframe,frame,fencedframe")) return { refusal: "target_lost" }
  if (input.operation === "scope") return { verified: true }
  if (input.operation === "verify") {
    if (!control || !control.link.isConnected || control.link.href !== input.icon || !control.hideIcons())
      return { refusal: "permission" }
    control.deadline = Date.now() + 8000
    return { marked: true }
  }
  if (!input.isolated && !control?.link.isConnected) return { refusal: "permission" }
  const state = control ?? (globalThis[storeKey] ??= { refs: new Map() })
  const randomID = () => {
    const bytes = crypto.getRandomValues(new Uint8Array(16))
    bytes[6] = (bytes[6] & 15) | 64
    bytes[8] = (bytes[8] & 63) | 128
    const hex = Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("")
    return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`
  }
  const selector = "button,a[href],input,textarea,select,summary,[role],[contenteditable]"
  const captcha = /captcha|turnstile|human[ _-]*(?:check|verification)|verify[ _-]*(?:you are|human)|challenge-platform/iu
  const sensitive = /pass(?:word|code|phrase)|one[ _-]*time|verification[ _-]*code|security[ _-]*code|card[ _-]*(?:number|no)|cvv|cvc|secret|\botp\b|\bpin\b/iu
  const attributes = (element) => ["id", "name", "title", "aria-label", "placeholder", "src", "autocomplete", "class"]
    .map((key) => element.getAttribute(key) ?? "").join(" ")
  const watched = [...document.querySelectorAll("iframe,frame,form,input,textarea,[contenteditable],[id],[class]")].slice(0, 4097)
  const hasCaptcha = watched.length > 4096 || watched.some((element) => captcha.test(attributes(element)))
  const editable = (element) => element.matches("textarea,input,[contenteditable]")
  const protectedField = (element) => {
    if (!element || !editable(element)) return false
    const autocomplete = (element.getAttribute("autocomplete") ?? "").toLowerCase().split(/\s+/)
    return element.matches('input[type="password" i],input[type="file" i],input[type="hidden" i]') ||
      autocomplete.some((part) => part.startsWith("cc-") || ["current-password", "new-password", "one-time-code"].includes(part)) ||
      sensitive.test(`${attributes(element)} ${Array.from(element.labels ?? [], (label) => label.textContent).join(" ")}`)
  }
  const isVisible = (element) => {
    if (!element.isConnected || element.ownerDocument !== document || element.closest("[inert],[hidden],[aria-hidden=true]")) return false
    const bounds = element.getBoundingClientRect()
    return bounds.width > 0 && bounds.height > 0 && element.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true })
  }
  const label = (element) => String(element.getAttribute("aria-label") || Array.from(element.labels ?? [], (item) => item.textContent).join(" ") ||
    element.getAttribute("title") || (editable(element) ? element.getAttribute("placeholder") : element.textContent) || "")
    .replace(/[\u0000-\u001f\u007f]/gu, " ").trim().slice(0, 256)
  const roleOf = (element) => (element.getAttribute("role") || (editable(element) ? "textbox" : element.tagName.toLowerCase()))
    .replace(/[\u0000-\u001f\u007f]/gu, " ").slice(0, 256)
  const identityOf = (element) => ({
    name: label(element),
    role: roleOf(element),
    id: element.getAttribute("id") || "",
    testId: element.getAttribute("data-testid") || "",
    attrName: element.getAttribute("name") || "",
  })
  const matchesIdentity = (candidate, snap) =>
    (label(candidate) === snap.name && roleOf(candidate) === snap.role) ||
    (snap.id !== "" && candidate.getAttribute("id") === snap.id) ||
    (snap.testId !== "" && candidate.getAttribute("data-testid") === snap.testId) ||
    (snap.attrName !== "" && candidate.getAttribute("name") === snap.attrName && roleOf(candidate) === snap.role)
  const twins = (element, snap = identityOf(element)) => {
    const candidates = [...document.querySelectorAll(selector)]
    if (candidates.length > 4096) return undefined
    return new Set(candidates.filter((candidate) => candidate !== element && matchesIdentity(candidate, snap)))
  }
  const settle = (verification) => {
    const element = verification.element
    const wanted = verification.expect
    if (element.ownerDocument !== document || location.href !== verification.href) return "unverified"
    if (wanted.absent) {
      const after = twins(element, verification.snap)
      if (element.isConnected || !verification.twins || !after) return "unverified"
      return [...after].some((candidate) => !verification.twins.has(candidate)) ? "unverified" : "verified"
    }
    if (!isVisible(element) || protectedField(element)) return "unverified"
    if (wanted.label !== undefined && label(element) !== wanted.label) return "unverified"
    if (wanted.role !== undefined && roleOf(element) !== wanted.role) return "unverified"
    if (wanted.value !== undefined && String(element.value ?? element.textContent ?? "") !== wanted.value) return "unverified"
    return "verified"
  }
  const repeatedActivation = (element) => element.closest("[disabled],[aria-disabled=true]") || protectedField(element) ||
    captcha.test(attributes(element))
  if (input.operation === "sensitiveBoxes") {
    const boxes = []
    const personal = /^(?:email|username|tel(?:-.+)?|street-address|address-line\d|address-level\d|postal-code|bday(?:-.+)?|cc-.+|.+-password|one-time-code)$/u
    const patterns = input.patterns.map(({ source, flags }) => new RegExp(source, flags.includes("g") ? flags : `${flags}g`))
    const matches = (text) => patterns.some((pattern) => {
      pattern.lastIndex = 0
      return pattern.test(text)
    })
    const add = (rect) => {
      if (rect.width <= 0 || rect.height <= 0 || rect.bottom <= 0 || rect.right <= 0 || rect.top >= innerHeight || rect.left >= innerWidth) return
      boxes.push([Math.floor(rect.left) - 2, Math.floor(rect.top) - 2, Math.ceil(rect.width) + 4, Math.ceil(rect.height) + 4])
    }
    const roots = [document]
    for (let index = 0; index < roots.length; index++) {
      if (roots.length > 64) return { refusal: "sensitive" }
      for (const element of roots[index].querySelectorAll("*")) if (element.shadowRoot) roots.push(element.shadowRoot)
    }
    let visited = 0
    for (const root of roots) {
      for (const element of root.querySelectorAll("input,textarea,select,[contenteditable],[data-sensitive],[data-private]")) {
        if (++visited > 4096) return { refusal: "sensitive" }
        const tokens = (element.getAttribute("autocomplete") ?? "").toLowerCase().split(/\s+/)
        if (element.matches('[data-sensitive],[data-private],input[type="email" i],input[type="tel" i]') || protectedField(element) ||
          tokens.some((token) => personal.test(token)) || matches(String(element.value ?? ""))) add(element.getBoundingClientRect())
      }
      const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT)
      for (let node = walker.nextNode(); node; node = walker.nextNode()) {
        if (++visited > 16384) return { refusal: "sensitive" }
        for (const pattern of patterns) {
          for (const match of node.data.matchAll(pattern)) {
            const range = document.createRange()
            range.setStart(node, match.index)
            range.setEnd(node, match.index + match[0].length)
            for (const rect of range.getClientRects()) add(rect)
          }
        }
      }
    }
    if (boxes.length > 1024) return { refusal: "sensitive" }
    return { boxes, width: innerWidth, height: innerHeight, title: document.title }
  }
  const anchorSettled = (check) => {
    const known = state.anchors?.get(check.anchor)
    if (!known || protectedField(known.element)) return false
    if (check.absent === true) {
      if (known.element.isConnected) return false
      const after = twins(known.element, known.snap)
      return !!known.twins && !!after && ![...after].some((candidate) => !known.twins.has(candidate))
    }
    return known.element.isConnected && typeof check.value === "string" &&
      typeof known.element.value === "string" && known.element.value === check.value
  }
  if (input.operation === "observe") {
    const verified = input.check ? anchorSettled(input.check) : undefined
    state.refs.clear()
    const verification = state.verification
    state.verification = undefined
    const settled = (observation) => verification
      ? { ...observation, postcondition: { callID: verification.callID, outcome: settle(verification) } }
      : observation
    state.anchors = new Map()
    const marks = (state.marks ??= new WeakMap())
    const elements = []
    if (hasCaptcha) return settled({ elements })
    const maxObservationBytes = 240 * 1024
    const encoder = new TextEncoder()
    let encodedBytes = encoder.encode('{"elements":[]}').byteLength
    for (const element of [...document.querySelectorAll(selector)].slice(0, 4096)) {
      if (elements.length === 200) break
      if (!isVisible(element) || repeatedActivation(element)) continue
      const name = label(element)
      if (!name || sensitive.test(name) || captcha.test(name)) continue
      const id = randomID()
      const role = roleOf(element)
      const anchor = protectedField(element) ? undefined : marks.get(element) ?? randomID()
      const row = { id, ...(anchor ? { anchor } : {}), role, label: name, editable: editable(element) }
      encodedBytes += encoder.encode(JSON.stringify(row)).byteLength + Number(elements.length > 0)
      if (encodedBytes > maxObservationBytes) break
      state.refs.set(id, { element, name, role })
      if (anchor) {
        marks.set(element, anchor)
        const snap = identityOf(element)
        state.anchors.set(anchor, { element, name, role, snap, twins: twins(element, snap) })
      }
      elements.push(row)
    }
    return settled(verified === undefined ? { elements } : { elements, check: { verified } })
  }
  if (input.operation === "watch") {
    const notify = globalThis[input.binding]
    if (!control || typeof notify !== "function") return { refusal: "permission" }
    control.unwatch?.()
    const types = ["pointerdown", "pointermove", "wheel", "keydown", "touchstart"]
    const seen = { at: 0, x: undefined, y: undefined }
    const listener = (event) => {
      if (!event.isTrusted) return
      if (event.type === "keydown" && event.key === "Escape") {
        notify("escape")
        return
      }
      if (event.type === "pointermove") {
        const still = seen.x === undefined || Math.abs(event.screenX - seen.x) + Math.abs(event.screenY - seen.y) < 3
        seen.x = event.screenX
        seen.y = event.screenY
        if (still) return
      }
      if (event.timeStamp - seen.at < 200) return
      seen.at = event.timeStamp
      notify("input")
    }
    for (const type of types) window.addEventListener(type, listener, { capture: true, passive: true })
    control.unwatch = () => {
      for (const type of types) window.removeEventListener(type, listener, { capture: true })
      control.unwatch = undefined
    }
    return { watching: true }
  }
  if (input.operation === "present") {
    if (input.kind === undefined || input.kind === "clear") {
      if (input.id === undefined) state.overlay?.remove()
      else state.overlay?.layers.get(input.id)?.remove()
      return { cleared: true }
    }
    const ref = input.elementID === undefined ? undefined : state.refs.get(input.elementID)
    const element = ref?.element
    if (input.elementID !== undefined && (!element || !isVisible(element) || label(element) !== ref.name)) return { refusal: "stale" }
    const ink = "#ffdf8e"
    const layerID = input.id ?? ""
    state.overlay?.layers.get(layerID)?.remove()
    if (state.overlay?.layers.size >= 8) state.overlay.layers.values().next().value.remove()
    if (!state.overlay) {
      const host = document.createElement("ycoding-overlay")
      host.style.cssText = "all:initial;position:fixed;inset:0;pointer-events:none;z-index:2147483647"
      const root = host.attachShadow({ mode: "closed" })
      const style = document.createElement("style")
      style.textContent = "svg{position:fixed;inset:0;width:100%;height:100%;overflow:visible;pointer-events:none}" +
        "g.layer{filter:drop-shadow(0 1px 2px #1d071c99)}path,rect,circle{stroke:" + ink + ";stroke-width:3.3;stroke-linecap:round;stroke-linejoin:round;fill:none}" +
        "path.trace{stroke-dasharray:1;stroke-dashoffset:1;animation:trace var(--speed) var(--delay) cubic-bezier(.22,.62,.4,1) forwards}" +
        "text{fill:" + ink + ";font:700 25px Noteworthy,'Bradley Hand','Segoe Print',cursive;animation:arrive .28s .84s both}" +
        ".still path.trace{animation:none;stroke-dashoffset:0}.still text{animation:none}" +
        "@keyframes trace{to{stroke-dashoffset:0}}@keyframes arrive{from{opacity:0;transform:translateY(7px)}to{opacity:1;transform:none}}" +
        "@media (prefers-reduced-motion:reduce){path.trace{animation:none;stroke-dashoffset:0}text{animation:none}}"
      const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg")
      root.append(style, svg)
      const overlay = { host, svg, layers: new Map() }
      const place = () => { for (const layer of [...overlay.layers.values()]) layer.place() }
      overlay.remove = () => {
        window.removeEventListener("scroll", place, { capture: true })
        window.removeEventListener("resize", place)
        for (const layer of [...overlay.layers.values()]) layer.remove()
        host.remove()
        if (state.overlay === overlay) state.overlay = undefined
      }
      window.addEventListener("scroll", place, { capture: true, passive: true })
      window.addEventListener("resize", place, { passive: true })
      document.documentElement.append(host)
      state.overlay = overlay
    }
    const overlay = state.overlay
    const svgNS = "http://www.w3.org/2000/svg"
    const node = (tag, attributes, parent) => {
      const created = document.createElementNS(svgNS, tag)
      for (const [name, value] of Object.entries(attributes)) created.setAttribute(name, String(value))
      parent.append(created)
      return created
    }
    const flat = (points) => "M" + points.map((point) => point.x.toFixed(1) + " " + point.y.toFixed(1)).join("L")
    const smooth = (points) => {
      if (points.length < 3) return points
      const samples = points.length > 64 ? 2 : 8
      const out = []
      for (let index = 0; index < points.length - 1; index++) {
        const [p0, p1, p2, p3] = [points[Math.max(index - 1, 0)], points[index], points[index + 1], points[Math.min(index + 2, points.length - 1)]]
        for (let step = 0; step < samples; step++) {
          const t = step / samples
          const axis = (key) => 0.5 * (2 * p1[key] + (p2[key] - p0[key]) * t + (2 * p0[key] - 5 * p1[key] + 4 * p2[key] - p3[key]) * t * t +
            (3 * p1[key] - p0[key] - 3 * p2[key] + p3[key]) * t * t * t)
          out.push({ x: axis("x"), y: axis("y") })
        }
      }
      return [...out, points.at(-1)]
    }
    const curve = (from, controls, to, steps = 16) => Array.from({ length: steps }, (_, index) => {
      const t = (index + 1) / steps
      const u = 1 - t
      const all = [from, ...controls, to]
      const weight = controls.length === 1 ? [u * u, 2 * u * t, t * t] : [u * u * u, 3 * u * u * t, 3 * u * t * t, t * t * t]
      return { x: all.reduce((sum, point, at) => sum + point.x * weight[at], 0), y: all.reduce((sum, point, at) => sum + point.y * weight[at], 0) }
    })
    const ringPoints = (rect) => {
      const a = rect.width / 2 + 13
      const b = rect.height / 2 + 11
      const at = (dx, dy) => ({ x: rect.left + rect.width / 2 + dx, y: rect.top + rect.height / 2 + dy })
      const mirror = (control, joint) => ({ x: 2 * joint.x - control.x, y: 2 * joint.y - control.y })
      const start = at(-a * 0.56, -b + 2)
      const first = [at(-a * 0.04, -b - 5), at(a * 0.89, -b - 3), at(a, -3)]
      const second = [mirror(first[1], first[2]), at(a * 0.43, b + 4), at(-a * 0.16, b)]
      const third = [at(-a * 0.75, b - 1), at(-a - 4, b * 0.57), at(-a, -2)]
      const fourth = [mirror(third[1], third[2]), at(-a * 0.41, -b - 5), at(a * 0.34, -b + 1)]
      return [start, ...curve(start, first.slice(0, 2), first[2]), ...curve(first[2], second.slice(0, 2), second[2]),
        ...curve(second[2], third.slice(0, 2), third[2]), ...curve(third[2], fourth.slice(0, 2), fourth[2])]
    }
    const arrowPoints = (tail, tip) => {
      const span = Math.hypot(tip.x - tail.x, tip.y - tail.y) || 1
      const u = { x: (tip.x - tail.x) / span, y: (tip.y - tail.y) / span }
      const at = (along, across) => ({ x: tip.x + u.x * along - u.y * across, y: tip.y + u.y * along + u.x * across })
      const start = at(-span, 8)
      const barb = at(-13, -10)
      return { shaft: [start, ...curve(start, [at(-span * 0.49, -9)], tip, 12)], head: [barb, ...curve(barb, [at(-6, -3)], at(1, 0), 6), at(-13, 8)] }
    }
    const layer = { id: layerID, first: true }
    layer.g = node("g", { class: "layer" }, overlay.svg)
    const build = () => {
      layer.g.replaceChildren()
      layer.g.classList.toggle("still", !layer.first)
      const width = innerWidth
      const height = innerHeight
      const points = input.points?.map((point) => ({ x: point.x * width, y: point.y * height }))
      let rect
      if (points) {
        const xs = points.map((point) => point.x)
        const ys = points.map((point) => point.y)
        const w = Math.max(Math.max(...xs) - Math.min(...xs), 8)
        const h = Math.max(Math.max(...ys) - Math.min(...ys), 8)
        rect = { left: (Math.min(...xs) + Math.max(...xs)) / 2 - w / 2, top: (Math.min(...ys) + Math.max(...ys)) / 2 - h / 2, width: w, height: h }
      } else {
        const bounds = element.getBoundingClientRect()
        rect = { left: bounds.left, top: bounds.top, width: bounds.width, height: bounds.height }
      }
      const stroke = (list, delay, speed) => node("path", { class: "trace", d: flat(list), pathLength: 1, style: "--delay:" + delay + "s;--speed:" + speed + "s" }, layer.g)
      const cx = rect.left + rect.width / 2
      const cy = rect.top + rect.height / 2
      const guide = (halo, caption) => {
        const textWidth = caption.length * 13 + 8
        const box = (x, y) => ({ x, y, right: x + textWidth, bottom: y + 32 })
        const right = box(halo.right + 44, Math.max(cy - 52, 0))
        const left = box(halo.left - 44 - textWidth, Math.max(cy - 52, 0))
        const above = box(Math.min(Math.max(cx - textWidth / 2, 0), width - textWidth), halo.top - 72)
        const below = box(above.x, Math.min(halo.bottom + 40, height - 32))
        let place = { at: right, tail: { x: right.x + Math.min(63, textWidth / 2), y: right.bottom + 4 }, tip: { x: halo.right + 8, y: cy } }
        if (right.right > width) place = { at: left, tail: { x: left.right - Math.min(63, textWidth / 2), y: left.bottom + 4 }, tip: { x: halo.left - 8, y: cy } }
        if (right.right > width && left.x < 0) place = { at: above, tail: { x: above.x + textWidth / 2, y: above.bottom + 4 }, tip: { x: cx, y: halo.top - 6 } }
        if (right.right > width && left.x < 0 && above.y < 0) place = { at: below, tail: { x: below.x + textWidth / 2, y: below.y - 4 }, tip: { x: cx, y: Math.min(halo.bottom + 6, below.y - 4) } }
        const shape = arrowPoints(place.tail, place.tip)
        stroke(shape.shaft, 0.51, 0.47)
        stroke(shape.head, 0.98, 0.15)
        const text = node("text", { x: place.at.x, y: place.at.y + 24, transform: "rotate(-6 " + place.at.x + " " + (place.at.y + 16) + ")" }, layer.g)
        text.textContent = caption
      }
      const caption = input.label || undefined
      const ring = { left: rect.left - 13, top: rect.top - 11, right: rect.left + rect.width + 13, bottom: rect.top + rect.height + 11 }
      const frame = { left: rect.left - 4, top: rect.top - 4, right: rect.left + rect.width + 4, bottom: rect.top + rect.height + 4 }
      if (input.kind === "pointer") {
        node("circle", { cx, cy, r: 9, style: "fill:" + ink + "59" }, layer.g)
      } else if (input.kind === "spotlight") {
        const hole = { x: rect.left - 6, y: rect.top - 6, w: rect.width + 12, h: rect.height + 12 }
        node("path", { d: "M0 0H" + width + "V" + height + "H0Z M" + hole.x + " " + hole.y + "h" + hole.w + "v" + hole.h + "h" + -hole.w + "Z", "fill-rule": "evenodd",
          style: "fill:rgba(36,40,47,.28);stroke:none" }, layer.g)
        node("rect", { x: hole.x, y: hole.y, width: hole.w, height: hole.h, rx: 6 }, layer.g)
      } else if (input.kind === "rectangle") {
        const inset = points ? 0 : 4
        node("rect", { x: rect.left - inset, y: rect.top - inset, width: rect.width + 2 * inset, height: rect.height + 2 * inset, rx: 6 }, layer.g)
      } else if (input.kind === "label") {
        if (points) {
          const text = node("text", { x: points[0].x, y: points[0].y + 8, transform: "rotate(-6 " + points[0].x + " " + points[0].y + ")" }, layer.g)
          text.textContent = caption ?? ""
        } else if (caption) guide(frame, caption)
      } else if (input.kind === "arrow") {
        const shape = points ? arrowPoints(points[0], points.at(-1)) : arrowPoints({ x: rect.left - 66, y: cy - 40 }, { x: rect.left - 2, y: cy })
        stroke(shape.shaft, 0, 0.47)
        stroke(shape.head, 0.4, 0.15)
      } else if (input.kind === "freehand" && points) {
        stroke(smooth(points), 0, 0.7)
      } else if (input.kind === "freehand" || input.kind === "circle") {
        stroke(ringPoints(rect), 0, 0.7)
        if (caption && input.kind === "circle") guide(ring, caption)
      } else if (input.kind === "underline") {
        const y = rect.top + rect.height + 7
        const wobble = [0, 2.5, -1, 2, 0]
        stroke(smooth(points ?? wobble.map((offset, index) => ({ x: rect.left - 4 + (rect.width + 8) * index / 4, y: y + offset }))), 0, 0.5)
        if (caption) guide({ left: rect.left - 4, top: rect.top, right: rect.left + rect.width + 4, bottom: rect.top + rect.height + 16 }, caption)
      }
      layer.first = false
    }
    layer.place = () => {
      if (element && !element.isConnected) layer.remove()
      else build()
    }
    layer.resized = element ? new ResizeObserver(layer.place) : undefined
    layer.remove = () => {
      layer.resized?.disconnect()
      clearTimeout(layer.timer)
      layer.g.remove()
      if (overlay.layers.get(layerID) === layer) overlay.layers.delete(layerID)
      if (overlay.layers.size === 0) overlay.remove()
    }
    if (input.expiresMs !== undefined) layer.timer = setTimeout(layer.remove, input.expiresMs)
    layer.resized?.observe(element)
    overlay.layers.set(layerID, layer)
    build()
    return { shown: true }
  }
  if (input.operation === "preview") {
    const text = document.body?.innerText
    const privateText = /https?:\/\/|[A-Z0-9._%+-]+@[A-Z0-9.-]+\.[A-Z]{2,}|(?:\d[ -]?){8,}|medical record|patient |social security|passport|account number|bank statement|api[ _-]*key|access[ _-]*token|authorization/iu
    const safe = !hasCaptcha && document.designMode === "off" && typeof text === "string" && text.length <= 8192 &&
      !privateText.test(text) && !sensitive.test(text) && !document.querySelector(
        'input,textarea,select,[contenteditable],[role~="textbox" i],[role~="searchbox" i],[role~="combobox" i],iframe,frame,fencedframe,portal,object,embed,canvas,video,img,svg',
      )
    if (input.ticket) {
      const preview = state.preview
      if (!preview || preview.ticket !== input.ticket) return { refusal: "stale" }
      const unchanged = !preview.changed && preview.observer.takeRecords().length === 0 && Date.now() < preview.expiresAt
      if (input.keep && safe && unchanged) return { safe: true }
      preview.observer.disconnect()
      clearTimeout(preview.timer)
      state.preview = undefined
      return { safe: safe && unchanged }
    }
    if (!safe) return { refusal: "sensitive" }
    state.preview?.observer.disconnect()
    clearTimeout(state.preview?.timer)
    const preview = { ticket: randomID(), changed: false, expiresAt: Date.now() + 2000 }
    preview.observer = new MutationObserver(() => { preview.changed = true })
    preview.observer.observe(document, { subtree: true, childList: true, attributes: true, characterData: true })
    preview.timer = setTimeout(() => {
      preview.observer.disconnect()
      if (state.preview === preview) state.preview = undefined
    }, 2000)
    state.preview = preview
    return { safe: true, ticket: preview.ticket }
  }
  state.verification = undefined
  if (hasCaptcha) return { refusal: "captcha" }
  state.overlay?.remove()
  if (input.operation === "scroll") {
    window.scrollBy({ top: input.deltaY, behavior: "instant" })
    state.refs.clear()
    return { applied: true }
  }
  const ref = state.refs.get(input.elementID)
  const element = ref?.element
  if (!element || !isVisible(element) || label(element) !== ref.name) return { refusal: "stale" }
  if (protectedField(element)) return { refusal: "sensitive" }
  if (repeatedActivation(element)) return { refusal: "policy" }
  const armSnap = input.verify ? identityOf(element) : undefined
  const arm = input.verify && { callID: input.verify.callID, expect: input.verify, element, href: location.href, snap: armSnap, twins: twins(element, armSnap) }
  if (input.operation === "click") {
    const link = element.closest("a[href]")
    if (!element.matches("button,a[href],summary,input[type=checkbox],input[type=radio],[role=button],[role=checkbox],[role=radio],[role=option]"))
      return { refusal: "unsupported" }
    if (link && (link.hasAttribute("download") || (link.target && link.target !== "_self") ||
      new URL(link.href).href !== location.href)) return { refusal: "policy" }
    if (!input.destructive && ((element instanceof HTMLButtonElement && element.type === "submit" && element.form) ||
      (element instanceof HTMLInputElement && element.form))) return { refusal: "confirmation_required" }
    state.refs.clear()
    HTMLElement.prototype.click.call(element)
    state.verification = arm
    return { applied: true }
  }
  if (input.operation !== "fill" || !element.matches('input:not([type]),input[type="text" i],input[type="search" i],textarea') ||
    element.readOnly || element.disabled) return { refusal: "unsupported" }
  if (![element, document.body, document.documentElement].includes(document.activeElement)) return { refusal: "sensitive" }
  const field = element instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype
  if (Object.getOwnPropertyDescriptor(field, "value")?.set === undefined) return { refusal: "unsupported" }
  state.refs.clear()
  if (!Reflect.set(field, "value", input.text, element)) return { refusal: "unsupported" }
  element.dispatchEvent(new InputEvent("input", { bubbles: true, composed: true, inputType: "insertReplacementText" }))
  element.dispatchEvent(new Event("change", { bubbles: true }))
  state.verification = arm
  return { applied: true }
}

export function safeTree(root) {
  if (root?.nodeType !== 9 || root.nodeName !== "#document" || !Array.isArray(root.children) || !root.children.length) return false
  const pending = [root]
  let visited = 0
  while (pending.length) {
    const node = pending.pop()
    if (!node || ++visited > 4096 || typeof node.nodeName !== "string" || ![1, 3, 7, 8, 9, 10].includes(node.nodeType) ||
      (node.shadowRoots !== undefined && (!Array.isArray(node.shadowRoots) || node.shadowRoots.length !== 0)) ||
      node.contentDocument !== undefined || node.frameId !== undefined ||
      /^(INPUT|TEXTAREA|SELECT|IFRAME|FRAME|FENCEDFRAME|PORTAL|OBJECT|EMBED|CANVAS|VIDEO|IMG|SVG)$/i.test(node.nodeName) ||
      (node.attributes !== undefined && (!Array.isArray(node.attributes) || node.attributes.length % 2 !== 0 ||
        node.attributes.some((attribute) => typeof attribute !== "string"))) ||
      node.attributes?.some((attribute, index) => index % 2 === 0 && (attribute === "contenteditable" ||
        (attribute === "role" && /(?:^|\s)(?:textbox|searchbox|combobox)(?:\s|$)/i.test(node.attributes[index + 1])))) ||
      (node.children !== undefined && !Array.isArray(node.children)) ||
      ([1, 9].includes(node.nodeType) && node.childNodeCount !== (node.children?.length ?? 0)) ||
      visited + pending.length + (node.children?.length ?? 0) > 4096) return false
    if (node.children) pending.push(...node.children)
  }
  return true
}

const maxPreviewBytes = 160 * 1024
const maxPreviewBase64 = 4 * Math.ceil(maxPreviewBytes / 3)

export function withinPreviewSize(width, height) {
  return Number.isSafeInteger(width) && width > 0 && width <= 960 && Number.isSafeInteger(height) && height > 0 && height <= 720
}

export function previewFrame(mimeType, base64) {
  if (typeof base64 !== "string" || base64.length < 8 || base64.length > maxPreviewBase64 || base64.length % 4 !== 0 ||
    !/^[A-Za-z0-9+/]+={0,2}$/.test(base64)) return undefined
  const padding = base64.endsWith("==") ? 2 : base64.endsWith("=") ? 1 : 0
  if (base64.length * 3 / 4 - padding > maxPreviewBytes) return undefined
  if (mimeType !== "image/png" && mimeType !== "image/jpeg") return undefined
  const data = atob(base64)
  const dimensions = mimeType === "image/png" ? pngSize(data) : jpegSize(data)
  if (!dimensions || !withinPreviewSize(dimensions.width, dimensions.height)) return undefined
  return { mimeType, base64, ...dimensions }
}

function pngSize(data) {
  if (data.length < 45 || !data.startsWith("\x89PNG\r\n\x1a\n\0\0\0\rIHDR") || data.slice(-8, -4) !== "IEND") return undefined
  const uint32 = (at) => data.charCodeAt(at) * 0x1000000 + data.charCodeAt(at + 1) * 0x10000 +
    data.charCodeAt(at + 2) * 0x100 + data.charCodeAt(at + 3)
  return { width: uint32(16), height: uint32(20) }
}

function jpegSize(data) {
  if (!data.startsWith("\xff\xd8") || !data.endsWith("\xff\xd9")) return undefined
  const uint16 = (at) => data.charCodeAt(at) * 256 + data.charCodeAt(at + 1)
  for (let start = 2; start + 4 < data.length;) {
    if (data.charCodeAt(start++) !== 0xff) return undefined
    while (data.charCodeAt(start) === 0xff) start++
    const marker = data.charCodeAt(start++)
    const length = uint16(start)
    if (!Number.isInteger(length) || length < 2 || start + length >= data.length || marker === 0xda) return undefined
    if (marker >= 0xc0 && marker <= 0xcf && ![0xc4, 0xc8, 0xcc].includes(marker)) {
      if (length < 8) return undefined
      return { width: uint16(start + 5), height: uint16(start + 3) }
    }
    start += length
  }
  return undefined
}
