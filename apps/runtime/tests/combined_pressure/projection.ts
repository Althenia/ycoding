import { strict } from "node:assert"
import { FrameSchema, PublicEventSchema, decodeStrict } from "../../../shared/src/protocol/v5/index"
import { decodeRemoteEvent } from "../../../shared/src/remote/client"
import { readWireMessage } from "../../../shared/src/remote/wire"
import { applySessionEvent, createSessionView, visibleTranscriptMessages } from "../../../web/src/remote/projection"

const bytes = await Bun.stdin.bytes()
const data = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength)
function* records() {
  for (let offset = 0; offset < bytes.length;) {
    const length = data.getUint32(offset, true)
    const frame = decodeStrict(FrameSchema, bytes.subarray(offset + 4, offset + 4 + length))
    strict(frame.body.case === "eventBatch")
    yield* frame.body.value.events
    offset += 4 + length
  }
}
const view = Array.from(records()).reduce((view, record, index) => {
  strict(record.event && record.event.typeName === PublicEventSchema.typeName)
  strict.equal(record.durable?.aggregateId, view.id)
  strict.equal(record.durable?.sequence, BigInt(index))
  const event = readWireMessage(PublicEventSchema, decodeRemoteEvent(record.event))
  return applySessionEvent(view, event, Number(record.createdMs))
}, createSessionView("ses_pressure_pulse"))
const visible = visibleTranscriptMessages(view.messages)
strict.equal(view.messages.length, Number(process.argv[2]))
strict.equal(visible.length, Number(process.argv[2]))
visible.forEach((row, i) => {
  strict(row.kind === "synthetic")
  strict.equal(row.description, `Pressure pulse ${i}`)
  strict.equal(row.text, `pulse-${i} ${"p".repeat(640)}`)
})
console.error(`web projection: ${visible.length} ordered visible pulses`)
