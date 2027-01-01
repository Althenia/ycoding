import { expect, test } from "bun:test"
import { mkdtempSync, readFileSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import path from "node:path"

const root = path.resolve(import.meta.dir, "..")
const selection = (web: boolean, native: boolean, clients = false, appkit = false, tui = false) =>
  `web=${web}\nnative=${native}\nclients=${clients}\nappkit=${appkit}\ntui=${tui}\n`
const all = selection(true, true, true, true, true)
const nothing = selection(false, false)
const webOnly = selection(true, false)
const nativeOnly = selection(false, true)
const nativeClients = selection(false, true, true, true, true)
const nativeTui = selection(false, true, true, false, true)
const appkit = selection(false, false, true, true, false)

function withHistory(entries: string, verify: (run: (event: string, options?: Record<string, string>, raw?: boolean) => string) => void, depth?: number, format = "sha1") {
  const cwd = mkdtempSync(path.join(tmpdir(), "ycoding-ci-inputs-"))
  const git = (args: string[], stdin?: string) => {
    const result = Bun.spawnSync(["git", ...args], { cwd, stdin: stdin === undefined ? "ignore" : Buffer.from(stdin) })
    if (!result.success) throw new Error(result.stderr.toString())
    return result.stdout.toString().trim()
  }
  try {
    git(["init", "--initial-branch=main", `--object-format=${format}`])
    const commit = (ref: string, mark: number, parents: string, changes: string) =>
      `commit refs/heads/${ref}\nmark :${mark}\ncommitter CI Fixture <ci@example.test> ${mark} +0000\ndata 1\n${mark}\n${parents}${changes}\n`
    git(["fast-import", "--quiet"], [
      commit("main", 1, "", 'M 100644 inline "apps/desktop/src/old.rs"\ndata 1\nx\n'),
      commit("main", 2, "from :1\n", 'M 100644 inline "docs/product-direction.md"\ndata 1\nx\n'),
      commit("topic", 3, "from :1\n", entries),
      commit("main", 4, "from :2\nmerge :3\n", entries),
      "done\n",
    ].join(""))
    const checkout = depth === undefined ? cwd : path.join(cwd, "checkout")
    if (depth !== undefined) git(["clone", "--quiet", "--no-local", "--depth", String(depth), cwd, checkout])
    verify((event, options = {}, raw = false) => {
      const result = Bun.spawnSync([process.execPath, path.join(root, "script/ci-build-inputs.ts")], {
        cwd: checkout,
        env: {
          ...process.env,
          GITHUB_EVENT_NAME: event,
          GITHUB_SHA: git(["rev-parse", "HEAD"]),
          CI_PR_BASE: git(["rev-parse", "HEAD^1"]),
          CI_PR_HEAD: git(["rev-parse", "HEAD^2"]),
          ...options,
        },
      })
      expect(result.exitCode, result.stderr.toString()).toBe(0)
      const output = result.stdout.toString()
      return raw ? output : output.replace(/^rust-audit=(?:true|false)\n/m, "")
    })
  } finally {
    rmSync(cwd, { recursive: true, force: true })
  }
}

const added = (file: string) => `M 100644 inline "${file}"\ndata 1\nx\n`

test("selects only web builds for a SHA-256 web change", () => {
  withHistory(added("apps/web/src/index.ts"), (run) => {
    expect(run("pull_request")).toBe(webOnly)
  }, undefined, "sha256")
})

test("selects the locked Rust audit for relevant inputs and uncertain comparisons", () => {
  for (const file of ["Cargo.lock", "apps/core/src/lib.rs", "apps/crash/src/lib.rs", "apps/core/tests/example.rs", "NOTICE", "script/rust-notices/sources.json", "script/rust-notices.ts", "script/rust-notices.test.ts", "script/rust-workspace-check.py", "script/yecho-sdk.py", "vendor/yecho-v2/SHA256SUMS", "script/rust_test_layout.py", "script/ci-build-inputs.test.ts", ".github/workflows/release.yml"]) {
    withHistory(added(file), (run) => expect(run("pull_request", {}, true)).toContain("rust-audit=true\n"))
  }
  withHistory(added("docs/architecture.md"), (run) => {
    expect(run("pull_request", {}, true)).toContain("rust-audit=false\n")
    expect(run("pull_request", { CI_PR_BASE: "0".repeat(40) }, true)).toContain("rust-audit=true\n")
    expect(run("workflow_dispatch", {}, true)).toContain("rust-audit=true\n")
  })
}, 15_000)

test("fetches locked dependencies before the offline Rust audits", () => {
  const jobs = workflowJobs("test")
  expect(yamlFields(jobs["build-inputs"]?.outputs)["rust-audit"]).toBe("${{ steps.select.outputs.rust-audit }}")
  const steps = jobs.source!.steps
  const setup = steps.findIndex((step) => step.name === "Setup Rust for dependency audit")
  const fetch = steps.findIndex((step) => step.run === "cargo fetch --locked --manifest-path Cargo.toml")
  const audit = steps.findIndex((step) => step.name === "Verify locked Rust notices and workspace")
  expect(setup).toBeGreaterThanOrEqual(0)
  expect(fetch).toBeGreaterThan(setup)
  expect(audit).toBeGreaterThan(fetch)
  for (const index of [setup, fetch, audit]) expect(steps[index]?.if).toBe("needs.build-inputs.outputs.rust-audit != 'false'")
  expect(steps[audit]?.env).toEqual({ CARGO_NET_OFFLINE: "true" })
  expect(steps[audit]?.run).toBe("bun script/rust-notices.ts --check\npython3 script/rust-workspace-check.py\n")
  expect(yamlFields(steps[setup]?.with)).toEqual({ "cache-profile": "", components: "", "install-protoc": "false" })
})

test.each([
  ["a native Desktop source", "apps/desktop/src/appkit.rs", appkit],
  ["a Web-only source", "apps/web/src/remote/office/OfficeScene.ts", webOnly],
  ["a Web public asset", "apps/web/public/robots.txt", webOnly],
  ["a test-named file copied as a public asset", "apps/web/public/src/example.test.js", webOnly],
  ["a published configuration example", "docs/examples/ycoding.jsonc", webOnly],
  ["a Worker source", "infra/cloudflare/src/router.ts", webOnly],
  ["a shared Web/Worker source", "apps/shared/src/protocol/index.ts", webOnly],
  ["the root Bun lockfile", "bun.lock", all],
  ["root TypeScript settings", "tsconfig.json", all],
  ["the nested Bun bootstrap action", ".github/actions/install-bun/action.yml", all],
  ["the normal workflow", ".github/workflows/test.yml", all],
  ["an internal guide", "docs/architecture.md", nothing],
  ["a release-only workflow", ".github/workflows/release.yml", nothing],
  ["a Web test", "apps/web/src/theme/schemes.test.ts", nothing],
  ["a Rust crate source", "apps/core/src/lib.rs", nativeOnly],
  ["the shared crash crate source", "apps/crash/src/lib.rs", nativeClients],
  ["the Rust lockfile", "Cargo.lock", nativeClients],
  ["the Rust release profile", "Cargo.toml", nativeClients],
  ["a Protocol definition", "protocol/ycoding/v5/service.proto", all],
  ["a native client crate source", "apps/client/src/lib.rs", nativeClients],
  ["a native TUI source", "apps/tui/src/main.rs", nativeTui],
  ["the installer compiled into the TUI and Desktop", "script/install.sh", selection(true, true, true, true, true)],
  ["a native TUI regression fixture", "apps/tui/tests/fixtures/usage-overview-110x40.panel", nativeTui],
  ["the bundled model snapshot", "apps/runtime/assets/models-dev.snapshot.json", nativeOnly],
  ["the Rust setup action", ".github/actions/setup-rust/action.yml", nativeClients],
  ["a bundled meeting extension asset", "extensions/meeting/view/app.js", nativeOnly],
  ["the runtime receipt script", "script/runtime-receipt.sh", nativeOnly],
])("selects the expected builds for %s", (_label, file, expected) => {
  withHistory(added(file), (run) => expect(run("pull_request")).toBe(expected))
})

test("selects both sides of a rename and does not drop deleted inputs", () => {
  withHistory('R "apps/desktop/src/old.rs" "apps/web/public/new name.txt"\n', (run) => {
    expect(run("pull_request")).toBe(selection(true, false, true, true))
  })
  withHistory('D "apps/desktop/src/old.rs"\n', (run) => {
    expect(run("pull_request")).toBe(appkit)
  })
})

test("builds everything when a native comparison is missing or uncertain", () => {
  withHistory(added("docs/architecture.md"), (run) => {
    expect(run("workflow_dispatch")).toBe(all)
    expect(run("pull_request", { CI_PR_BASE: "0".repeat(40) })).toBe(all)
    expect(run("pull_request", { CI_PR_BASE: "a".repeat(40) })).toBe(all)
    expect(run("pull_request", { CI_PR_HEAD: "a".repeat(40) })).toBe(all)
    expect(run("pull_request", { GITHUB_SHA: "a".repeat(40) })).toBe(all)
  })
})

test("selects PR builds with only the merge commit and its parents", () => {
  const changes = 'R "apps/desktop/src/old.rs" "docs/retired.md"\n'
  withHistory(changes, (run) => {
    expect(run("pull_request")).toBe(appkit)
    expect(run("workflow_dispatch")).toBe(all)
  }, 2)
  withHistory(changes, (run) => expect(run("pull_request")).toBe(all), 1)

  const checkout = workflowJobs("test")["build-inputs"]?.steps.find((step) => step.name === "Checkout comparison history")
  expect(yamlFields(checkout?.with)["fetch-depth"]).toBe(2)
})

function yamlFields(value: unknown): Record<string, unknown> {
  if (typeof value !== "object" || value === null || Array.isArray(value)) throw new Error("Expected a YAML mapping")
  return Object.fromEntries(Object.entries(value))
}

test("keeps branch pushes out of CI while retaining pull requests and manual runs", () => {
  for (const name of ["test", "typecheck"]) {
    const events = workflowEvents(name)
    expect(events).not.toHaveProperty("push")
    expect(events).toHaveProperty("pull_request")
    expect(events).toHaveProperty("workflow_dispatch")
  }
  expect(workflowEvents("release").push).toEqual({
    tags: ["v*", "web-v*", "!v*-alpha.*", "!v0.5.0"],
  })
  expect(workflowEvents("release")).toHaveProperty("workflow_dispatch")
  const selector = workflowJobs("test")["build-inputs"]?.steps.find((step) => step.id === "select")
  expect(selector?.shell).toBe("bash")
  expect(selector?.run).toBe('bun script/ci-build-inputs.ts | tee -a "$GITHUB_OUTPUT"')
})

function workflowEvents(name: string) {
  const workflow = yamlFields(Bun.YAML.parse(readFileSync(path.join(root, `.github/workflows/${name}.yml`), "utf8")))
  return yamlFields(workflow.on)
}

function workflowJobs(name: string) {
  const workflow = yamlFields(Bun.YAML.parse(readFileSync(path.join(root, `.github/workflows/${name}.yml`), "utf8")))
  return Object.fromEntries(Object.entries(yamlFields(workflow.jobs)).map(([id, value]) => {
    const job = yamlFields(value)
    if (!Array.isArray(job.steps)) throw new Error(`Missing workflow steps for ${id}`)
    return [id, { name: job.name, if: job.if, needs: job.needs, outputs: job.outputs, steps: job.steps.map(yamlFields) }]
  }))
}

test("macOS acceptance steps require the offscreen scene launcher", () => {
  const steps = workflowJobs("test")["native-desktop-macos"]!.steps
  const scripts = steps.flatMap((step) => typeof step.run === "string" ? [step.run] : [])
  const launches = scripts.flatMap((script) => script.split("\n").map((line) => line.trim()).filter((line) => line.startsWith('"$fixture"')))
  expect(launches.length).toBeGreaterThan(0)
  for (const launch of launches) expect(launch).toStartWith('"$fixture" --offscreen ')
  expect(scripts.join("\n")).not.toContain("--allow-foreground")
})

test("keeps the normal source and native checks successful on a skip and exposes real build failures", () => {
  const jobs = workflowJobs("test")
  const workflow = yamlFields(Bun.YAML.parse(readFileSync(path.join(root, ".github/workflows/test.yml"), "utf8")))
  const dispatch = yamlFields(yamlFields(workflow.on).workflow_dispatch)
  expect(yamlFields(yamlFields(dispatch.inputs).macos_only).default).toBe(false)
  expect(yamlFields(workflow.concurrency).group).toContain("inputs.macos_only && '-macos-only'")
  expect(jobs.source?.name).toBe("source verification (linux)")
  for (const [job, target, commands] of [
    ["source", "web", ["bun run build:web", "bun run build:cloudflare"]],
    ["build", "native", ["cargo build --locked --release --manifest-path Cargo.toml -p ycoding-runtime -p ycoding-tui --bin ycoding-runtime --bin ycoding-tui"]],
    ["native-windows", "native", ["cargo build --timings --locked --manifest-path Cargo.toml --release -p ycoding-runtime -p ycoding-tui --bin ycoding-runtime --bin ycoding-tui"]],
    ["native-clients", "clients", ["cargo fmt --manifest-path Cargo.toml --check -p ycoding-crash -p ycoding-jsonc -p ycoding-client -p ycoding-tui -p ycoding-desktop"]],
    ["native-desktop-macos", "appkit", ["cargo test --locked --manifest-path Cargo.toml -p ycoding-desktop --no-fail-fast"]],
  ] as const) {
    const check = jobs[job]!
    expect(check.needs).toBe("build-inputs")
    expect(check.if).toBe(job === "native-desktop-macos"
      ? "${{ !cancelled() && !inputs.legacy_upgrade_only }}"
      : "${{ !cancelled() && !inputs.macos_only && !inputs.legacy_upgrade_only }}")
    for (const command of commands) {
      const build = check.steps.find((step) => typeof step.run === "string" && step.run.split("\n").includes(command))
      if (job === "native-desktop-macos") {
        expect(build?.if).toBe("steps.desktop-compile.outcome == 'success'")
        expect(check.steps.find((step) => step.id === "desktop-compile")?.if).toBe("needs.build-inputs.outputs.appkit != 'false'")
        expect(build).not.toHaveProperty("continue-on-error")
        continue
      }
      expect(build?.if).toMatch(new RegExp(`^(?:always\\(\\) && )?needs\\.build-inputs\\.outputs\\.${target} != 'false'$`))
      expect(build).not.toHaveProperty("continue-on-error")
    }
    const skip = check.steps.find((step) => step.if === `needs.build-inputs.outputs.${target} == 'false'` && typeof step.run === "string" && step.run.startsWith("echo "))
    expect(skip).toBeDefined()
  }
  for (const [job, target, succeeded] of [
    ["build", "native", "${{ steps.native-build.outcome == 'success' }}"],
    ["native-windows", "native", "${{ steps.windows-build.outcome == 'success' }}"],
    ["native-clients", "clients", "${{ steps.client-tests.outcome == 'success' }}"],
    ["native-desktop-macos", "appkit", "${{ steps.desktop-tests.outcome == 'success' && (needs.build-inputs.outputs.tui == 'false' || steps.tui-tests.outcome == 'success') }}"],
  ] as const) {
    const steps = jobs[job]!.steps
    expect(steps.find((step) => step.name === "Setup Rust")?.id).toBe("rust")
    const save = steps.find((step) => step.name === "Save Rust dependencies")
    expect(save?.if).toBe(`\${{ !cancelled() && needs.build-inputs.outputs.${target} != 'false' && steps.rust.outcome == 'success' }}`)
    expect(save?.uses).toBe("./.github/actions/setup-rust/save")
    expect(yamlFields(save?.with)).toEqual({
      "cache-key": "${{ steps.rust.outputs.cargo-cache-key }}",
      "cache-hit": "${{ steps.rust.outputs.cargo-cache-hit }}",
      "build-succeeded": succeeded,
    })
  }
  const source = jobs.source!.steps
  for (const step of source.filter((step) => typeof step.run === "string" && /bun test|check:generated/.test(step.run))) expect(step.if).toBeUndefined()
  const mac = jobs["native-desktop-macos"]!.steps
  expect(mac.find((step) => step.id === "desktop-compile")?.run).toContain("cargo test --no-run --locked --manifest-path Cargo.toml -p ycoding-desktop --lib --bins --tests")
  expect(mac.find((step) => step.name === "Test native TUI clipboard, PTY redraw and exit")?.if)
    .toBe("${{ !cancelled() && needs.build-inputs.outputs.tui != 'false' && steps.rust.outcome == 'success' }}")
  expect(mac.find((step) => step.name === "Test native TUI clipboard, PTY redraw and exit")?.run)
    .toContain("clipboard_helper_transfers_text_and_captures_failure terminal_copy_and_paste_use_injected_clipboard_source image_iocraft_draw_reaches_a_pty image_clipboard_diagnostic_redraw_preserves_the_draft")
  const terminal = [...new Bun.Glob("apps/tui/src/**/*.rs").scanSync(root)].map((file) => readFileSync(path.join(root, file), "utf8")).join("\n")
  for (const name of "clipboard_helper_transfers_text_and_captures_failure terminal_copy_and_paste_use_injected_clipboard_source image_iocraft_draw_reaches_a_pty image_clipboard_diagnostic_redraw_preserves_the_draft".split(" "))
    expect(terminal, `${name} names no terminal test`).toContain(`fn ${name}(`)
  expect(mac.find((step) => step.name === "Exercise the main-thread AppKit GPUI window")?.run)
    .toBe("cargo run --locked --manifest-path Cargo.toml -p ycoding-desktop --example appkit_smoke")
  const capture = mac.find((step) => step.name === "Capture synthetic AppKit Desktop scenes")
  expect(mac.find((step) => step.id === "desktop-visual-build")?.run).toContain("cargo build --locked")
  expect(capture?.if).toContain("steps.desktop-visual-build.outcome == 'success'")
  expect(capture?.run).not.toContain("cargo run")
  const upload = mac.find((step) => step.name === "Upload synthetic Desktop scene captures")
  expect(yamlFields(upload?.with)["if-no-files-found"]).toBe("error")
})

test("standalone Web tags verify an artifact and only opted-in full releases can deploy", () => {
  const release = readFileSync(path.join(root, ".github/workflows/release.yml"), "utf8")
  const jobs = workflowJobs("release")
  const releaseTag = "startsWith(github.ref, 'refs/tags/v') || startsWith(github.ref, 'refs/tags/web-v')"
  const target = (name: string) => `needs.release-target.outputs.target == '${name}'`
  const tagPush = "github.event_name == 'push' && !github.event.deleted"
  expect(jobs["release-target"]?.if).toBe(`\${{ github.event_name == 'workflow_dispatch' || (${tagPush} && (${releaseTag})) }}`)
  const packaging = target("full")
  expect(jobs["verify-source"]?.if).toBeUndefined()
  expect(jobs["build-desktop-runtime"]?.if).toBe(`\${{ ${packaging} }}`)
  expect(jobs["finalize-release"]?.if).toBe(`\${{ ${packaging} }}`)
  expect(jobs["release-tui"]?.if).toBe(`\${{ ${tagPush} && startsWith(github.ref, 'refs/tags/v') && ${target("full")} }}`)
  expect(jobs["release-desktop"]).toBeUndefined()
  expect(jobs["deploy-web"]?.if).toBe(`\${{ !cancelled() && ${tagPush} && needs.release-target.result == 'success' && needs.verify-source.result == 'success' && startsWith(github.ref, 'refs/tags/v') && ${target("full")} && needs.release-tui.result == 'success' && needs.release-tui.outputs.web-deploy == 'true' }}`)
  const publish = jobs["release-tui"]!
  expect(publish.outputs).toHaveProperty("web-deploy", "${{ steps.web-deploy.outputs.enabled }}")
  const optIn = publish.steps.findIndex((step) => step.id === "web-deploy")
  expect(optIn).toBeGreaterThan(publish.steps.findIndex((step) => step.name === "Publish GitHub release"))
  expect(publish.steps[optIn]).toMatchObject({
    env: { WEB_DEPLOY: "${{ vars.YCODING_WEB_DEPLOY }}" },
    run: `if [ "$WEB_DEPLOY" = true ]; then\n  printf 'enabled=true\\n' >> "$GITHUB_OUTPUT"\nfi\n`,
  })
  expect(publish.steps[optIn]?.if).toBeUndefined()
  for (const job of ["verify-source", "build-desktop-runtime"]) expect(jobs[job]?.needs).toBe("release-target")
  expect(jobs["finalize-release"]?.needs).toEqual(["release-target", "verify-source", "build-desktop-runtime"])
  expect(jobs["release-tui"]?.needs).toEqual(["release-target", "finalize-release"])
  expect(jobs["deploy-web"]?.needs).toEqual(["release-target", "verify-source", "release-tui"])
  const verify = jobs["verify-source"]!.steps
  const provenance = verify.findIndex((step) => step.run === "bash script/release-version.sh --verify-tag")
  const buildWeb = verify.findIndex((step) => step.run === "bun run build:web")
  const uploadWeb = verify.findIndex((step) => step.name === "Upload verified web build")
  expect(verify[provenance]?.if).toBe("github.event_name == 'push'")
  expect(buildWeb).toBeGreaterThan(provenance)
  expect(uploadWeb).toBeGreaterThan(buildWeb)
  expect(verify[buildWeb]?.if).toBe("matrix.suite == 'web'")
  expect(verify[uploadWeb]).toMatchObject({ if: "matrix.suite == 'web'", with: { name: "verified-web" } })
  const desktop = jobs["build-desktop-runtime"]?.steps.find((step) => step.name === "Build desktop app")
  expect(desktop?.if).toBeUndefined()
  expect(desktop?.run).toContain("/bin/sh script/build-desktop-release.sh")
  const directory = mkdtempSync(path.join(tmpdir(), "ycoding-release-suites-"))
  try {
    for (const [prefix, name, suites] of [
      ["v", "full", ["types", "web", "cli", "tui-project", "tui-runtime"]],
      ["web-v", "web", ["types", "web"]],
    ] as const) {
      const output = path.join(directory, name)
      const result = Bun.spawnSync(["bash", path.join(root, "script/release-version.sh"), "--target"], {
        cwd: directory, env: { PATH: process.env.PATH, GITHUB_EVENT_NAME: "push", GITHUB_REF: `refs/tags/${prefix}0.13.3`, GITHUB_OUTPUT: output }, stdout: "pipe", stderr: "pipe",
      })
      expect(result.exitCode, result.stderr.toString()).toBe(0)
      expect(readFileSync(output, "utf8")).toBe(`target=${name}\nsuites=${JSON.stringify(suites)}\n`)
    }
  } finally {
    rmSync(directory, { recursive: true, force: true })
  }
  expect(release).not.toContain("build-inputs")
})
