export * as Provider from "./provider.js"

import { Effect, Schema } from "effect"
import { Integration } from "./integration.js"
import { optional, statics } from "./schema.js"

export const ID = Schema.String.pipe(
  Schema.brand("Provider.ID"),
  statics((schema) => ({
    opencode: schema.make("opencode"), // YCODING_EXTERNAL_OPENCODE: external provider ID
    anthropic: schema.make("anthropic"),
    openai: schema.make("openai"),
    google: schema.make("google"),
    googleVertex: schema.make("google-vertex"),
    githubCopilot: schema.make("github-copilot"),
    amazonBedrock: schema.make("amazon-bedrock"),
    azure: schema.make("azure"),
    openrouter: schema.make("openrouter"),
    mistral: schema.make("mistral"),
    gitlab: schema.make("gitlab"),
  })),
)
export type ID = typeof ID.Type

export function isRetiredID(id: string) {
  const normalized = id.toLowerCase()
  return normalized === "muse" || (normalized === "antigravity" && id !== "antigravity")
}

export function isRetiredRouteID(id: string) {
  const normalized = id.toLowerCase()
  return normalized === "antigravity" || normalized === "muse"
}

export interface IntegrationRef extends Schema.Schema.Type<typeof IntegrationRef> {}
export const IntegrationRef = Schema.Struct({ providerID: ID, integrationID: Integration.ID }).annotate({ identifier: "Provider.IntegrationRef" })

export const Package = Schema.String
export type Package = typeof Package.Type

export const Overlays = {
  settings: Schema.Record(Schema.String, Schema.Json).pipe(optional),
  headers: Schema.Record(Schema.String, Schema.String).pipe(optional),
  body: Schema.Record(Schema.String, Schema.Json).pipe(optional),
}

export const Settings = Schema.Record(Schema.String, Schema.Json).annotate({ identifier: "Provider.Settings" })
export type Settings = typeof Settings.Type

export interface Request extends Schema.Schema.Type<typeof Request> {}
export const Request = Schema.Struct({
  settings: Settings.pipe(Schema.withConstructorDefault(Effect.succeed({}))),
  headers: Schema.Record(Schema.String, Schema.String),
  body: Schema.Record(Schema.String, Schema.Json),
}).annotate({ identifier: "Provider.Request" })

export interface Info extends Schema.Schema.Type<typeof Info> {}
export const Info = Schema.Struct({
  id: ID,
  integrationID: Integration.ID.pipe(optional),
  name: Schema.String,
  disabled: Schema.Boolean.pipe(optional),
  package: Package,
  ...Overlays,
})
  .annotate({ identifier: "Provider.Info" })
  .pipe(
    statics(() => ({
      empty: (id: ID): Info => ({ id, name: id, package: "" }),
    })),
  )
