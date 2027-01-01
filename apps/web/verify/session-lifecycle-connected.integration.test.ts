import { expect, test } from "bun:test"
import { existsSync, lstatSync, unlinkSync } from "node:fs"
import { realpath } from "node:fs/promises"
import { dirname, join, sep } from "node:path"
import { caseLimit, decodeNumber, decodeRecord, decodeString, settled, until, type Page } from "./cdp"
import { readProject, readProjects } from "../src/remote/coordination"
import { phoneDirectories, startPhoneRuntime, type PhoneRuntime } from "./phone-connected-runtime"

const button = (name: string) => `Array.from(document.querySelectorAll('button')).find(node => node.getClientRects().length && !node.disabled && (node.getAttribute('aria-label') ?? node.textContent.trim()) === ${JSON.stringify(name)})`

async function tap(page: Page, name: string) {
  await until(page, `Boolean(${button(name)})`)
  const center = await page.evaluate(`(() => {
    const control = ${button(name)}
    control.scrollIntoView({ block: 'nearest', behavior: 'instant' })
    const box = control.getBoundingClientRect()
    const x = box.x + box.width / 2
    const y = box.y + box.height / 2
    if (!control.contains(document.elementFromPoint(x, y))) throw Error('Action obscured')
    return { x, y }
  })()`, decodeRecord)
  if (typeof center.x !== "number" || typeof center.y !== "number") throw new Error("Missing action bounds")
  await page.touch("touchStart", center.x, center.y)
  await page.touch("touchEnd")
}

function terminal(run: PhoneRuntime, id: string) {
  const tmux = Bun.which("tmux")
  if (!tmux) throw new Error("Install tmux to run the connected terminal and phone check")
  if (!run.env.HOME || run.env.HOME === process.env.HOME || !run.env.TMPDIR || !run.env.YCODING_DISABLE_AUTOUPDATE) throw new Error("An isolated runtime home is required")
  const socket = join(run.env.TMPDIR, "t")
  if (Buffer.byteLength(socket) >= 104 || existsSync(socket)) throw new Error("Use a fresh, shorter private scratch path for tmux")
  const command = (...args: string[]) => {
    const result = Bun.spawnSync([tmux, "-u", "-S", socket, "-f", "/dev/null", ...args], {
      env: { ...run.env, TERM: "xterm-256color" }, cwd: run.cwd, timeout: 10_000,
    })
    if (result.exitCode !== 0) throw new Error(`Private terminal ${args[0]} exited ${result.exitCode}`)
    return result.stdout.toString()
  }
  command("new-session", "-d", "-s", "life", "-x", "168", "-y", "48", run.cli, "--managed", "--session", id, run.cwd)
  const identity = lstatSync(socket)
  const pane = "life:0.0"
  const processes = command("display-message", "-p", "-t", pane, "#{pid} #{pane_pid}").trim().split(" ")
  if (processes.length !== 2 || !processes.every(pid => /^[1-9]\d+$/.test(pid))) throw new Error("Missing private terminal process identities")
  const frame = () => command("capture-pane", "-p", "-t", pane)
  return {
    frame,
    send: (...keys: string[]) => command("send-keys", "-t", pane, ...keys),
    see: (present: string[], absent: string[] = []) => settled(() => {
      const text = frame()
      return Promise.resolve(present.every(label => text.includes(label)) && absent.every(label => !text.includes(label)))
    }, () => `Terminal did not show ${present.join(", ")} without ${absent.join(", ")}`),
    close: async () => {
      if (existsSync(socket)) command("kill-server")
      await settled(async () => {
        const running = Bun.spawnSync(["ps", "-p", processes.join(","), "-o", "pid="], { timeout: 5_000 })
        if (running.exitCode === 0) return false
        if (running.exitCode !== 1 || running.stdout.length || running.stderr.length) throw new Error("Cannot check the private terminal processes")
        if (!existsSync(socket)) return true
        const server = Bun.spawnSync([tmux, "-S", socket, "-f", "/dev/null", "list-sessions"], { env: run.env, cwd: run.cwd, timeout: 5_000 })
        if (server.exitCode !== 1 || server.stderr.toString().trim() !== `no server running on ${socket}`) return false
        const leftover = lstatSync(socket, { throwIfNoEntry: false })
        if (!leftover) return true
        if (!leftover.isSocket() || leftover.ino !== identity.ino || leftover.dev !== identity.dev) throw new Error("The private terminal socket changed owner")
        unlinkSync(socket)
        return true
      }, () => "The private terminal is still running")
    },
  }
}

const chat = (id: string) => `document.querySelector(${JSON.stringify(`[data-session-id="${id}"]`)})`

async function family(run: PhoneRuntime, title: string) {
  const root = await run.create(title)
  const child = await run.create(`${title}Child`, root)
  const leaf = await run.create(`${title}Leaf`, child)
  await run.api("session.pin", root)
  expect(decodeRecord(await run.api("session.get", child)).parentID).toBe(root)
  expect(decodeRecord(await run.api("session.get", leaf)).parentID).toBe(child)
  return { root, child, leaf }
}

async function expectGone(run: PhoneRuntime, ids: string[]) {
  for (const id of ids) await settled(() => run.absent(id), () => `No typed not-found for ${id}`)
}

function requirePrivateRegistration(run: Pick<PhoneRuntime, "root">, registration: string) {
  if (!registration.startsWith(run.root + sep)) throw new Error("Not a disposable service")
}

test("the runtime registration belongs to private storage, never the separately advertised Location", () => {
  const run = phoneDirectories("/private/locations", "/private/acceptance")
  const check = (base: string) => requirePrivateRegistration(run, join(base, "state", "service.json"))
  expect(() => check(run.root)).not.toThrow()
  for (const wrong of [run.location, run.cwd, run.root + "-other", dirname(run.root)]) expect(() => check(wrong)).toThrow("Not a disposable service")
})

async function privateRuntime(run: PhoneRuntime) {
  const binary = join(dirname(run.cli), "ycoding-runtime")
  const paths = Bun.spawnSync([binary, "--paths"], { env: run.env, cwd: run.cwd, timeout: 10_000 })
  if (paths.exitCode !== 0) throw new Error("Could not locate the disposable service")
  const state = decodeString(decodeRecord(JSON.parse(paths.stdout.toString())).state)
  const registration = await realpath(join(state, "service.json"))
  requirePrivateRegistration(run, registration)
  const record = decodeRecord(await Bun.file(registration).json())
  const pid = decodeNumber(record.pid)
  if (!Number.isSafeInteger(pid) || pid <= 1 || !/^http:\/\/127\.0\.0\.1:\d+\/?$/.test(decodeString(record.url))) throw new Error("Invalid disposable registration")
  const command = Bun.spawnSync(["ps", "-p", String(pid), "-o", "command="], { timeout: 5_000 })
  if (command.exitCode !== 0 || !command.stdout.toString().trim().startsWith(`${binary} `)) throw new Error("The disposable runtime executable changed")
  const status = Bun.spawnSync([run.cli, "service", "status"], { env: run.env, cwd: run.cwd, timeout: 10_000 })
  const expected = `Managed runtime already running at ${decodeString(record.url)} (PID ${pid})`
  if (status.exitCode !== 0 || !status.stdout.toString().split(/\r?\n/).includes(expected)) throw new Error("The private service does not own this lease")
  const current = decodeRecord(await Bun.file(registration).json())
  if (current.id !== decodeString(record.id) || current.pid !== pid || current.url !== record.url) throw new Error("The disposable service changed")
  return pid
}

test("the terminal leaves the selected Session while its own deletion is still unacknowledged", async () => {
  const run = await startPhoneRuntime()
  try {
    const neighbor = await run.create("OtherConversation")
    const target = await family(run, "TerminalWaiting")
    const term = terminal(run, target.root)
    try {
      await term.see(["TerminalWaiting"])
      term.send("C-x", "l")
      await term.see(["Session library", "TerminalWaiting", "OtherConversation"])
      term.send("-l", "TerminalWaiting")
      await term.see(["Session library", "TerminalWaiting"], ["OtherConversation"])
      term.send("C-d")
      await term.see(["TerminalWaiting", "again to confirm"])
      expect(await run.absent(target.root)).toBe(false)
      const runtime = await privateRuntime(run)
      const started = performance.now()
      process.kill(runtime, "SIGSTOP")
      try {
        term.send("C-d")
        const hidden = () => {
          const frame = term.frame()
          return !frame.includes("TerminalWaiting") && !frame.includes("Session library") && frame.includes("Deleting Session")
        }
        await settled(async () => {
          if (performance.now() - started > 2_000) throw new Error("The selected Session did not close with an honest pending state before acknowledgement")
          return hidden()
        }, () => "Deletion did not update the terminal")
        console.log(JSON.stringify({ client: "terminal", hiddenMs: performance.now() - started }))
      } finally {
        process.kill(runtime, "SIGCONT")
      }
      await expectGone(run, Object.values(target))
      expect(decodeRecord(await run.api("session.get", neighbor))).toMatchObject({ id: neighbor, title: "OtherConversation" })
      term.send("C-x", "l")
      await term.see(["Session library", "OtherConversation"], ["TerminalWaiting"])
    } finally {
      await term.close()
    }
  } finally {
    await run.close()
  }
}, caseLimit)

test("a confirmed deletion closes the selected Session before the device can acknowledge it", async () => {
  const run = await startPhoneRuntime()
  try {
    const target = await run.create("SelectedBeforeDelete")
    const neighbor = await run.create("UnrelatedAndPinned")
    await run.api("session.pin", neighbor)
    const page = await run.open(1366, 900)
    try {
      await page.navigate(run.url(target))
      await until(page, `document.body.innerText.includes('SelectedBeforeDelete')`)
      await page.evaluate(`location.hash = '#screen/73'`)
      const active = `document.querySelector('.session-actions--page[data-session-id="${target}"]')`
      await until(page, `${active}?.querySelector('input[aria-label="Session title"]')?.value === 'SelectedBeforeDelete'`)
      await page.evaluate(`${active}.querySelector('summary').click()`)
      await until(page, `Boolean(${button("Delete permanently")})`)
      await page.evaluate(`${button("Delete permanently")}.click()`)
      await until(page, `document.querySelector('dialog[open] .device-cleanup-actions') && document.querySelector('dialog[open]').innerText.includes('SelectedBeforeDelete')`)
      expect(await run.absent(target)).toBe(false)
      const submitted = await page.evaluate(`(async () => {
        const confirm = document.querySelector('dialog[open] .device-cleanup-actions .button--danger')
        if (!confirm || confirm.disabled) throw Error('Missing named deletion confirmation')
        confirm.click()
        await Promise.resolve()
        return { selected: Boolean(${active}), editable: Boolean(${active}?.querySelector('form')) }
      })()`)
      expect(submitted).toEqual({ selected: false, editable: false })
      await expectGone(run, [target])
      expect(decodeRecord(await run.api("session.get", neighbor))).toMatchObject({ id: neighbor, title: "UnrelatedAndPinned" })
    } finally {
      await page.close()
    }
  } finally {
    await run.close()
  }
}, caseLimit)

test("deleting a pinned family from either client retires it on both, without removing its fork or another chat", async () => {
  const run = await startPhoneRuntime()
  try {
    const other = await run.create("KeepNeighbor")
    const phone = await family(run, "PhoneTarget")
    const native = await family(run, "TerminalTarget")
    const fork = decodeString(decodeRecord(await run.api("session.fork", phone.root, {})).id)
    expect(fork).not.toBe(phone.root)
    await run.api("session.rename", fork, { title: "KeepFork" })
    const survivors = async () => {
      expect(decodeRecord(await run.api("session.get", other))).toMatchObject({ id: other, title: "KeepNeighbor" })
      const copy = decodeRecord(await run.api("session.get", fork))
      expect(copy).toMatchObject({ id: fork, title: "KeepFork" })
      expect(copy.parentID).toBeUndefined()
    }
    await survivors()
    const page = await run.open()
    const term = terminal(run, other)
    try {
      await term.see(["KeepNeighbor"])
      term.send("C-x", "l")
      await term.see(["Session library", "PhoneTarget", "TerminalTarget", "KeepFork"])
      await page.navigate(run.url(phone.root))
      await until(page, `document.querySelector('textarea[aria-label="Message YCoding"]') && document.body.innerText.includes('PhoneTarget')`)
      await tap(page, "More")
      await tap(page, "Delete permanently")
      await until(page, `document.body.innerText.includes('PhoneTarget') && Boolean(${button("Delete session")})`)
      await tap(page, "Cancel")
      expect(await run.absent(phone.root)).toBe(false)
      expect(await run.absent(phone.leaf)).toBe(false)
      await until(page, `!(${button("Delete session")})`)
      if (!await page.evaluate(`Boolean(${button("Delete permanently")})`)) await tap(page, "More")
      await tap(page, "Delete permanently")
      await until(page, `Boolean(${button("Delete session")})`)
      const submitted = await page.evaluate(`(async () => {
        const control = ${button("Delete session")}
        const started = performance.now()
        control.click()
        control.click()
        await Promise.resolve()
        return { hidden: !${chat(phone.root)} && !document.querySelector('textarea[aria-label="Message YCoding"]'),
          pending: /deleting/i.test(document.body.innerText), elapsed: performance.now() - started }
      })()`, decodeRecord)
      expect(submitted).toMatchObject({ hidden: true, pending: true })
      await expectGone(run, Object.values(phone))
      await term.see(["Session library", "TerminalTarget", "KeepNeighbor", "KeepFork"], ["PhoneTarget"])
      await survivors()
      await tap(page, "Chats")
      await until(page, `${chat(native.root)} && ${chat(other)} && !${chat(phone.root)}`)
      term.send("-l", "TerminalTarget")
      await term.see(["Session library", "TerminalTarget"], ["KeepFork"])
      term.send("C-d")
      await term.see(["TerminalTarget", "again to confirm"])
      expect(await run.absent(native.root)).toBe(false)
      term.send("C-d")
      await until(page, `!${chat(native.root)} && ${chat(other)} && ${chat(fork)}`)
      await expectGone(run, Object.values(native))
      await survivors()
      await page.evaluate("history.back()")
      await until(page, `Boolean(document.querySelector('.phone')) && !document.body.innerText.includes('PhoneTarget') && !document.body.innerText.includes('TerminalTarget')`)
      console.log(JSON.stringify({ client: "phone", hiddenMs: submitted.elapsed, deleted: [phone.root, native.root], preserved: [other, fork] }))
    } finally {
      await term.close()
      await page.close()
    }
    await run.restart()
    await expectGone(run, [...Object.values(phone), ...Object.values(native)])
    await survivors()
    const restored = await run.open()
    const reopened = terminal(run, other)
    try {
      await restored.navigate(run.url())
      await tap(restored, "Chats")
      await until(restored, `${chat(other)} && ${chat(fork)} && !${chat(phone.root)} && !${chat(native.root)}`)
      await reopened.see(["KeepNeighbor"])
      reopened.send("C-x", "l")
      await reopened.see(["Session library", "KeepFork", "KeepNeighbor"], ["PhoneTarget", "TerminalTarget"])
    } finally {
      await reopened.close()
      await restored.close()
    }
  } finally {
    await run.close()
  }
}, caseLimit)

async function project(run: PhoneRuntime) {
  const master = await run.create("LeadRetained")
  const target = await run.create("MemberRetired")
  const child = await run.create("ChildRetired", target)
  const other = await run.create("OtherRetained")
  const created = decodeRecord(await run.api("coordination.create", undefined, {
    name: "LifecycleGroup", masterSessionID: master, memberSessionIDs: [target, other],
  }))
  const id = decodeString(created.id)
  const detail = readProject({ data: created })
  if (!detail) throw new Error("The new Project did not return its roster")
  const members = detail.members.map(item => item.sessionID)
  expect(detail.master.sessionID).toBe(master)
  expect(members).toEqual([target, other].toSorted())
  const targetRow = members.indexOf(target) + 1
  expect(targetRow).toBeGreaterThan(0)
  const survivors = async () => {
    await expectGone(run, [target, child])
    for (const key of [master, other]) expect(await run.absent(key)).toBe(false)
    const projects = await run.api("coordination.list")
    expect(JSON.stringify(projects)).toContain(id)
  }
  return { id, master, target, child, other, targetRow, survivors }
}

test("project deletion in the terminal names the family and hides only the confirmed member while pending", async () => {
  const run = await startPhoneRuntime()
  try {
    const member = await project(run)
    const term = terminal(run, await run.create("IndependentChat"))
    try {
      await term.see(["IndependentChat"])
      term.send("C-p")
      term.send("-l", "Projects")
      term.send("Enter")
      await term.see(["LifecycleGroup"])
      term.send("m")
      await term.see(["LeadRetained", "MemberRetired", "OtherRetained"])
      term.send("Home", ...Array.from({ length: member.targetRow }, () => "Down"), "D")
      await term.see(["Delete MemberRetired?", "Cancel"])
      const warning = term.frame()
      term.send("Escape")
      await term.see(["OtherRetained", "MemberRetired"], ["Delete MemberRetired?"])
      expect(await run.absent(member.target)).toBe(false)
      expect(await run.absent(member.child)).toBe(false)
      expect(await run.absent(member.other)).toBe(false)
      term.send("D")
      await term.see(["Delete MemberRetired?"])
      const pid = await privateRuntime(run)
      process.kill(pid, "SIGSTOP")
      try {
        const start = performance.now()
        term.send("Down", "Enter")
        await settled(async () => {
          const text = term.frame()
          if (performance.now() - start > 2_000) throw new Error("The project roster still shows the confirmed deletion before acknowledgement")
          return text.includes("Deleting Session") && text.includes("OtherRetained") && !text.includes("MemberRetired")
        }, () => "The project roster did not dismiss the pending Session")
      } finally {
        process.kill(pid, "SIGCONT")
      }
      await member.survivors()
      expect(warning).toContain("descendants")
      expect(warning).toContain("forks")
    } finally { await term.close() }
  } finally { await run.close() }
}, caseLimit)

test("project deletion in the browser suppresses a confirmed member before its reply and preserves the Project", async () => {
  const run = await startPhoneRuntime()
  try {
    const member = await project(run)
    const page = await run.open(1440, 900)
    try {
      const listed = readProjects({ data: await run.api("coordination.list") })
      expect(listed?.map(group => group.id)).toEqual([member.id])
      await page.navigate(run.url(member.master))
      const projectButton = button("Project")
      await settled(() => page.evaluate(`Boolean(${projectButton})`), async () => {
        const state = await page.evaluate(`({ project: Boolean(document.querySelector('[aria-label="Project"]')), master: document.body.innerText.includes('LeadRetained'),
          unreadable: document.body.innerText.includes('unreadable project'), online: document.body.innerText.includes('Connected'),
          error: Boolean(document.querySelector('[role="alert"]')?.innerText), desktop: !!document.querySelector('.workspace') })`)
        throw new Error(`Project control is missing: ${JSON.stringify(state)}`)
      })
      if (!await page.evaluate(`document.querySelector('[aria-label="Project"]')?.getAttribute('aria-expanded') === 'true'`))
        await page.evaluate(`${projectButton}.click()`)
      const open = button("Details for MemberRetired")
      await until(page, `Boolean(${open})`)
      await page.evaluate(`${open}.click()`)
      const remove = button("Delete session MemberRetired")
      await until(page, `Boolean(${remove})`)
      await page.evaluate(`${remove}.click()`)
      const confirm = `document.querySelector('dialog[open].project-dialog .button--danger')`
      await until(page, `${confirm}?.innerText === 'Delete Session'`)
      const warning = await page.evaluate(`document.querySelector('dialog[open].project-dialog').innerText`, decodeString)
      await page.pressEscape()
      await until(page, `!document.querySelector('dialog.project-dialog')`)
      expect(await run.absent(member.target)).toBe(false)
      await page.evaluate(`${remove}.click()`)
      await until(page, `Boolean(${confirm})`)
      const submitted = await page.evaluate(`(async () => {
        ${confirm}.click()
        await Promise.resolve()
        const titles = Array.from(document.querySelectorAll('.project-member__title'), element => element.textContent)
        return { target: titles.includes('MemberRetired'), neighbor: titles.includes('OtherRetained'), dialog: Boolean(${confirm}) }
      })()`)
      await member.survivors()
      expect(submitted).toEqual({ target: false, neighbor: true, dialog: false })
      expect(warning).toContain("descendants")
      expect(warning).toContain("forks")
    } finally { await page.close() }
  } finally { await run.close() }
}, caseLimit)

test("reversible removal closes only the selected Session before acknowledgement and survives restart", async () => {
  const run = await startPhoneRuntime()
  try {
    const target = await run.create("SelectedForRemoval")
    const neighbor = await run.create("AnotherOpenChat")
    const page = await run.open(1366, 900)
    try {
      await page.navigate(run.url(target))
      await until(page, `document.body.innerText.includes('SelectedForRemoval')`)
      await page.evaluate(`location.hash = '#screen/73'`)
      const active = `document.querySelector('.session-actions--page[data-session-id="${target}"]')`
      await until(page, `${active}?.querySelector('input[aria-label="Session title"]')?.value === 'SelectedForRemoval' && !${active}.querySelector('form .button--danger').disabled`)
      const pid = await privateRuntime(run)
      process.kill(pid, "SIGSTOP")
      try {
        const started = performance.now()
        await page.evaluate(`(() => {
          const control = ${active}.querySelector('form .button--danger')
          if (control.innerText !== 'Remove') throw Error('Expected reversible workspace removal')
          control.click()
        })()`)
        await settled(async () => {
          const left = await page.evaluate(`!${active} && location.pathname === '/remote/sessions'`)
          if (performance.now() - started > 2_000) throw new Error("The selected Session is still open while Remove awaits acknowledgement")
          return left === true
        }, () => "The browser did not leave the removed Session")
        console.log(JSON.stringify({ client: "wide", operation: "session.archive", hiddenMs: performance.now() - started }))
      } finally { process.kill(pid, "SIGCONT") }
      await settled(async () => typeof decodeRecord(decodeRecord(await run.api("session.get", target)).time).removed === "number", () => "No removal recorded")
      expect(decodeRecord(await run.api("session.get", neighbor))).toMatchObject({ id: neighbor, title: "AnotherOpenChat" })
    } finally { await page.close() }
    await run.restart()
    const removed = decodeRecord(decodeRecord(await run.api("session.get", target)).time)
    expect(typeof removed.removed).toBe("number")
    expect(typeof removed.archived).toBe("number")
    await run.api("session.unarchive", target)
    const restored = decodeRecord(decodeRecord(await run.api("session.get", target)).time)
    expect(restored.removed).toBeUndefined()
    expect(restored.archived).toBeUndefined()
    expect(decodeRecord(await run.api("session.get", neighbor))).toMatchObject({ id: neighbor, title: "AnotherOpenChat" })
  } finally { await run.close() }
}, caseLimit)

test("the open terminal library follows workspace removal and restoration on another client", async () => {
  const run = await startPhoneRuntime()
  try {
    const neighbor = await run.create("KeepOnScreen")
    const removed = await run.create("RemoteRemoval")
    const archived = await run.create("RegularArchive")
    const term = terminal(run, neighbor)
    try {
      await term.see(["KeepOnScreen"])
      term.send("C-x", "l")
      await term.see(["Session library", "KeepOnScreen", "RemoteRemoval", "RegularArchive"])
      await run.api("session.archive", archived)
      await run.api("session.archive", removed, { removed: true })
      const changed = decodeRecord(decodeRecord(await run.api("session.get", removed)).time)
      expect(typeof changed.removed).toBe("number")
      expect(decodeRecord(decodeRecord(await run.api("session.get", archived)).time).removed).toBeUndefined()
      await term.see(["Session library", "KeepOnScreen"], ["RemoteRemoval", "RegularArchive"])
      term.send("Tab")
      await term.see(["RegularArchive"], ["RemoteRemoval", "KeepOnScreen"])
      term.send("Tab")
      await term.see(["RemoteRemoval"], ["RegularArchive", "KeepOnScreen"])
      await run.api("session.unarchive", removed)
      await term.see(["Removed"], ["RemoteRemoval", "RegularArchive"])
      term.send("Tab")
      await term.see(["KeepOnScreen", "RemoteRemoval"], ["RegularArchive"])
      const after = decodeRecord(decodeRecord(await run.api("session.get", removed)).time)
      expect(after.removed).toBeUndefined()
      expect(after.archived).toBeUndefined()
      expect(decodeRecord(await run.api("session.get", neighbor))).toMatchObject({ id: neighbor, title: "KeepOnScreen" })
    } finally { await term.close() }
  } finally { await run.close() }
}, caseLimit)

test("the browser follows another client's removal into Removed and restores without reopening the chat", async () => {
  const run = await startPhoneRuntime()
  try {
    const target = await run.create("MovedToRemoved")
    const archived = await run.create("PlainArchive")
    const other = await run.create("StillInRecent")
    const page = await run.open(1366, 900)
    try {
      const row = (id: string) => `document.querySelector('.sessions-table__row[data-session-id="${id}"]')`
      const lifecycle = (tab: string) => `Array.from(document.querySelectorAll('.session-filters__lifecycle button')).find(button => button.innerText.trim().startsWith('${tab}'))`
      const choose = async (name: string, visible: string, absent: string[]) => {
        const tab = lifecycle(name)
        await until(page, `${tab} && !${tab}.disabled`)
        await page.evaluate(`${tab}.click()`)
        await until(page, `${tab}.getAttribute('aria-pressed') === 'true' && ${row(visible)} && ${absent.map(id => `!${row(id)}`).join(' && ')}`)
      }
      await page.navigate(run.url(target))
      await until(page, `document.body.innerText.includes('MovedToRemoved') && document.querySelector('.composer__input:enabled')`)
      await run.api("session.archive", archived)
      await run.api("session.archive", target, { removed: true })
      expect(typeof decodeRecord(decodeRecord(await run.api("session.get", target)).time).removed).toBe("number")
      await settled(() => page.evaluate(`location.pathname === '/remote/sessions' && !!document.querySelector('.session-filters__lifecycle')`).then(result => result === true),
        () => "A workspace removal on the second client left the selected conversation open")
      await choose("Removed", target, [archived, other])
      await choose("Archived", archived, [target, other])
      await choose("Recent", other, [target, archived])
      await run.api("session.unarchive", target)
      await until(page, `location.pathname === '/remote/sessions' && ${row(target)} && ${row(other)} && !${row(archived)}`)
      expect(decodeRecord(await run.api("session.get", other))).toMatchObject({ id: other, title: "StillInRecent" })
    } finally { await page.close() }
  } finally { await run.close() }
}, caseLimit)

test("the terminal preserves a draft through cancelled and pending workspace removal, Undo and a restart", async () => {
  const run = await startPhoneRuntime()
  try {
    const neighbor = await run.create("UnaffectedNeighbor")
    const target = await run.create("RecoverableChat")
    const child = await run.create("KeptChild", target)
    await run.api("session.pin", target)
    const stored = async () => decodeRecord(await run.api("session.get", target))
    const timestamps = async () => decodeRecord((await stored()).time)
    const term = terminal(run, target)
    try {
      await term.see(["RecoverableChat"])
      term.send("-l", "unsent-local-line")
      await term.see(["unsent-local-line"])
      term.send("C-x", "l")
      await term.see(["Session library", "RecoverableChat", "UnaffectedNeighbor"])
      term.send("-l", "RecoverableChat")
      await term.see(["Session library", "RecoverableChat"], ["UnaffectedNeighbor"])
      term.send("C-a")
      await term.see(["Remove from workspace", "Cancel", "RecoverableChat"])
      term.send("Right", "Escape")
      await term.see(["Session library", "RecoverableChat"], ["Remove from workspace"])
      expect((await timestamps()).removed).toBeUndefined()
      expect((await timestamps()).archived).toBeUndefined()
      term.send("C-a")
      await term.see(["Remove from workspace", "Cancel", "RecoverableChat"])
      const pid = await privateRuntime(run)
      const start = performance.now()
      process.kill(pid, "SIGSTOP")
      try {
        term.send("Right", "Enter")
        await settled(async () => {
          const text = term.frame()
          if (performance.now() - start > 2_000) throw new Error("Workspace removal did not close before acknowledgement")
          return text.includes("Removing Session") && !text.includes("RecoverableChat") && !text.includes("unsent-local-line") && !text.includes("Session library")
        }, () => "The pending workspace removal never appeared")
        console.log(JSON.stringify({ client: "terminal", action: "remove", hiddenMs: performance.now() - start }))
      } finally {
        process.kill(pid, "SIGCONT")
      }
      await settled(async () => typeof (await timestamps()).removed === "number", () => "No committed workspace removal")
      expect(typeof (await timestamps()).archived).toBe("number")
      expect(decodeRecord(await run.api("session.get", child)).parentID).toBe(target)
      term.send("C-x", "l")
      await term.see(["Session library", "UnaffectedNeighbor"], ["RecoverableChat"])
      term.send("Tab", "Tab")
      await term.see(["Removed", "RecoverableChat"], ["UnaffectedNeighbor"])
      term.send("C-a")
      await settled(async () => (await timestamps()).removed === undefined, () => "Restore did not reach the original Session")
      expect((await timestamps()).archived).toBeUndefined()
      await term.see(["Removed"], ["RecoverableChat"])
      term.send("Tab")
      await term.see(["Session library", "RecoverableChat", "UnaffectedNeighbor"])
      term.send("-l", "RecoverableChat")
      await term.see(["Session library", "RecoverableChat"], ["UnaffectedNeighbor"])
      term.send("Enter")
      await term.see(["RecoverableChat", "unsent-local-line"], ["Session library"])
    } finally { await term.close() }
    await run.restart()
    expect(await stored()).toMatchObject({ id: target, title: "RecoverableChat" })
    expect((await timestamps()).archived).toBeUndefined()
    expect((await timestamps()).removed).toBeUndefined()
    expect(decodeRecord(await run.api("session.get", child)).parentID).toBe(target)
    expect(decodeRecord(await run.api("session.get", neighbor))).toMatchObject({ id: neighbor, title: "UnaffectedNeighbor" })
  } finally { await run.close() }
}, caseLimit)
