#!/usr/bin/env bun

import { runPrivateEntry } from "./private-entry"

if (!await runPrivateEntry()) {
  const { InstallationVersion } = await import("./version")
  const { Commands } = await import("./commands/commands")
  const { Runtime } = await import("./framework/runtime")
  const { main } = await import("./main")

  const handlers = Runtime.handlers(Commands, {
    "desktop-host": () => import("./commands/handlers/desktop-host"),
    "desktop-client": () => import("./commands/handlers/desktop-client"),
    "desktop-bridge": () => import("./commands/handlers/desktop-bridge"),
    decision: {
      list: () => import("./commands/handlers/decision/list"),
      watch: () => import("./commands/handlers/decision/watch"),
    },
    coordination: () => import("./commands/handlers/coordination"),
    dots: {
      attach: () => import("./commands/handlers/dots/attach"),
      detach: () => import("./commands/handlers/dots/detach"),
      remove: () => import("./commands/handlers/dots/remove"),
      threads: () => import("./commands/handlers/dots/threads"),
      tasks: () => import("./commands/handlers/dots/tasks"),
      read: () => import("./commands/handlers/dots/read"),
      send: () => import("./commands/handlers/dots/send"),
      interrupt: () => import("./commands/handlers/dots/interrupt"),
      resume: () => import("./commands/handlers/dots/resume"),
      requests: () => import("./commands/handlers/dots/requests"),
      respond: () => import("./commands/handlers/dots/respond"),
    },
    $: () => import("./commands/handlers/default"),
    api: () => import("./commands/handlers/api"),
    auth: {
      connect: () => import("./commands/handlers/auth/connect"),
    },
    debug: {
      agents: () => import("./commands/handlers/debug/agents"),
    },
    console: {
      login: () => import("./commands/handlers/console/login"),
    },
    mcp: {
      serve: () => import("./commands/handlers/mcp/serve"),
      list: () => import("./commands/handlers/mcp/list"),
      add: () => import("./commands/handlers/mcp/add"),
      auth: () => import("./commands/handlers/mcp/auth"),
      logout: () => import("./commands/handlers/mcp/logout"),
    },
    plugin: {
      list: () => import("./commands/handlers/plugin/list"),
    },
    mini: () => import("./commands/handlers/mini"),
    run: () => import("./commands/handlers/run"),
    update: () => import("./commands/handlers/update"),
    meeting: () => import("./commands/handlers/meeting"),
    pair: () => import("./commands/handlers/pair"),
    remote: {
      attachment: () => import("./commands/handlers/remote/attachment"),
      enroll: () => import("./commands/handlers/remote/enroll"),
      connect: () => import("./commands/handlers/remote/connect"),
      disconnect: () => import("./commands/handlers/remote/disconnect"),
      status: () => import("./commands/handlers/remote/status"),
      sessions: () => import("./commands/handlers/remote/sessions"),
    },
    "keep-awake": {
      setup: () => import("./commands/handlers/keep-awake/setup"),
    },
    service: {
      start: () => import("./commands/handlers/service/start"),
      restart: () => import("./commands/handlers/service/restart"),
      status: () => import("./commands/handlers/service/status"),
      stop: () => import("./commands/handlers/service/stop"),
      get: () => import("./commands/handlers/service/get"),
      set: () => import("./commands/handlers/service/set"),
      unset: () => import("./commands/handlers/service/unset"),
    },
    serve: () => import("./commands/handlers/serve"),
  })

  main(Runtime.run(Commands, handlers, { version: InstallationVersion }))
}
