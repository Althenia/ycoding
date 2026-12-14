---
type: Architecture
title: Language Servers
description: YCoding starts language servers lazily per Location and workspace root, serves them through the permission-checked lsp tool, and appends new diagnostics to write, edit and patch results.
tags:
- lsp
- language-server
- diagnostics
- permissions
sources:
- id: runtime-doc
  resource: repo:///docs/runtime.md
- id: config-doc
  resource: repo:///docs/configuration.md
- id: service
  resource: repo:///apps/core/src/lsp/service.rs
- id: catalog
  resource: repo:///apps/core/src/lsp/catalog.rs
- id: tool
  resource: repo:///apps/core/src/tools/builtin/lsp.rs
generated:
  by: agent:ycoding
  at: '2026-12-14T18:25:23Z'
verified: []
---


## Servers and configuration

YCoding ships a catalog of language servers for Rust, TypeScript and JavaScript, Python, Go, Java, C and C++, C#, Kotlin, Bash, HTML, CSS, JSON and YAML, and a server runs only when its executable is on `PATH`.[^catalog] The `lsp` configuration key is `false`, `true` or a record whose entries set `command`, `extensions`, `env`, `initialization` or `disabled`, and it can override a built-in server or define a new one.[^config-doc] Each server has an origin, `builtin`, `global` or `project`, taken from the document that defined it.[^catalog]

## Lifecycle

Servers start lazily on the first matching `lsp` call or file write, and one process serves one Location, workspace root, server ID, execution mode and launch fingerprint, shared by every Session in the Location.[^service][^runtime-doc] The service keeps at most eight servers and evicts the least recently used idle one, backs off 30 s after a failed start, restarts a crashed server on the next call after 1 s, 5 s and 15 s, and disables it after a fourth crash in five minutes until `restart` or Location close.[^service] Closing a Location shuts down its servers.[^runtime-doc]

A server that registers `workspace/didChangeWatchedFiles` releases its forwarding task on shutdown or connection loss, even if a caller retains the server.[^runtime-doc]

## Permissions

The `lsp` tool asserts `lsp` and `read` on the target file, starting a server asserts `lsp_server` on `<origin>:<command line>`, and a code action command asserts `lsp_command`.[^config-doc][^tool] Built-in defaults ask for `project:*` servers and for every command.[^config-doc] Rename and code-action edits pass the same checks as the `edit` tool before any file is written.[^tool]

## Diagnostics feedback and events

After a successful write, edit or patch, the result gains the diagnostics that are new since that Session last saw them for the changed files, within an 8 s budget.[^runtime-doc] Server state and diagnostic changes publish the live-only, payload-free `lsp.updated` event at most every 2 s.[^runtime-doc]

[^catalog]: repo:///apps/core/src/lsp/catalog.rs
[^config-doc]: repo:///docs/configuration.md
[^service]: repo:///apps/core/src/lsp/service.rs
[^runtime-doc]: repo:///docs/runtime.md
[^tool]: repo:///apps/core/src/tools/builtin/lsp.rs
