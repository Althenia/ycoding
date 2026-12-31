import { expect, test } from "bun:test"
import { ScalarType } from "@bufbuild/protobuf"
import { FeatureSet_FieldPresence, FieldDescriptorProto_Label } from "@bufbuild/protobuf/wkt"
import { messages } from "../src/protocol/generated/v5/contract"
import { parseClientMessage, remoteOperationAccess, remotePayloadCodecs } from "../src/remote/index"
import { prepareRemoteRequest, readWireMessage, writeWireMessage } from "../src/remote/wire"
import {
  FeatureValue_Report_rowsSchema, FeatureValue_RowSchema, FeatureValue_Row_armsSchema, FeatureValue_Row_trendSchema,
  UsageDashboard_ReadySchema, decodeCompatible, encodeStrict,
} from "../src/protocol/v5/index"

test("feature comparison uses the existing machine dashboard read without a filter or Location override", () => {
  const operation = "usage.dashboard"
  const request = prepareRemoteRequest(operation, { input: {} })
  expect(remoteOperationAccess[operation]).toBe("read")
  expect(request.scope.target.case).toBe("machine")
  expect(readWireMessage(request.codec.request.schema, request.codec.request.decode(request.payload))).toEqual({ payload: {} })
  const parse = (input: unknown) => parseClientMessage(JSON.stringify({ type: "request", id: crypto.randomUUID(), operation, input }))
  expect(parse({}).ok).toBe(true)
  expect(parse({ features: {} }).ok).toBe(false)
  expect(parse({ scope: "location" }).ok).toBe(false)
})

test("v5 exposes feature evidence only on a ready dashboard and preserves empty rows, arms and trends", () => {
  const result = remotePayloadCodecs.get("usage.dashboard")!.result.schema
  const dashboard = result.fields.find((field) => field.name === "data")!.message!
  const branches = dashboard.fields.flatMap((field) => field.message?.fields.some((item) => item.name === "features") ? [field.message.typeName] : [])
  expect(branches).toEqual([UsageDashboard_ReadySchema.typeName])
  for (const schema of [FeatureValue_Report_rowsSchema, FeatureValue_Row_armsSchema, FeatureValue_Row_trendSchema]) {
    const encoded = encodeStrict(schema, writeWireMessage(schema, []))
    expect(readWireMessage(schema, decodeCompatible(schema, encoded))).toEqual([])
  }
})

test("ready feature rows carry independent optional cache read and write doubles, even without token usage", () => {
  const features = UsageDashboard_ReadySchema.fields.find((field) => field.name === "features")!.message!
  const rows = features.fields.find((field) => field.name === "rows")!.message!
  const row = rows.fields.find((field) => field.name === "items")!.message!
  expect(row.typeName).toBe(FeatureValue_RowSchema.typeName)
  const fields = messages["ycoding.v5.FeatureValue_Row"].fields
  for (const [name, tag] of [["cacheReadTokens", 46], ["cacheWriteTokens", 47]] as const) {
    const descriptor = row.fields.find((field) => field.number === tag)
    expect(descriptor?.name).toBe(name)
    expect(descriptor?.fieldKind).toBe("scalar")
    expect(descriptor?.scalar).toBe(ScalarType.DOUBLE)
    expect(descriptor?.proto.label).toBe(FieldDescriptorProto_Label.OPTIONAL)
    expect(descriptor?.presence).toBe(FeatureSet_FieldPresence.EXPLICIT)
    expect(Object.hasOwn(descriptor!.proto, "defaultValue")).toBe(false)
    expect(descriptor?.oneof).toBeUndefined()
    expect(fields.find((field) => field.name === name)).toMatchObject({ tag, type: ScalarType.DOUBLE, required: false, repeated: false, target: "" })
  }
  for (const name of ["tokens", "reported"]) expect(fields.find((field) => field.name === name)?.required).toBe(false)
})
