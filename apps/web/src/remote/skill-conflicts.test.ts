import { expect, test } from "bun:test"
import { skillConflicts } from "./projection"

const project = { id: "project:release", name: "Release", state: "active", activationMessageID: "msg_1", content: "Project instructions", conflicts: [{ type: "skill", id: "global:release" }, { type: "instruction", id: "global" }] }
const global = { ...project, id: "global:release", activationMessageID: "msg_2", content: "User instructions", conflicts: [{ type: "skill", id: project.id }] }

test("session skill comparison keeps distinct sources and both instruction texts despite a shared name", () => {
  const pairs = skillConflicts({ data: [project, global] })
  expect(pairs).toHaveLength(1)
  expect(pairs?.[0]?.map((entry) => [entry.id, entry.content])).toEqual([[project.id, project.content], [global.id, global.content]])
  expect(skillConflicts({ data: [project, { ...global, state: "inactive" }] })).toEqual([])
  expect(skillConflicts({ data: [project, { ...global, conflicts: [] }] })).toEqual([])
  expect(skillConflicts({ data: [project, project, global] })).toBeUndefined()
  expect(skillConflicts({ data: [{ ...project, id: undefined }, global] })).toBeUndefined()
})
