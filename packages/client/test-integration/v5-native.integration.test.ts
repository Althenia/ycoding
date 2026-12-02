import { expect, test } from "bun:test"
import { create, encodeStrict, health_get_ResultSchema } from "@ycoding-ai/protocol/v5"
import { MOQ_SUBPROTOCOL } from "@ycoding-ai/protocol/v5/moq"
import { make } from "../src/v5/index.js"
import { ScriptedPeer } from "../test/fixture/v5-peer.js"

test("REQ-WIRE-002/006 native Bun WebSocket carries authenticated MoQ frames", async () => {
  const peer = new ScriptedPeer()
  const upgrades: { path: string; authorization: string | null; protocol: string | null }[] = []
  peer.onRequest = (dispatch) =>
    peer.result(dispatch, {
      typeName: health_get_ResultSchema.typeName,
      payload: encodeStrict(
        health_get_ResultSchema,
        create(health_get_ResultSchema, {
          data: {
            healthy: true,
            version: { encoding: { case: "utf8", value: "fixture" } },
            pid: 1n,
            sourceEpoch: { encoding: { case: "utf8", value: "source-1" } },
          },
        }),
      ),
    })
  const server = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    fetch(request, server) {
      upgrades.push({
        path: new URL(request.url).pathname,
        authorization: request.headers.get("authorization"),
        protocol: request.headers.get("sec-websocket-protocol"),
      })
      if (request.headers.get("authorization") !== "Basic Zml4dHVyZS1vd25lcjo=")
        return new Response(null, { status: 401 })
      if (server.upgrade(request, { headers: { "Sec-WebSocket-Protocol": MOQ_SUBPROTOCOL } })) return
      return new Response(null, { status: 400 })
    },
    websocket: {
      open(socket) {
        peer.socket.transmit = (bytes) => {
          socket.send(bytes)
        }
        peer.start()
      },
      message(_socket, data) {
        if (typeof data === "string") throw new Error("Expected binary WebSocket frame")
        peer.accept(data)
      },
    },
  })
  const client = make({
    endpoint: {
      url: `http://127.0.0.1:${server.port}`,
      auth: { type: "basic", username: "fixture-owner", password: "" },
    },
  })
  try {
    expect(await client.health.get()).toEqual({ healthy: true, version: "fixture", pid: 1, sourceEpoch: "source-1" })
    expect(upgrades).toEqual([
      { path: "/moq/v5/local", authorization: "Basic Zml4dHVyZS1vd25lcjo=", protocol: MOQ_SUBPROTOCOL },
    ])
  } finally {
    client.transport.close()
    await server.stop(true)
  }
})

test("native Bun WebSocket fails a handshake that selects another subprotocol without sending", async () => {
  const messages: unknown[] = []
  const server = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    fetch(request, server) {
      if (server.upgrade(request, { headers: { "Sec-WebSocket-Protocol": "qmux-01.moqt-15" } })) return
      return new Response(null, { status: 400 })
    },
    websocket: {
      message(_socket, data) {
        messages.push(data)
      },
    },
  })
  const client = make({ endpoint: { url: `http://127.0.0.1:${server.port}` } })
  try {
    expect(await client.health.get().catch((error: unknown) => error)).toMatchObject({
      status: "unsent",
    })
    expect(client.transport.state).toBe("closed")
    expect(messages).toEqual([])
  } finally {
    client.transport.close()
    await server.stop(true)
  }
})
