import { Catalog } from "@ycoding-ai/core/catalog"
import { CatalogModel } from "@ycoding-ai/core/model"
import { LocationAnnouncements } from "@ycoding-ai/core/location-announcements"
import { PluginSupervisor } from "@ycoding-ai/core/plugin/supervisor"
import { ServiceUnavailableError } from "@ycoding-ai/protocol/errors"
import { Effect } from "effect"
import { HttpApiBuilder } from "effect/unstable/httpapi"
import { Api } from "../api"
import { response } from "../location"

export const ModelHandler = HttpApiBuilder.group(Api, "server.model", (handlers) =>
  Effect.gen(function* () {
    return handlers
      .handle(
        "model.profileLimits",
        Effect.fn(function* () {
          yield* LocationAnnouncements.read("catalog")
          const catalog = yield* Catalog.Service
          return yield* response(Catalog.profileLimits(catalog))
        }),
      )
      .handle(
        "model.list",
        Effect.fn(function* () {
          yield* LocationAnnouncements.read("catalog")
          const catalog = yield* Catalog.Service
          return yield* response(catalog.model.available())
        }),
      )
      .handle(
        "model.default",
        Effect.fn(function* () {
          const plugins = yield* PluginSupervisor.Service
          yield* plugins.flush.pipe(
            Effect.timeoutOrElse({
              duration: "5 seconds",
              orElse: () =>
                Effect.fail(
                  new ServiceUnavailableError({
                    message: "Model catalog initialization timed out",
                    service: "model.catalog",
                  }),
                ),
            }),
          )
          yield* LocationAnnouncements.read("catalog")
          const catalog = yield* Catalog.Service
          return yield* response(
            Effect.gen(function* () {
              const model = yield* catalog.model.default()
              if (!model) return undefined
              const selection = yield* catalog.model.defaultSelection()
              return {
                ...model,
                selection: selection ?? CatalogModel.Ref.make({ providerID: model.providerID, id: model.id }),
              }
            }),
          )
        }),
      )
  }),
)
