import { expect, test } from "bun:test"
import { fillWindow, fixtureSourceEpoch, transportFixture } from "../../web/test/wire-peer"
import { createRelayConnection, PeerRole, ReservationBudget, WireLimit } from "../src/remote/index"

const model = { model: { providerID: "fixture", id: "small", variant: "high" } }
const intent = [
  ["session.switchModel", model],
  ["session.switchAgent", { agent: "reviewer" }],
  ["session.prompt", { text: "hello" }],
  ["session.command", { command: "build", arguments: "" }],
  ["session.pending.edit", { messageID: "msg_1", expectedRevision: 0, text: "new" }],
  ["session.pending.steer", { messageID: "msg_1" }],
  ["session.pending.remove", { messageID: "msg_1" }],
] as const
const decisions = [
  ["session.permission.reply", { requestID: "per_1", reply: "once" }],
  ["session.guardrail.request.reply", { requestID: "grq_1", reply: "reject" }],
  ["session.guardrail.request.cancel", { requestID: "grq_1" }],
  ["session.guardrail.request.retry", { requestID: "grq_1" }],
  ["session.form.reply", { formID: "frm_1", answer: { q0: "yes" } }],
  ["session.form.cancel", { formID: "frm_1" }],
  ["session.review.decide", { itemID: "rvw_1", decision: { kind: "recovery", choice: "stop" } }],
  ["session.autonomy.set", { goal: "finish", generation: 1 }],
  ["session.autonomy.set", { answers: "manual" }],
  ["session.subagent.answer", { childID: "ses_child", questionID: "qst_1", text: "yes" }],
  ["session.interrupt", {}],
  ["session.interaction.resume", { generation: "gen_1" }],
  ["session.interaction.stop", { generation: "gen_1" }],
  ["session.subagent.cancel", { childID: "ses_child" }],
  ["session.team.shell.kill", { shellID: "sh_1" }],
  ["session.interaction.control", { generation: "gen_1", action: "pause" }],
] as const
const full = { status: "unavailable", reason: "in-flight-limit" }
const sessionID = "ses_a"

test("decision-first admission still leaves the shared pool available, and settlement restores a slot", async () => {
  const f = transportFixture()
  const socket = f.sockets[0]!
  try {
    for (let i = 0; i < 4; i++) void f.transport.request("session.interrupt", { sessionID })
    for (let i = 0; i < 4; i++) void f.transport.request("session.prompt", { sessionID, input: { text: "hello" } })
    for (let i = 0; i < 24; i++) void f.transport.request("session.list")
    expect(socket.dispatches).toHaveLength(32)
    void f.transport.request("session.list")
    void f.transport.request("session.interrupt", { sessionID })
    expect(socket.dispatches).toHaveLength(32)
    socket.result(socket.dispatches[0]!, { data: {} })
    expect(socket.dispatches).toHaveLength(33)
    expect(socket.dispatches.at(-1)?.operation.diagnosticName).toBe("session.interrupt")
  } finally { f.transport.close() }
})

test("a form answer shares its Session mutation lane, and ordinary writes keep their turn", async () => {
  const f = transportFixture()
  const socket = f.sockets[0]!
  try {
    const offset = WireLimit.CLIENT_RATE - 4
    await fillWindow(f, offset)
    void f.transport.request("session.pin", { sessionID })
    void f.transport.request("session.form.reply", { sessionID, input: { formID: "frm_1", answer: { q0: "a" } } })
    for (let i = 0; i < 6; i++) void f.transport.request("session.list")
    f.advance(WireLimit.RATE_WINDOW_MS * 1.25)
    expect(socket.requests().slice(offset).map((r) => r.operation))
      .toEqual(["session.pin", "session.form.reply", ...Array(6).fill("session.list")])
  } finally { f.transport.close() }
})

test("project delete overtakes stalled ordinary work and a retry is sent once more", async () => {
  const f = transportFixture()
  const socket = f.sockets[0]!
  try {
    const ordinary = Array.from({ length: 24 }, () => f.transport.request("session.list"))
    const waiting = f.transport.request("session.permission.list", { sessionID })
    expect(socket.dispatches).toHaveLength(24)
    const sent = () => socket.requests().map((r) => r.operation).filter((name) => name === "coordination.delete")
    const remove = f.transport.request("coordination.delete", { input: { groupID: "cgrp_1" } })
    expect(sent()).toEqual(["coordination.delete"])
    socket.result(socket.dispatches.at(-1)!, { data: {} })
    expect((await remove).status).toBe("ok")
    void f.transport.request("coordination.delete", { input: { groupID: "cgrp_1" } })
    expect(sent()).toEqual(["coordination.delete", "coordination.delete"])
    expect([...ordinary, waiting].map((pending) => Bun.peek.status(pending))).toEqual(Array(25).fill("pending"))
  } finally { f.transport.close() }
})

for (const [index, [operation, input]] of decisions.entries()) {
  test(`ordinary and intent saturation leave a slot for ${operation}`, async () => {
    const f = transportFixture()
    const socket = f.sockets[0]!
    try {
      for (let i = 0; i < 24; i++) void f.transport.request("session.list")
      const extra = f.transport.request("session.permission.list", { sessionID })
      expect(socket.dispatches).toHaveLength(24)
      for (let i = 0; i < 4; i++) {
        const [name, payload] = intent[(index + i) % intent.length]!
        void f.transport.request(name, { sessionID: `ses_intent_${i}`, input: payload })
      }
      expect(socket.dispatches).toHaveLength(28)
      const overflow = f.transport.request("session.switchModel", { sessionID, input: model })
      expect(socket.dispatches).toHaveLength(28)
      for (let i = 0; i < 3; i++) void f.transport.request("session.interrupt", { sessionID })
      const write = f.transport.request(operation, { sessionID, input })
      expect(socket.dispatches).toHaveLength(32)
      expect(socket.dispatches.at(-1)?.operation.diagnosticName).toBe(operation)
      const last = f.transport.request("session.interrupt", { sessionID })
      expect(socket.dispatches).toHaveLength(32)
      socket.drop(1012, "restart")
      expect((await write).status).toBe("unknown")
      for (const waiting of [extra, overflow, last]) expect(await waiting).toEqual({ status: "unavailable", reason: "connection-changed" })
      f.advance(2)
      f.sockets[1]!.open()
      expect(f.sockets[1]!.requests()).toEqual([])
    } finally { f.transport.close() }
  })
}

for (const mode of ["legacy", "tracks"] as const) {
  test(`paced ${mode} writes serve ordinary and intent after four decisions and keep dependent prompts behind model changes`, async () => {
    const f = transportFixture({ mode })
    const socket = f.sockets[0]!
    try {
      const offset = WireLimit.CLIENT_RATE - 4
      await fillWindow(f, offset)
      void f.transport.request("session.list")
      void f.transport.request("session.switchModel", { sessionID, input: model })
      void f.transport.request("session.prompt", { sessionID, input: { text: "send" } })
      void f.transport.request("session.interrupt", { sessionID })
      for (let i = 0; i < 6; i++) void f.transport.request("session.interrupt", { sessionID: `ses_${i}` })
      expect(socket.dispatches).toHaveLength(offset)
      f.advance(WireLimit.RATE_WINDOW_MS)
      expect(socket.requests().slice(offset).map((r) => r.operation)).toEqual(Array(3).fill("session.interrupt"))
      f.advance(WireLimit.RATE_WINDOW_MS / 4)
      expect(socket.requests().slice(offset).filter((r) => r.sessionID === sessionID).map((r) => r.operation))
        .toEqual(["session.interrupt", "session.switchModel"])
      socket.result(socket.dispatches.find((d) => d.operation.diagnosticName === "session.switchModel")!, { data: {} })
      const sent = socket.requests().slice(offset)
      expect(sent.slice(0, 9).map((r) => r.operation)).toEqual([
        ...Array(7).fill("session.interrupt"), "session.switchModel", "session.list",
      ])
      expect(sent.filter((r) => r.sessionID === sessionID).map((r) => r.operation))
        .toEqual(["session.interrupt", "session.switchModel", "session.prompt"])
      expect(sent).toHaveLength(10)
    } finally { f.transport.close() }
  })
}

for (const outcome of ["ok", "rejected", "timeout", "lost"] as const) {
  test(`model ${outcome} fences concurrent same-Session sends but not a sibling`, async () => {
    const f = transportFixture({ admit: () => true })
    const socket = f.sockets[0]!
    try {
      const switching = f.transport.request("session.switchModel", { sessionID, input: model, timeoutMs: 20 })
      const prompt = f.transport.request("session.prompt", { sessionID, input: { text: "send" } })
      void f.transport.request("session.command", { sessionID: "ses_other", input: { command: "build", arguments: "" } })
      expect(socket.requests().map((r) => r.operation)).toEqual(["session.switchModel", "session.command"])
      if (outcome === "ok") {
        socket.result(socket.dispatches[0]!, { data: {} })
        expect((await switching).status).toBe("ok")
        expect(socket.requests().map((r) => r.operation)).toEqual(["session.switchModel", "session.command", "session.prompt"])
        return
      }
      if (outcome === "rejected") socket.error(socket.dispatches[0]!, "ycoding.v5.ModelSwitchBlockedError", {
        _tag: "ModelSwitchBlockedError", status: "blocked", reason: "context-window-exceeded",
        currentModel: { providerID: "fixture", id: "large" }, targetModel: model.model,
        currentContextTokens: 9000, targetSafeInputTokens: 8000, requiredReductionTokens: 1000,
      })
      if (outcome === "timeout") f.advance(21)
      socket.drop(1012, "restart")
      f.advance(2)
      f.sockets[1]!.open()
      expect((await switching).status).toBe(outcome === "rejected" ? "failed" : "unknown")
      expect(["unavailable", "failed"]).toContain((await prompt).status)
      expect(f.sockets.flatMap((s) => s.requests().map((r) => r.operation))).toEqual(["session.switchModel", "session.command"])
    } finally { f.transport.close() }
  })
}

test("large paced prompts leave byte capacity for a decision without dropping the admitted prompt", async () => {
  const f = transportFixture()
  const socket = f.sockets[0]!
  try {
    const offset = WireLimit.CLIENT_RATE - 4
    await fillWindow(f, offset)
    const input = { text: "x".repeat(64_900) }
    void f.transport.request("session.prompt", { sessionID, input })
    void f.transport.request("session.prompt", { sessionID, input })
    void f.transport.request("session.interrupt", { sessionID: "ses_other" })
    expect(socket.dispatches).toHaveLength(offset)
    f.advance(WireLimit.RATE_WINDOW_MS)
    expect(socket.requests().slice(offset).map((r) => r.operation)).toEqual(["session.interrupt", "session.prompt", "session.prompt"])
    expect(socket.closes).toEqual([])
  } finally { f.transport.close() }
})

test("interrupt bypasses a held command and is not replayed after cancellation or confirmation", async () => {
  const f = transportFixture()
  const socket = f.sockets[0]!
  try {
    const controller = new AbortController()
    void f.transport.request("session.switchAgent", { sessionID, input: { agent: "reviewer" } })
    const command = f.transport.request("session.command", { sessionID, input: { command: "build", arguments: "" }, signal: controller.signal })
    void f.transport.request("session.interrupt", { sessionID })
    expect(socket.requests().map((r) => r.operation)).toEqual(["session.switchAgent", "session.interrupt"])
    controller.abort()
    expect(await command).toEqual({ status: "unavailable", reason: "cancelled" })
    expect(socket.requests().map((r) => r.operation)).toEqual(["session.switchAgent", "session.interrupt"])
    socket.result(socket.dispatches[0]!, { data: {} })
    expect(socket.dispatches).toHaveLength(2)
  } finally { f.transport.close() }
})

test("a paced write expires unsent; a lost acknowledgement stays unknown and local-only answers stay forbidden", async () => {
  const f = transportFixture({ admit: () => true })
  try {
    expect(await f.transport.request("session.question.reply", { sessionID })).toMatchObject({ status: "failed", error: { code: "unknown_operation" } })
    await fillWindow(f, WireLimit.CLIENT_RATE - 5)
    const sent = f.transport.request("session.interrupt", { sessionID, timeoutMs: 10 })
    const waiting = f.transport.request("session.switchModel", { sessionID, input: model, timeoutMs: 10 })
    f.advance(11)
    expect((await waiting).status).toBe("failed")
    expect((await sent).status).toBe("unknown")
    f.sockets[0]!.drop(1012, "restart")
    f.advance(2)
    f.sockets[1]!.open()
    f.advance(WireLimit.RATE_WINDOW_MS)
    expect(f.sockets.flatMap((s) => s.requests().map((r) => r.operation)).filter((op) => op !== "session.list"))
      .toEqual(["session.interrupt"])
  } finally { f.transport.close() }
})

test("independent same-Session decisions bypass switch-fenced prompts and saturated ordinary writes", async () => {
  const f = transportFixture()
  const socket = f.sockets[0]!
  try {
    void f.transport.request("session.switchModel", { sessionID, input: model })
    void f.transport.request("session.prompt", { sessionID, input: { text: "waiting" } })
    void f.transport.request("session.interrupt", { sessionID })
    void f.transport.request("session.permission.reply", { sessionID, input: { requestID: "per_1", reply: "once" } })
    void f.transport.request("session.review.decide", { sessionID, input: { itemID: "rvw_1", decision: { kind: "recovery", choice: "stop" } } })
    void f.transport.request("session.interaction.stop", { sessionID, input: { generation: "gen_1" } })
    expect(socket.requests().map((r) => r.operation)).toEqual([
      "session.switchModel",
      "session.interrupt",
      "session.permission.reply",
      "session.review.decide",
      "session.interaction.stop",
    ])
  } finally { f.transport.close() }

  const saturated = transportFixture()
  const satSocket = saturated.sockets[0]!
  try {
    for (let i = 0; i < 24; i++) void saturated.transport.request("session.list")
    const pin = saturated.transport.request("session.pin", { sessionID })
    expect(satSocket.dispatches).toHaveLength(24)
    void saturated.transport.request("session.permission.reply", { sessionID, input: { requestID: "per_1", reply: "once" } })
    expect(satSocket.dispatches).toHaveLength(25)
    expect(Bun.peek.status(pin)).toBe("pending")
    expect(satSocket.dispatches.at(-1)?.operation.diagnosticName).toBe("session.permission.reply")
  } finally { saturated.transport.close() }
})

test("session.autonomy.set is a top-priority decision and interrupt/remove bypass blocked same-Session decisions", async () => {
  const { independentSessionDecision, requestPriority, RequestTurns } = await import(
    "../src/protocol/v5/connection/request-priority"
  )
  expect(requestPriority("session.autonomy.set")).toBe("decision")
  expect(independentSessionDecision("session.autonomy.set")).toBe(true)

  const turns = new RequestTurns()
  for (let i = 0; i < 8; i++) turns.record("decision")
  expect(turns.rank("decision")).toBeLessThan(turns.rank("ordinary"))
  expect(turns.rank("decision")).toBeLessThan(turns.rank("intent"))

  const f = transportFixture()
  const socket = f.sockets[0]!
  try {
    const offset = WireLimit.CLIENT_RATE - 4
    await fillWindow(f, offset)
    const filler = "x".repeat(64_000)
    void f.transport.request("session.subagent.answer", {
      sessionID: "ses_fill_1",
      input: { childID: "ses_child_1", questionID: "qst_1", text: filler },
    })
    void f.transport.request("session.subagent.answer", {
      sessionID: "ses_fill_2",
      input: { childID: "ses_child_2", questionID: "qst_2", text: filler },
    })
    void f.transport.request("session.subagent.answer", {
      sessionID,
      input: { childID: "ses_child", questionID: "qst_3", text: "x".repeat(8_000) },
    })
    void f.transport.request("session.interrupt", { sessionID })
    void f.transport.request("session.remove", { sessionID })
    f.advance(WireLimit.RATE_WINDOW_MS)
    f.advance(WireLimit.RATE_WINDOW_MS / 4)
    const sent = socket
      .requests()
      .slice(offset)
      .filter((r) => r.sessionID === sessionID)
      .map((r) => r.operation)
    expect(sent).toEqual(["session.interrupt", "session.remove", "session.subagent.answer"])
  } finally { f.transport.close() }
})

test("ordinary pending reads opt into revisions and keep old results without an edit affordance", async () => {
  const f = transportFixture()
  const socket = f.sockets[0]!
  try {
    const read = f.transport.request("session.pending.list", { sessionID })
    expect(socket.requests().at(-1)).toMatchObject({ operation: "session.pending.list", sessionID, input: { includeEditRevision: true } })
    const value = { data: [{ id: "msg_1", sessionID, type: "user", admittedSeq: 1, timeCreated: 1, delivery: "queue", data: { text: "before" } }] }
    socket.result(socket.dispatches.at(-1)!, value)
    expect(await read).toEqual({ status: "ok", value })
  } finally { f.transport.close() }
})

test("a queued edit occupies an intent slot once and a lost acknowledgement never becomes remove and resend", async () => {
  const f = transportFixture()
  const socket = f.sockets[0]!
  try {
    for (let i = 0; i < 24; i++) void f.transport.request("session.list")
    const input = { messageID: "msg_edit", expectedRevision: 0, text: "changed" }
    const edit = f.transport.request("session.pending.edit", { sessionID, input })
    expect(socket.requests().at(-1)).toMatchObject({ operation: "session.pending.edit", sessionID, input })
    socket.drop(1012, "restart")
    expect((await edit).status).toBe("unknown")
    f.advance(2)
    f.sockets[1]!.open()
    expect(f.sockets.flatMap((s) => s.requests().filter((r) => r.operation !== "session.list").map((r) => r.operation)))
      .toEqual(["session.pending.edit"])
  } finally { f.transport.close() }
})

test("a guarded interruption carries the exact run once and never downgrades to an ordinary interrupt", async () => {
  const input = { signalOnly: true, expectedExecutionID: "source:123" }
  const older = () => createRelayConnection(
    PeerRole.REMOTE_CLIENT, crypto.randomUUID(), fixtureSourceEpoch, 0, new ReservationBudget(32 * 1024 * 1024),
    () => "b".repeat(64),
  )
  for (const mismatch of [false, true]) {
    const f = transportFixture(mismatch ? { peerConnection: older } : {})
    const socket = f.sockets[0]!
    try {
      for (const invalid of [{ expectedExecutionID: "source:123" }, { ...input, signalOnly: false }, { ...input, expectedExecutionID: "" }, { ...input, expectedExecutionID: "x".repeat(129) }, { ...input, expectedExecutionID: 123 }]) {
        const denied = f.transport.request("session.interrupt", { sessionID, input: invalid })
        expect(socket.dispatches).toHaveLength(0)
        expect(await denied).toMatchObject({ status: "failed", error: { code: "invalid_message" } })
      }
      const request = f.transport.request("session.interrupt", { sessionID, input })
      if (mismatch) {
        expect(await request).toMatchObject({ status: "failed", error: { code: "invalid_message" } })
        expect(socket.dispatches).toHaveLength(0)
        const ordinary = f.transport.request("session.interrupt", { sessionID, input: { signalOnly: true } })
        expect(socket.requests()).toMatchObject([{ operation: "session.interrupt", sessionID, input: { signalOnly: true } }])
        socket.result(socket.dispatches[0]!, { data: {} })
        expect((await ordinary).status).toBe("ok")
        continue
      }
      expect(socket.requests()).toMatchObject([{ operation: "session.interrupt", sessionID, input }])
      socket.drop(1012, "restart")
      expect((await request).status).toBe("unknown")
      f.advance(2)
      f.sockets[1]!.open()
      expect(f.sockets.flatMap(peer => peer.requests())).toHaveLength(1)
    } finally { f.transport.close() }
  }
})

test("unsupported Remote capture never becomes a plain start and ordinary join stays usable", async () => {
  const older = () => createRelayConnection(
    PeerRole.REMOTE_CLIENT, crypto.randomUUID(), fixtureSourceEpoch, 0, new ReservationBudget(32 * 1024 * 1024),
    () => "b".repeat(64),
  )
  const workspaceID = "wsp_meeting"
  const choice = { capture_source: "meet-tab", include_mic: false }
  const room = {
    meeting_id: "room", session_id: "private", phase: "ready", mode: "listen", muted: false,
    speaking_enabled: false, speaking: false, revision: 1, dropped_audio_ms: 0,
  }
  for (const mismatch of [true, false]) {
    const f = transportFixture(mismatch ? { peerConnection: older } : {})
    const socket = f.sockets[0]!
    try {
      expect(f.transport.hasMatchingContract()).toBe(!mismatch)
      for (const [operation, input] of [
        ["meeting.start", { request_id: "offer", ...choice }],
        ["meeting.control", { request_id: "switch", meeting_id: "room", action: "capture", ...choice, capture_source: "system-audio" }],
        ["meeting.start", { request_id: "plain" }],
        ["meeting.join", { request_id: "join", meeting_id: "room", meet: "abc-defg-hij", speaking_enabled: false, include_mic: false }],
      ] as const) {
        const before = socket.dispatches.length
        const request = f.transport.request(operation, { workspaceID, input })
        const offer = "capture_source" in input
        if (mismatch && offer) {
          expect(socket.dispatches).toHaveLength(before)
          expect(await request).toMatchObject({ status: "failed", error: { code: "invalid_message" } })
          continue
        }
        expect(socket.dispatches).toHaveLength(before + 1)
        expect(socket.requests().at(-1)).toMatchObject({ operation, workspaceID, input })
        const value = offer ? { ...room, capture_state: "pending", source: input.capture_source, include_mic: false } : room
        socket.result(socket.dispatches.at(-1)!, value)
        expect(await request).toEqual({ status: "ok", value })
      }
    } finally { f.transport.close() }
  }
})

test("workspace capability opt-in preserves route choices with and without a revision", async () => {
  const f = transportFixture()
  const socket = f.sockets[0]!
  const workspaceID = "wsp_meeting"
  const input = { include_voice_routes: true }
  const choices = [{ provider: "openai", model: "fixture", label: "Voice", token: "a".repeat(64), selected: true }]
  try {
    for (const voice_routes of [{ choices }, { choices, revision: "b".repeat(64) }]) {
      const read = f.transport.request("meeting.capabilities", { workspaceID, input })
      expect(socket.requests().at(-1)).toMatchObject({ operation: "meeting.capabilities", workspaceID, input })
      const value = { enabled: true, configured: true, providers: ["openai"], voice_routes }
      socket.result(socket.dispatches.at(-1)!, value)
      expect(await read).toEqual({ status: "ok", value })
    }
  } finally { f.transport.close() }
})

test("a full waiting queue refuses at once, and what waited is sent exactly once", async () => {
  const f = transportFixture({ mode: "legacy", maxInFlight: 4 })
  const socket = f.sockets[0]!
  try {
    const burst = Array.from({ length: 8 }, () => f.transport.request("session.list"))
    expect(socket.dispatches).toHaveLength(4)
    expect(await f.transport.request("session.list")).toEqual(full)
    expect(socket.dispatches).toHaveLength(4)
    for (let i = 0; i < 8; i++) socket.result(socket.dispatches[i]!, { data: { data: [], cursor: {} } })
    expect((await Promise.all(burst)).map((outcome) => outcome.status)).toEqual(Array(8).fill("ok"))
    expect(socket.dispatches).toHaveLength(8)
  } finally { f.transport.close() }
})

test("a request whose time runs out while waiting was never sent, and says so", async () => {
  const f = transportFixture({ mode: "legacy", maxInFlight: 1 })
  const socket = f.sockets[0]!
  try {
    void f.transport.request("session.list")
    const waiting = f.transport.request("session.pin", { sessionID, timeoutMs: 10 })
    f.advance(11)
    expect(await waiting).toEqual({ status: "failed", error: { code: "timeout", message: "The request timed out before it was sent." } })
    socket.result(socket.dispatches[0]!, { data: { data: [], cursor: {} } })
    expect(socket.requests().map((r) => r.operation)).toEqual(["session.list"])
  } finally { f.transport.close() }
})

test("a decision goes at once when reads and ordinary writes fill the window and the waiting queue", async () => {
  const f = transportFixture()
  const socket = f.sockets[0]!
  try {
    for (let i = 0; i < 24; i++) void f.transport.request("session.list")
    for (let i = 0; i < 4; i++) void f.transport.request("session.prompt", { sessionID: `ses_sent_${i}`, input: { text: "hello" } })
    for (let i = 0; i < 2; i++) void f.transport.request("session.prompt", { sessionID: `ses_wait_${i}`, input: { text: "x".repeat(60_000) } })
    expect(socket.dispatches).toHaveLength(28)
    void f.transport.request("session.subagent.answer", { sessionID, input: { childID: "ses_child", questionID: "qst_1", text: "x".repeat(16_000) } })
    expect(socket.dispatches).toHaveLength(29)
    expect(socket.dispatches.at(-1)?.operation.diagnosticName).toBe("session.subagent.answer")
  } finally { f.transport.close() }
})
