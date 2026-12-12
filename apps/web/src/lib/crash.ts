import { readStored, writeStored, type StorageLike } from "./storage"

export const CRASH_KEY = "ycoding.crash"
export const CRASH_LIMIT = 20

export type CrashCategory = "boot" | "root_render"

export type CrashRecord = {
  readonly timestamp: string
  readonly component: "web"
  readonly category: CrashCategory
  readonly build: string
  readonly run: string
}

const safe = /^[A-Za-z0-9._+-]{1,64}$/

function token(value: string): string {
  return safe.test(value) ? value : "unknown"
}

function isCategory(value: unknown): value is CrashCategory {
  return value === "boot" || value === "root_render"
}

/** Names the build by its emitted entry bundle, whose hashed file name changes with every build. */
export function buildOf(url: string): string {
  const name = url.split(/[?#]/)[0]?.split("/").pop() ?? ""
  return token(name.replace(/\.[^.]+$/, ""))
}

export function newRun(): string {
  const uuid = globalThis.crypto?.randomUUID?.()
  return token((uuid ?? Math.random().toString(16).slice(2)).replaceAll("-", "").slice(0, 8))
}

function decode(raw: string): CrashRecord[] | undefined {
  const parsed: unknown = JSON.parse(raw)
  if (!Array.isArray(parsed)) return undefined
  return parsed.flatMap((item: unknown) => {
    if (typeof item !== "object" || item === null) return []
    const timestamp: unknown = Reflect.get(item, "timestamp")
    const component: unknown = Reflect.get(item, "component")
    const category: unknown = Reflect.get(item, "category")
    const build: unknown = Reflect.get(item, "build")
    const run: unknown = Reflect.get(item, "run")
    if (component !== "web" || typeof timestamp !== "string" || typeof build !== "string" || typeof run !== "string") return []
    if (!isCategory(category)) return []
    return [{ timestamp, component, category, build: token(build), run: token(run) }]
  })
}

export function readCrashRecords(storage: StorageLike | null | undefined): readonly CrashRecord[] {
  return readStored(storage, CRASH_KEY, decode) ?? []
}

/**
 * Returns a recorder that persists at most one bounded fatal record per page load.
 * It stores only the fixed fields of `CrashRecord`; the failure itself is never read.
 */
export function createCrashRecorder(options: {
  readonly storage: StorageLike | null | undefined
  readonly build: string
  readonly run: string
  readonly now: () => number
}): (category: CrashCategory) => boolean {
  let recorded = false
  return (category) => {
    if (recorded) return false
    recorded = true
    const record: CrashRecord = {
      timestamp: new Date(options.now()).toISOString(),
      component: "web",
      category,
      build: token(options.build),
      run: token(options.run),
    }
    const retained = [...readCrashRecords(options.storage), record].slice(-CRASH_LIMIT)
    return writeStored(options.storage, CRASH_KEY, JSON.stringify(retained))
  }
}
