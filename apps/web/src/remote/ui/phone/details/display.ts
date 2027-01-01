import { createSignal } from "solid-js"
import { browserStorage, readStored, writeStored } from "../../../../lib/storage"

function preference(key: string, initial: boolean) {
  const storage = browserStorage()
  const [value, set] = createSignal(readStored(storage, key, raw => raw === "true" || raw === "false" ? raw === "true" : undefined) ?? initial)
  const save = (choice: boolean) => {
    if (!writeStored(storage, key, String(choice))) return false
    set(choice)
    return true
  }
  return { value, save }
}

export const wrapDiff = preference("ycoding.phone.diff-wrap", true)
export const monochrome = preference("ycoding.phone.monochrome", false)
export const activityRail = preference("ycoding.phone.activity-rail", true)
export const fileContext = preference("ycoding.phone.file-context", true)
export const avatars = preference("ycoding.phone.office-avatars", true)
export const alphabetical = preference("ycoding.phone.office-alphabetical", false)
