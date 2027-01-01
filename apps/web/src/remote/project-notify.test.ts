import { expect, test } from "bun:test"
import { projectDelivery, readFilter, readProjectFilters, setScope, toggleMaster, writeFilter, writeProjectFilter, type NotificationFilter, type ProjectBundle } from "./coordination"

const memoryStorage = () => {
  const items = new Map<string, string>()
  return { getItem: (key: string) => items.get(key) ?? null, setItem: (key: string, value: string) => { items.set(key, value) }, removeItem: (key: string) => { items.delete(key) } }
}
const group = (id: string, master: string, member: string) => ({ detail: { id, master: { sessionID: master }, members: [{ sessionID: member }] } }) as unknown as ProjectBundle
const groups = [group("prj_a", "ses_a_master", "ses_a_member"), group("prj_b", "ses_b_master", "ses_b_member")]
const parents: Record<string, string> = { ses_a_master_child: "ses_a_master", ses_a_member_child: "ses_a_member" }
const sessions = ["ses_a_master", "ses_a_member", "ses_a_master_child", "ses_a_member_child"]
const delivered = (storage: ReturnType<typeof memoryStorage>, ids: readonly string[]) => ids.map((sessionID) => projectDelivery({
  fallback: readFilter(storage), projects: readProjectFilters(storage), groups, parentOf: (id) => parents[id], sessionID, kind: "completion",
}))
const masterOnly: NotificationFilter = { scope: "coordinators" }

test("a choice stored before this change stays in effect for every project", () => {
  const storage = memoryStorage()
  writeFilter(storage, masterOnly)
  expect(delivered(storage, ["ses_a_master", "ses_a_member", "ses_b_master", "ses_b_member", "ses_loose"])).toEqual([true, false, true, false, false])
})

test("each choice for one project reaches the sessions it names and subagents follow their parent", () => {
  const storage = memoryStorage()
  expect(delivered(storage, sessions)).toEqual([true, true, true, true])
  writeProjectFilter(storage, "prj_a", masterOnly)
  expect(delivered(storage, sessions)).toEqual([true, false, true, false])
  writeProjectFilter(storage, "prj_a", setScope(masterOnly, "selected"))
  expect(delivered(storage, sessions)).toEqual([false, false, false, false])
  writeProjectFilter(storage, "prj_a", toggleMaster(setScope(masterOnly, "selected"), "ses_a_master"))
  expect(delivered(storage, sessions)).toEqual([true, false, true, false])
  writeProjectFilter(storage, "prj_a", { scope: "all" })
  expect(delivered(storage, sessions)).toEqual([true, true, true, true])
})

test("changing one project leaves other projects and sessions without a project on the earlier choice", () => {
  const storage = memoryStorage()
  writeFilter(storage, masterOnly)
  writeProjectFilter(storage, "prj_a", { scope: "all" })
  expect(delivered(storage, ["ses_a_member", "ses_b_member", "ses_b_master", "ses_loose"])).toEqual([true, false, true, false])
  expect(readFilter(storage)).toEqual(masterOnly)
})

test("a restricted project cannot leak a notification through the default while membership is loading", () => {
  const notify = (filter: NotificationFilter, sessionID: string | undefined, available?: readonly ProjectBundle[]) => projectDelivery({
    fallback: { scope: "all" }, projects: { prj_a: filter }, groups: available, sessionID,
    parentOf: id => parents[id], kind: "completion",
  })
  for (const filter of [masterOnly, setScope(masterOnly, "selected"), { scope: "all", categories: ["question"] } as const]) {
    expect(notify(filter, "ses_a_member_child")).toBe(false)
    expect(notify(filter, "ses_a_member", groups)).toBe(false)
    expect(notify(filter, "ses_b_member", groups)).toBe(true)
    expect(notify(filter, "ses_loose", [])).toBe(true)
    expect(notify(filter, undefined)).toBe(true)
  }
  expect(notify({ scope: "all" }, "ses_loose")).toBe(true)
  expect(notify({ scope: "all", categories: ["completion"] }, "ses_a_member")).toBe(true)
})

test("a project choice is read back after a reload", () => {
  const storage = memoryStorage()
  writeProjectFilter(storage, "prj_a", masterOnly)
  writeProjectFilter(storage, "prj_b", { scope: "all" })
  expect(readProjectFilters(storage)).toEqual({ prj_a: masterOnly, prj_b: { scope: "all" } })
})
