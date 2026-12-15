import { expect, test } from "bun:test"
import type { CoordinationContinuity } from "../src/remote/presentation/contracts"
import { createRemoteQueries, createRemoteQueryClient, type QueryScope } from "../src/remote/queries"
import { requestView, transportFixture } from "./wire-peer"

const scope = { deviceID: "dev_project", generation: 12 }
const project = { id: "cgrp_release", master: { sessionID: "ses_lead" }, revision: 4, active: false }
const snapshot = { groupID: "cgrp_release", masterSessionID: "ses_lead", groupRevision: 4, revision: "publication-1", active: false, changed: true, truncated: false, outcomes: [], workers: [], decisions: [] }

function fixture() {
  const wire = transportFixture()
  const client = createRemoteQueryClient()
  const queries = createRemoteQueries({
    request: (_scope, operation, options) => wire.transport.request(operation, options),
    recoveries: () => 0,
    recovered: async () => false,
  }, client)
  return { wire, client, queries, release: () => { client.clear(); wire.transport.close() } }
}

test("the paused Project reads a full snapshot from the selected scope through the generated v5 binding", async () => {
  const { wire, client, queries, release } = fixture()
  try {
    const options = queries.projectContinuity(scope, true, project)
    const read = client.fetchQuery(options)
    const socket = wire.sockets[0]!
    const [dispatch] = socket.dispatches
    expect(dispatch?.operation.operationId).toBe(6009)
    expect(requestView(dispatch!)).toMatchObject({ operation: "coordination.continuity", input: { groupID: "cgrp_release" } })
    expect(requestView(dispatch!).input).not.toHaveProperty("sinceRevision")
    socket.result(dispatch!, { data: snapshot })
    expect(await read).toEqual(snapshot)
    expect(socket.dispatches).toHaveLength(1)
    expect(options.refetchInterval).toBeUndefined()
  } finally { release() }
})

test("typed bulk carries the runtime order and result provenance without reclassifying or settling items", async () => {
  const { wire, client, queries, release } = fixture()
  try {
    const read = client.fetchQuery(queries.projectContinuity(scope, true, project))
    const socket = wire.sockets[0]!
    const data = { ...snapshot, truncated: true,
      outcomes: [
        { workID: "work_new", kind: "assignment", objective: "Publish checkout", acceptance: "The checkout test passes", priority: 2, revision: 8, state: "review", occurrence: 1, dependsOnTaskIDs: ["msg_prior"] },
        { workID: "work_old", kind: "assignment", objective: "Verify database", acceptance: "The check passes", priority: 0, revision: 3, state: "verified", occurrence: 1, evidence: "Verified with a recorded check", dependsOnTaskIDs: [] },
        ...Array.from({ length: 32 }, (_, index) => ({ workID: `work_check_${index}`, kind: "assignment", objective: `Verify part ${index}`, acceptance: "The part check passes", priority: 0, revision: 3, state: "verified", occurrence: 1, evidence: "Verified check output. ".repeat(128), dependsOnTaskIDs: [] })),
      ],
      workers: [{ sessionID: "ses_worker", ownerSessionID: "ses_lead", state: "waiting", taskID: "msg_worker", pending: true, uncertain: false, stopped: false }],
      decisions: [{ key: "Release sequence", value: "Database first", revision: 3, workID: "work_new", supersedes: 2 }],
    }
    socket.result(socket.dispatches[0]!, { data })
    expect(await read).toEqual(data)
    expect(socket.dispatches).toHaveLength(1)
  } finally { release() }
})

for (const revision of [3, 2]) {
  test.each([
    { first: undefined, second: "work_api", valid: true },
    { first: "work_web", second: "work_api", valid: true },
    { first: undefined, second: undefined, valid: false },
    { first: "work_web", second: "work_web", valid: false },
  ])(`decision key scope at revisions 3 and ${revision}: %j`, async ({ first, second, valid }) => {
    const { wire, client, queries, release } = fixture()
    try {
      const options = queries.projectContinuity(scope, true, project)
      const read = client.fetchQuery(options)
      const socket = wire.sockets[0]!
      const dispatch = socket.dispatches[0]!
      expect(dispatch.operation.operationId).toBe(6009)
      expect(requestView(dispatch).input).toEqual({ groupID: project.id })
      const data: CoordinationContinuity = {
        ...snapshot,
        outcomes: ["work_web", "work_api"].map((workID) => ({ workID, kind: "assignment", objective: `Verify ${workID}`, acceptance: "Tests pass", priority: 1, revision: 4, state: "review", occurrence: 1, dependsOnTaskIDs: [] })),
        decisions: [
          { key: "release_sequence", value: "Web first", revision: 3, supersedes: 2, ...(first && { workID: first }) },
          { key: "release_sequence", value: "API first", revision, supersedes: revision - 1, ...(second && { workID: second }) },
          { key: "destination", value: "Local", revision: 3, supersedes: 2, ...(second && { workID: second }) },
        ],
      }
      socket.result(dispatch, { data })
      const result = await read.catch((error: unknown) => error)
      expect(socket.dispatches).toHaveLength(1)
      const cached = client.getQueryData<CoordinationContinuity>(options.queryKey)
      if (valid) {
        expect(result).toEqual(data)
        expect(cached).toEqual(data)
      } else {
        expect(cached).toBeUndefined()
        expect(result).toBeInstanceOf(Error)
        expect(result).toMatchObject({ message: expect.stringContaining("Project publication") })
      }
    } finally { release() }
  })
}

test.each([
  { groupID: "cgrp_other" }, { masterSessionID: "ses_other" }, { groupRevision: 5 }, { active: true }, { changed: false },
])("a publication for a different revision, Project or Master never settles the selected Home: %j", async (mismatch) => {
  const { wire, client, queries, release } = fixture()
  try {
    const options = queries.projectContinuity(scope, true, project)
    const read = client.fetchQuery(options)
    const socket = wire.sockets[0]!
    socket.result(socket.dispatches[0]!, { data: { ...snapshot, ...mismatch } })
    const error: unknown = await read.catch((reason: unknown) => reason)
    expect(error).toBeInstanceOf(Error)
    if (!(error instanceof Error)) throw new Error("A mismatched publication settled successfully")
    expect(error.message).toContain("Project publication")
    expect(client.getQueryData(options.queryKey)).toBeUndefined()
  } finally { release() }
})

test("projection ownership distinguishes device, authority generation, Project, Master, revision and activation", () => {
  const { queries, release } = fixture()
  try {
    const options = queries.projectContinuity(scope, true, project)
    const changed: readonly (readonly [QueryScope, typeof project])[] = [
      [{ ...scope, deviceID: "dev_other" }, project], [{ ...scope, generation: 13 }, project],
      [scope, { ...project, id: "cgrp_other" }], [scope, { ...project, revision: 5 }],
      [scope, { ...project, master: { sessionID: "ses_other" } }], [scope, { ...project, active: true }],
    ]
    for (const [owner, target] of changed) expect(queries.projectContinuity(owner, true, target).queryKey).not.toEqual(options.queryKey)
    expect(queries.projectContinuity(scope, false, project).enabled).toBe(false)
  } finally { release() }
})
