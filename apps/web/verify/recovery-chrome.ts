import { strict } from "node:assert"
import { lstat, mkdtemp, readdir, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { isAbsolute, join } from "node:path"
import { browserVersion } from "../../../script/chrome-for-testing"
import { requireHeadlessShell } from "./cdp"

export function recoveryFlags(profile: string) {
  return ["--headless", `--user-data-dir=${profile}`, "--use-mock-keychain", "--password-store=basic",
    "--no-first-run", "--no-default-browser-check", "--disable-background-networking", "--disable-sync",
    "--disable-extensions", "--disable-component-update", "--disable-default-apps", "--disable-breakpad",
    "--disable-crash-reporter", `--crash-dumps-dir=${profile}`]
}

export async function checkLaunch(profile: string, flags: readonly string[]) {
  strict(isAbsolute(profile) && profile.startsWith(join(tmpdir(), "ycoding-recovery-chrome-")))
  strict((await lstat(profile)).isDirectory())
  strict.deepEqual(await readdir(profile), [])
  strict.deepEqual(flags, recoveryFlags(profile))
  strict(flags.includes("--use-mock-keychain") && flags.includes("--password-store=basic"))
  strict(flags.includes(`--user-data-dir=${profile}`) && !flags.some((flag) => flag.includes("sandbox")))
}

export async function withRecoveryChrome(executable: string, url: URL, done: Promise<void>, timeoutMs: number) {
  requireHeadlessShell(executable)
  strict(isAbsolute(executable) && url.protocol === "http:" && url.hostname === "127.0.0.1")
  const profile = await mkdtemp(join(tmpdir(), "ycoding-recovery-chrome-"))
  try {
    const env = { HOME: profile, CFFIXED_USER_HOME: profile, TMPDIR: tmpdir(), ...(process.env.PATH ? { PATH: process.env.PATH } : {}) }
    browserVersion(executable, env)
    const flags = recoveryFlags(profile)
    await checkLaunch(profile, flags)
    const chrome = Bun.spawn([executable, ...flags, url.href], {
      stdin: "ignore", stdout: "ignore", stderr: "pipe",
      env,
    })
    const deadline = Promise.withResolvers<void>()
    const diagnostics = async () => {
      const decoder = new TextDecoder()
      const reader = chrome.stderr.getReader()
      let tail = ""
      try {
        while (true) {
          const next = await reader.read()
          if (next.done) break
          tail = (tail + decoder.decode(next.value, { stream: true })).slice(-4096)
          if (/sandbox initialization failed|Failed to initialize sandbox/i.test(tail))
            deadline.reject(new Error("Chrome sandbox initialization failed"))
        }
      } finally {
        reader.releaseLock()
      }
    }
    const drained = diagnostics().catch(deadline.reject)
    const timer = setTimeout(() => deadline.reject(new Error("Browser recovery watchdog expired")), timeoutMs)
    try {
      await Promise.race([done, deadline.promise, chrome.exited.then((code) => { throw new Error(`Chrome exited early (${code})`) })])
    } finally {
      clearTimeout(timer)
      chrome.kill("SIGTERM")
      const force = setTimeout(() => chrome.kill("SIGKILL"), 5_000)
      await chrome.exited.finally(() => clearTimeout(force))
      await drained
    }
  } finally {
    await rm(profile, { recursive: true, force: true, maxRetries: 3 })
  }
}
