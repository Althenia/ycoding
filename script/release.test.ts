import { expect, test } from "bun:test"
import fs from "node:fs"
import os from "node:os"
import path from "node:path"
import { pathToFileURL } from "node:url"

const workflow = await Bun.file(path.join(import.meta.dir, "../.github/workflows/release.yml")).text()
const testWorkflow = await Bun.file(path.join(import.meta.dir, "../.github/workflows/test.yml")).text()
const workflowJob = (content: string, name: string) =>
  content
    .split("\njobs:\n")[1]!
    .split(new RegExp(`(?:^|\\n)  ${name}:\\n`))[1]
    ?.split(/\n  [\w-]+:\n/)[0] ?? ""
const darwinJob = "build-desktop-runtime"
const darwinBuild = workflowJob(workflow, darwinJob)
const darwinStep = (name: string) => darwinBuild.split(`      - name: ${name}\n`)[1]?.split("\n      - name: ")[0] ?? ""
type WorkflowStep = { name?: string; id?: string; if?: string; run?: string; uses?: string; with?: Record<string, unknown>; env?: Record<string, string>; "continue-on-error"?: boolean }
type WorkflowJob = { name?: string; needs?: string | string[]; if?: string; "runs-on"?: string; permissions?: Record<string, string>; outputs?: Record<string, string>; environment?: unknown; strategy?: { "fail-fast"?: boolean; matrix?: Record<string, unknown> }; steps: WorkflowStep[] }
const parsedWorkflow = Bun.YAML.parse(workflow) as { jobs: Record<string, WorkflowJob> }
const jobStep = (job: string, name: string) => {
  const steps = parsedWorkflow.jobs[job]?.steps.filter((step) => step.name === name) ?? []
  expect(steps, `${job}: ${name}`).toHaveLength(1)
  return steps[0]!
}
const fullSuites = ["types", "web", "cli", "tui-project", "tui-runtime"]
const webOptIn = "needs.release-tui.outputs.web-deploy == 'true'"
const targetIs = (target: string) => `needs.release-target.outputs.target == '${target}'`
const buildsDesktop = `\${{ ${targetIs("full")} || ${targetIs("desktop")} }}`
const buildsAppleRuntime = `\${{ ${targetIs("full")} || ${targetIs("desktop")} || ${targetIs("prepare")} }}`
const skipsPreparation = "needs.release-target.outputs.target != 'prepare'"
const packagesAppleRuntime = `${targetIs("full")} || ${targetIs("desktop")}`
const completeNativeSet = `${targetIs("full")} || ${targetIs("prepare")}`
const needsNativeCompile = "steps.prepared.outputs.usable != 'true'"
const defaultBranchDispatch = "github.event_name == 'workflow_dispatch' && github.ref == format('refs/heads/{0}', github.event.repository.default_branch)"
const tuiPublication = `\${{ github.event_name == 'push' && !github.event.deleted && startsWith(github.ref, 'refs/tags/v') && ${targetIs("full")} }}`
const desktopPublication = `\${{ github.event_name == 'push' && !github.event.deleted && startsWith(github.ref, 'refs/tags/desktop-v') && ${targetIs("desktop")} }}`
const webDeployment = `\${{ !cancelled() && github.event_name == 'push' && !github.event.deleted && needs.release-target.result == 'success' && needs.verify-source.result == 'success' && startsWith(github.ref, 'refs/tags/v') && ${targetIs("full")} && needs.release-tui.result == 'success' && ${webOptIn} }}`

function releaseTarget(input: Record<string, string>) {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "ycoding-release-target-"))
  try {
    const output = path.join(directory, "github-output")
    fs.writeFileSync(output, "")
    const result = Bun.spawnSync(["bash", path.join(import.meta.dir, "release-version.sh"), "--target"], {
      cwd: directory, env: { PATH: process.env.PATH, GITHUB_OUTPUT: output, ...input }, stdout: "pipe", stderr: "pipe",
    })
    return { exitCode: result.exitCode, stdout: result.stdout.toString(), stderr: result.stderr.toString(), output: fs.readFileSync(output, "utf8") }
  } finally {
    fs.rmSync(directory, { recursive: true, force: true })
  }
}

function targetSuites(target: string) {
  const result = releaseTarget({ GITHUB_EVENT_NAME: "workflow_dispatch", REQUESTED_RELEASE_TARGET: target })
  expect(result.exitCode, result.stderr).toBe(0)
  return JSON.parse(/^suites=(.*)$/m.exec(result.output)?.[1] ?? "null") as string[]
}

test("native archive finalization preserves both TUI shards and every accepted command exactly once", () => {
  const verify = workflowJob(workflow, "verify-source")
  expect(targetSuites("full")).toEqual(fullSuites)
  for (const [name, shard, hash] of [
    ["Verify transcript and approval suites", "tui-project", "f131e4462bff135d8cfd8a8a55acd1415019649c260364bf590f923992b446b2"],
    ["Verify goal continuation", "tui-project", "eba471157159a351c38806fed91e1b202a1614b594b5f2c5942eb40e1ee07129"],
    ["Verify typed decision suites", "tui-project", "cff504b51cc79572eee39b1ca2a3796a57f654b8cd4aff685289d7882904be2e"],
    ["Verify Project ownership and native routing", "tui-project", "b2c051fad3b6237567b352b72d7fd8a05d3dea54f2b66649b51388d041936ba1"],
    ["Verify ownership upgrade and native decision boundaries", "tui-project", "10cb8dcc5dbb20e82da03b82faeaccf2b3f31da1f68841ac9f2c066093bc12ee"],
    ["Verify footer state and short-terminal controls", "tui-project", "01be3653bc1191ba5f3db6120255da2f8f04379edaa62add22258ccad823fb67"],
    ["Verify compact Project and transcript layouts", "tui-project", "7b817f020dc3bbccb9d2e63e342377564c8395f551a9453b967c4be65a363528"],
    ["Verify native Dots access and retirement boundaries", "tui-project", "938f5cd2eabcaa6c31134de20750085823a44b06f93467e1e2041ddac65a83e9"],
    ["Verify question grading and native Form views", "tui-project", "ddaed34f767789cff87f5d822d5b2d5b1df5df47ac88e081b37f250969825d98"],
    ["Verify subagent model selection boundaries", "tui-project", "a08d919abbe6505424fab1af1ecc2626e53f917794d330ace37dbf537ddd1749"],
  ] as const) {
    const steps = verify.split("\n      - name: ").slice(1).filter((step) => step.startsWith(`${name}\n`))
    expect(steps).toHaveLength(1)
    const step = Bun.YAML.parse(`name: ${steps[0]!.replace(/^ {8}/gm, "")}`)
    if (typeof step !== "object" || step === null || !("run" in step) || typeof step.run !== "string") throw new Error(`Missing command for ${name}`)
    expect("if" in step ? step.if : undefined).toBe(`matrix.suite == '${shard}'`)
    expect(new Bun.CryptoHasher("sha256").update(JSON.stringify({ run: step.run, cwd: "working-directory" in step ? step["working-directory"] : null })).digest("hex")).toBe(hash)
  }
})

test("the Linux runtime shard runs the three exact native recovery cases after the existing contracts", () => {
  const verify = workflowJob(workflow, "verify-source")
  expect(targetSuites("full")).toContain("tui-runtime")
  expect(verify).toContain("\n    runs-on: ubuntu-24.04\n")
  const steps = verify.split("\n      - name: ").slice(1).filter((step) => step.startsWith("Verify native contract boundaries\n"))
  expect(steps).toHaveLength(1)
  const cargo = "cargo test --locked --manifest-path rust/Cargo.toml -p"
  expect(Bun.YAML.parse(`name: ${steps[0]!.replace(/^ {8}/gm, "")}`)).toEqual({
    name: "Verify native contract boundaries",
    if: "matrix.suite == 'tui-runtime'",
    run: [
      `${cargo} ycoding-schema --test autonomy_review`,
      `${cargo} ycoding-protocol --test wire_session`,
      `${cargo} ycoding-protocol --test connection ac_wire_002_handshake_invalid_input_matrix_dispatches_nothing`,
      `${cargo} ycoding-core --test coordination_admission admitted_project_input_reaches_execution_through_pause_gate_restart_and_settlement -- --exact`,
      `${cargo} ycoding-runtime --test daily_workflows restarting_with_a_running_root_tool_exposes_its_unknown_effect_without_resuming -- --exact`,
      `${cargo} ycoding-runtime --test events reconnect_reconciles_an_unacknowledged_prompt_by_its_durable_identity -- --exact`,
    ].join("\n") + "\n",
  })
})

test("release source verification selects the native startup diagnostic regressions", () => {
  const verify = workflowJob(workflow, "verify-source")
  const steps = verify.split("\n      - name: ").slice(1)
  const selected = steps.filter((step) => step.startsWith("Verify native startup diagnostics\n"))
  expect(selected).toHaveLength(1)
  const cargo = "cargo test --locked --manifest-path rust/Cargo.toml -p ycoding-runtime"
  expect(Bun.YAML.parse(`name: ${selected[0]!.replace(/^ {8}/gm, "")}`)).toEqual({
    name: "Verify native startup diagnostics",
    if: "matrix.suite == 'tui-runtime'",
    run: [
      `${cargo} --test service_failed_boot failed_composition_registration_deletion_stops_owner_and_releases_listener -- --exact`,
      `${cargo} --test service_failed_boot failed_store_boot_retains_native_owner_until_authenticated_exact_instance_stop -- --exact`,
      `${cargo} --lib production::tests::retention_settings_fail_startup_when_the_first_load_fails -- --exact`,
    ].join("\n") + "\n",
  })
  expect(steps.indexOf(selected[0]!)).toBeGreaterThan(steps.findIndex((step) => step.startsWith("Verify native runtime receipt\n")))
})

test("release source verification keeps CCA authorization and native assessment boundaries", () => {
  const authorization = jobStep("verify-source", "Verify CCA task authorization")
  expect(authorization.if).toBe("matrix.suite == 'types'")
  expect(authorization.run).toContain("./test/cca-authorization.test.ts")
  expect(authorization.run).toContain("./test/frontend-boundary.test.ts")
  expect(authorization.run).toContain("permission denial rejects without reaching guardrail")
  expect(authorization.run).toContain("guardrail denial rejects with no reservation to release")

  const cleanup = jobStep("verify-source", "Verify CCA task cleanup")
  expect(cleanup.if).toBe("matrix.suite == 'tui-project'")
  expect(cleanup.run).toContain("./test/cca-task-proof.test.ts")
  expect(cleanup.run).toContain("production cleanup composition attempts runtime close")

  const native = jobStep("verify-source", "Verify native assessment and compaction boundaries")
  expect(native.if).toBe("matrix.suite == 'tui-runtime'")
  expect(native.run).toContain("qualifying_grades_settle_with_the_highest_confidence_choice_and_full_provenance -- --exact")
  expect(native.run).toContain("unqualified_tied_or_conflicting_grades_escalate_with_their_provenance -- --exact")
  expect(native.run).toContain("refusal_invalid_grades_and_deadline_escalate_without_grades -- --exact")
  expect(native.run).toContain("constraints_keep_whole_blocks_and_replace_the_overflow_with_one_digest_notice -- --exact")
})

test("release source verification selects duplicate-pin and reclaim durability cases", () => {
  const verify = workflowJob(workflow, "verify-source")
  const steps = verify.split("\n      - name: ").slice(1)
  const selected = steps.filter((step) => step.startsWith("Verify Session pin durability\n"))
  expect(selected).toHaveLength(1)
  const cargo = "cargo test --locked --manifest-path rust/Cargo.toml -p"
  expect(Bun.YAML.parse(`name: ${selected[0]!.replace(/^ {8}/gm, "")}`)).toEqual({
    name: "Verify Session pin durability",
    if: "matrix.suite == 'tui-runtime'",
    run: [
      `${cargo} ycoding-core --test session_lifecycle duplicate_pin_leaves_the_file_unchanged_and_pin_follows_a_queued_unpin -- --exact`,
      `${cargo} ycoding-core --test session_lifecycle pin_and_unpin_toggle_the_pinned_time_and_ignore_repeats -- --exact`,
      `${cargo} ycoding-store --lib engine::tests::ordinary_empty_submissions_and_both_reclaim_passes_sync -- --exact`,
    ].join("\n") + "\n",
  })
})

test("source verification runs the native decision follow regression files in the CLI suite", async () => {
  const verify = workflowJob(workflow, "verify-source")
  const steps = verify.split("\n      - name: ").slice(1).filter((step) => step.startsWith("Verify native decision follow\n"))
  expect(steps).toHaveLength(1)
  const step = Bun.YAML.parse(`name: ${steps[0]!.replace(/^ {8}/gm, "")}`)
  if (typeof step !== "object" || step === null || !("run" in step) || typeof step.run !== "string") throw new Error("Missing native decision follow command")
  expect("if" in step ? step.if : undefined).toBe("matrix.suite == 'cli'")
  expect("working-directory" in step ? step["working-directory"] : undefined).toBe("packages/cli")
  const files = ["decision-follow-state", "decision-follow", "decision-follow-command"].map((name) => `./test/${name}.test.ts`)
  const oneShot = "both entrypoints advertise|already pending decision|every decision kind|completion is reported only|failed, interrupted, and rejected|timeout reports progress|resume command keeps|root accepted receipt|a family checkpoint|checkpoint boundary: rejects invalid|explicit conflicting root cursor is rejected|zero cursor against absent watermark rejects|assessment cut off by the deadline|read cut off by the deadline outside the assessment|resumed after an unavailable assessment|cancelling or killing a watch during a stalled assessment|queued work in outstanding data blocks completion only inside the watched scope"
  expect(step.run).toBe([
    `bun test --timeout 30000 ${files.join(" ")}`,
    `bun test --timeout 30000 ./test/decision-watch.test.ts -t "${oneShot}"`,
  ].join("\n") + "\n")
  expect(await Bun.file(path.join(import.meta.dir, "../packages/cli/test/decision-watch.test.ts")).exists()).toBe(true)
  for (const file of files) expect(await Bun.file(path.join(import.meta.dir, "../packages/cli", file)).exists()).toBe(true)
})

test("the Darwin job uploads each archive once and the finalizer checks the complete set", () => {
  expect(darwinBuild).toContain("timeout-minutes: 60")
  const release = workflowJob(workflow, "finalize-release")
  expect(workflow).not.toContain("\n  package:")
  expect(darwinBuild).toContain('bun script/release-archive.ts create darwin-arm64 "$RELEASE_VERSION"')
  expect([...darwinBuild.matchAll(/^          name: (release-archive-\S+)$/gm)].map((match) => match[1])).toEqual([
    "release-archive-darwin-arm64", "release-archive-desktop-darwin-arm64",
  ])
  expect(release).toContain(`needs: [release-target, verify-source, ${darwinJob}]`)
  expect(release).toContain("pattern: release-archive-*")
  expect(release).toContain("merge-multiple: true")
  expect(release).toContain('bun script/release-archive.ts finalize "$RELEASE_VERSION" downloaded release')
  expect(release).not.toContain("uses: ./.github/actions/setup-bun")
  expect(release).toContain("uses: ./.github/actions/install-bun")
  expect(release).not.toContain("- name: Publish GitHub release")
  expect(release.indexOf("release-archive.ts finalize")).toBeLessThan(release.indexOf("- name: Upload release checksums"))
  expect(release).not.toContain("release-assets-")
})

test("native archive finalization deploys the verified web artifact without rebuilding or GitHub write permission", () => {
  const verify = workflowJob(workflow, "verify-source")
  const deploy = workflowJob(workflow, "deploy-web")
  expect(verify).toContain("name: verified-web")
  expect(verify).toContain("path: apps/web/dist/")
  expect(verify.indexOf("run: bun run build:web")).toBeLessThan(verify.indexOf("name: verified-web"))
  expect(deploy).toContain("needs: [release-target, verify-source, release-tui]")
  expect(deploy).toContain("name: verified-web")
  expect(deploy).toContain("path: apps/web/dist")
  expect(deploy).not.toContain("bun run build:web")
  expect(deploy).not.toContain("contents: write")
  expect(deploy).not.toContain("GH_TOKEN:")
})

test("release workflow ships no Godot desktop client", () => {
  expect(workflow).not.toMatch(/godot/i)
  expect(workflow).not.toMatch(/\boffice\b/i)
})

test("release workflow packages and checksums only the Apple Silicon CLI archive", () => {
  const build = darwinBuild
  expect(darwinStep("Verify native build host")).toContain('process.platform !== "darwin" || process.arch !== "arm64"')
  expect(build.indexOf("Compile native release launchers")).toBeLessThan(build.indexOf("Create and validate native archive"))
  expect(build.indexOf("Stage native executables")).toBeLessThan(build.indexOf("Create and validate native archive"))
  expect(build.indexOf("Create and validate native archive")).toBeLessThan(build.indexOf("Upload native archive"))
  expect(workflowJob(workflow, "finalize-release")).toContain('bun script/release-archive.ts finalize "$RELEASE_VERSION" downloaded release')
})

test("the Apple Silicon release compiles both native launchers from the checked-out lockfile", () => {
  const compile = darwinStep("Compile native release launchers")
  const verify = darwinStep("Verify unsigned Apple Silicon executables")
  expect(compile).toContain('cargo build --locked --release --manifest-path rust/Cargo.toml')
  expect(compile).toContain('-p ycoding-tui --bin ycoding-tui')
  expect(compile).toContain('-p ycoding-desktop --bin ycoding-desktop')
  for (const step of [compile, verify]) expect(step).toContain('[[ "$RELEASE_TARGET" == full || "$RELEASE_TARGET" == prepare ]]')
  expect(verify).toContain('test "$("$tui" --version)" = "ycoding-tui $RELEASE_VERSION"')
  expect(verify).toContain('test "$(lipo -archs "$tui")" = arm64')
  expect(verify).toContain('test "$(lipo -archs "$desktop")" = arm64')
  expect(verify).toContain('test "$(lipo -archs "$runtime")" = arm64')
  expect(verify).toContain('test "$(unset YCODING_VERSION; "$runtime" --version)" = "ycoding-runtime $RELEASE_VERSION"')
  expect(verify).toContain('digest=$(shasum -a 256 < "$desktop" | cut -d\' \' -f1)')
  expect(verify).toContain(`printf 'desktop-sha256=%s\\n' "$digest" >> "$GITHUB_OUTPUT"`)
  expect(darwinBuild.indexOf("Compile native release launchers")).toBeLessThan(darwinBuild.indexOf("Verify unsigned Apple Silicon executables"))
  expect(darwinBuild.indexOf("Verify unsigned Apple Silicon executables")).toBeLessThan(darwinBuild.indexOf("Import macOS signing identity"))
  expect(workflow).not.toMatch(/desktop-cli-distribution|packages\/cli\/dist\/cli-darwin-arm64|cli-darwin-arm64\.tar\.gz/)
  expect(darwinBuild).not.toMatch(/Electrobun|bun run build:tui|local-release/i)
})

test("the independent Windows PR gate still verifies a native x64 executable", () => {
  const pr = workflowJob(testWorkflow, "native-windows")
  expect(pr).toContain("name: native runtime build (windows)")
  expect(pr).toContain("runs-on: windows-2025")
  expect(pr).toContain("    needs: build-inputs\n    if: ${{ !cancelled() }}\n")
  expect(pr).not.toContain("continue-on-error")
  const steps = ["uses: ./.github/actions/setup-rust", "--runtime-receipt=", "verify-embedded"].map((text) => pr.indexOf(text))
  expect(steps.every((index) => index >= 0)).toBe(true)
  expect(steps).toEqual([...steps].sort((a, b) => a - b))
})

test("compressed release assets are uploaded without an additional compression pass", () => {
  const upload = darwinStep("Upload native archive")
  expect(upload).toContain("compression-level: 0")
  expect(upload).toContain("if-no-files-found: error")
})

test("macOS release builds sign the app with the pinned release certificate and never fall back to ad hoc", () => {
  const build = darwinBuild
  const importStep = darwinStep("Import macOS signing identity")
  const stage = build.split("      - name: Verify packaged macOS signatures")[1]?.split("      - name: Upload native archive")[0] ?? ""
  expect(build).toContain("      YCODING_MACOS_SIGNING_IDENTITY: YCoding Code Signing")
  expect(build).toContain("      YCODING_MACOS_SIGNING_SHA1: 9dd524184b0db949ffac7f0ada0ae860ac7f5f85\n")
  expect(importStep).toContain("YCODING_MACOS_SIGNING_P12: ${{ secrets.YCODING_MACOS_SIGNING_P12 }}")
  expect(importStep).toContain("YCODING_MACOS_SIGNING_PASSWORD: ${{ secrets.YCODING_MACOS_SIGNING_PASSWORD }}")
  expect(importStep).toContain('test -n "$YCODING_MACOS_SIGNING_P12" || { echo "Missing YCODING_MACOS_SIGNING_P12 Actions secret" >&2; exit 1; }')
  expect(importStep).toContain('test -n "$YCODING_MACOS_SIGNING_PASSWORD" || { echo "Missing YCODING_MACOS_SIGNING_PASSWORD Actions secret" >&2; exit 1; }')
  for (const command of [
    'security create-keychain -p "$keychain_password" "$keychain"',
    'security unlock-keychain -p "$keychain_password" "$keychain"',
    '-T /usr/bin/codesign',
    'security set-key-partition-list -S apple-tool:,apple: -s -k "$keychain_password" "$keychain"',
    'security list-keychains -d user -s "$keychain" ${original[@]+"${original[@]}"}',
    'echo "::add-mask::$keychain_password"',
  ])
    expect(importStep).toContain(command)
  expect(importStep).not.toContain("|| true")
  expect(importStep).not.toContain("login.keychain")
  expect(importStep).toContain('grep -F "$(printf \'%s\' "$YCODING_MACOS_SIGNING_SHA1" | tr a-f A-F) \\"$YCODING_MACOS_SIGNING_IDENTITY\\""')
  expect(build.indexOf("- name: Import macOS signing identity")).toBeLessThan(build.indexOf("- name: Stage native executables"))
  expect(stage).toContain("codesign --verify --strict -R")
  expect(stage).toContain("codesign --verify --deep --strict -R")
  expect(build).toContain("- name: Remove macOS signing keychain\n        if: always()")
  expect(build).toContain('security list-keychains -d user -s "${original[@]}"')
  expect(build).toContain('security delete-keychain "$keychain"')
  expect(workflow).not.toContain("codesign --force --sign -")
  expect(workflow).not.toContain("ad-hoc")
})

test("local browser acceptance accepts installed Chrome 152 or newer", async () => {
  const browserHost = await Bun.file(
    path.join(import.meta.dir, "../.github/actions/verify-browser-host/action.yml"),
  ).text()
  const check = /\n(\s*major="\$\(printf[\s\S]*?\n\s*\})\n/.exec(browserHost)?.[1]
  expect(check).toBeDefined()
  const accepts = (version: string) =>
    Bun.spawnSync(["bash", "-euo", "pipefail", "-c", `version=${JSON.stringify(version)}\n${check}`], { stdout: "pipe", stderr: "pipe" })
      .exitCode === 0
  expect(accepts("Google Chrome 151.0.7000.10")).toBe(false)
  expect(accepts("Google Chrome 152.0.7100.20")).toBe(true)
  expect(accepts("Google Chrome 153.0.8010.54")).toBe(true)
  expect(accepts("Google Chrome 1000.0.1.2")).toBe(true)
  expect(accepts("Google Chrome")).toBe(false)
  expect(workflow).not.toContain("Chrome 152)")
})

test("release archives include the Chrome extension beside the executable", () => {
  expect(darwinStep("Stage native executables")).toContain('bun packages/cli/script/chrome-extension.ts "$staging"')
  expect(darwinBuild).toContain('dist/release-bin/darwin-arm64 dist/release-archive/darwin-arm64')
})

test("macOS release archives stage the signed app and preserve its bundle tree", () => {
  expect(darwinStep("Stage native executables")).toContain('bun packages/cli/script/build-interaction-macos.ts "$GITHUB_WORKSPACE/$staging/YCoding Interaction.app" "$YCODING_MACOS_SIGNING_SHA1"')
  expect(workflow).toContain('"$payload/YCoding Interaction.app"')
  expect(workflow).not.toContain("bin/ycoding-computer-use")
  expect(darwinBuild).toContain("Create and validate native archive")
})

test.each([
  ["cli", "$executable", ""],
  ["runtime", "ycoding-runtime", ""],
  ["interaction", "YCoding Interaction.app", " --deep"],
])("the release verifies the archived %s against the pinned certificate before upload", (identifier, entry, deep) => {
  const stage = workflow.split("      - name: Verify packaged macOS signatures")[1]?.split("      - name: Upload native archive")[0] ?? ""
  expect(stage).toContain('executable="$(bun script/release-archive.ts executable darwin-arm64 "$RELEASE_VERSION")"')
  expect(stage).toContain(
    String.raw`codesign --verify${deep} --strict -R "=identifier \"app.ycoding.${identifier}\" and certificate leaf = H\"$YCODING_MACOS_SIGNING_SHA1\"" "$payload/${entry}"`,
  )
})

test("release archives keep the layout installed updaters accept and ship the license texts as separate assets", () => {
  expect(workflow).not.toContain('cp LICENSE NOTICE "$staging/"')
  expect(workflow).not.toMatch(/ycoding-chrome-extension LICENSE/)
  expect(workflow).toContain('bun script/release-archive.ts finalize "$RELEASE_VERSION" downloaded release')
  expect(workflowJob(workflow, "release-tui")).toContain('gh release create "$tag" release/* "$notes"')
})

test("one v tag verifies a shared note and publishes only the TUI GitHub release", () => {
  const verify = workflowJob(workflow, "verify-source")
  const tui = workflowJob(workflow, "release-tui")
  expect(workflow).toContain("      - v*")
  expect(Bun.YAML.parse(workflow)).toHaveProperty("on.push.tags", ["v*", "desktop-v*", "web-v*"])
  expect(workflow).not.toContain("      - tui-v*")
  expect(verify).toContain("run: bash script/release-version.sh")
  expect(verify).toContain("bun test --cwd apps/web ./src/content/changelog.test.ts")
  expect(verify).toContain("bun test --cwd packages/remote ./test/contract.test.ts")
  expect(verify).toContain("bun test --cwd apps/web ./test/remote-store-container.test.ts")
  expect(verify).not.toContain("bun run test:integration:remote")
  expect(verify).toContain("bun run build:cloudflare")
  expect(tui).toContain(`if: ${tuiPublication}`)
  expect(tui).toContain('gh release create "$tag"')
  expect(tui?.match(/--title "[^"]+"/g)).toEqual(['--title "YCoding $version"', '--title "YCoding $version"'])
  expect(tui).toContain('notes="docs/releases/$tag.md"')
  expect(tui).toContain('test("^v[0-9]")')
  expect(tui).toContain("contents: write")
  expect((workflow.match(/gh release create /g) ?? []).length).toBe(2)
  expect(tui.match(/gh release create /g)).toHaveLength(1)
  expect(workflowJob(workflow, "release-desktop").match(/gh release create /g)).toHaveLength(1)
})

test("the first unified release has nonempty shared notes", async () => {
  const notes = Bun.file(path.join(import.meta.dir, "../docs/releases/v0.6.5.md"))
  expect(await notes.exists()).toBe(true)
  expect((await notes.text()).trim()).toContain("# YCoding v0.6.5")
})

test("same v tag deploys web after the GitHub release is published, without GitHub write access", () => {
  const deploy = workflowJob(workflow, "deploy-web")
  expect(deploy).toContain("needs: [release-target, verify-source, release-tui]")
  expect(deploy).toContain(`    if: ${webDeployment}\n`)
  expect(deploy).toContain("name: verified-web")
  expect(deploy).toContain("bun run deploy:cloudflare")
  expect(deploy?.indexOf("name: verified-web")).toBeLessThan(deploy?.indexOf("bun run deploy:cloudflare") ?? -1)
  expect(deploy).not.toContain("gh release")
  expect(deploy).not.toContain("GH_TOKEN:")
  expect(deploy).not.toContain("contents: write")
  expect(workflow).not.toContain("verify-source-web:")
})

test("app preview Worker deploys only after the relay and only when the repository variable opts in", () => {
  const deploy = workflowJob(workflow, "deploy-web")
  const step = deploy.split("- name: Deploy app preview Worker")[1] ?? ""
  expect(step).toContain("if: vars.YCODING_APP_PREVIEW_DEPLOY == 'true'")
  expect(step).toContain('test -n "$CLOUDFLARE_API_TOKEN"')
  expect(step).toContain("bun run deploy:cloudflare-preview")
  expect(deploy.indexOf("bun run deploy:cloudflare\n")).toBeLessThan(deploy.indexOf("- name: Deploy app preview Worker"))
  expect(workflow.split("\n  deploy-web:")[0]).not.toContain("deploy:cloudflare-preview")
})

test.each([
  ["unset Web, preview on", undefined, true, []],
  ["empty Web, preview on", "", true, []],
  ["false Web, preview on", "false", true, []],
  ["nontrue Web, preview on", "1", true, []],
  ["mixed-case Web, preview on", "True", true, []],
  ["padded Web, preview on", "true ", true, []],
  ["true Web, preview off", "true", false, ["Deploy to Cloudflare"]],
  ["true Web, preview on", "true", true, ["Deploy to Cloudflare", "Deploy app preview Worker"]],
] as const)("release Web opt-in: %s", (_, value, preview, expected) => {
  const publish = parsedWorkflow.jobs["release-tui"]!
  const deploy = parsedWorkflow.jobs["deploy-web"]!
  const gate = publish.steps.find((step) => step.id === "web-deploy")
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "ycoding-release-web-opt-in-"))
  try {
    const output = path.join(directory, "github-output")
    fs.writeFileSync(output, "")
    const result = Bun.spawnSync(["bash", "-euo", "pipefail", "-c", gate?.run ?? ":"], {
      env: { WEB_DEPLOY: value ?? "", GITHUB_OUTPUT: output }, stdout: "pipe", stderr: "pipe",
    })
    expect(result.exitCode, result.stderr.toString()).toBe(0)
    const enabled = !deploy.if?.includes(webOptIn) || fs.readFileSync(output, "utf8") === "enabled=true\n"
    const steps = enabled ? deploy.steps.flatMap((step) => {
      if (step.name === "Deploy to Cloudflare") return [step.name]
      return step.name === "Deploy app preview Worker" && preview && step.if === "vars.YCODING_APP_PREVIEW_DEPLOY == 'true'" ? [step.name] : []
    }) : []
    expect(steps).toEqual([...expected])
    expect(gate?.env).toEqual({ WEB_DEPLOY: "${{ vars.YCODING_WEB_DEPLOY }}" })
    expect(publish.outputs?.["web-deploy"]).toBe("${{ steps.web-deploy.outputs.enabled }}")
    expect(gate?.if).toBeUndefined()
    expect(publish.steps.indexOf(gate!)).toBeGreaterThan(publish.steps.findIndex((step) => step.name === "Publish GitHub release"))
  } finally {
    fs.rmSync(directory, { recursive: true, force: true })
  }
})

test.each([
  ["published version tag", "push", false, "refs/tags/v0.13.3", "full", "success", true],
  ["dispatch", "workflow_dispatch", false, "refs/heads/main", "full", "success", false],
  ["deleted version tag", "push", true, "refs/tags/v0.13.3", "full", "success", false],
  ["branch push", "push", false, "refs/heads/main", "full", "success", false],
  ["non-version tag", "push", false, "refs/tags/other", "full", "success", false],
  ["Web-only tag", "push", false, "refs/tags/web-v0.2.0", "web", "skipped", false],
  ["failed publisher", "push", false, "refs/tags/v0.13.3", "full", "failure", false],
  ["blocked publisher", "push", false, "refs/tags/v0.13.3", "full", "skipped", false],
] as const)("release Web deployment with opt-in on after %s", (_, event, deleted, ref, target, publisher, expected) => {
  const terms: Record<string, boolean> = {
    "!cancelled()": true,
    "github.event_name == 'push'": event === "push",
    "!github.event.deleted": !deleted,
    "startsWith(github.ref, 'refs/tags/v')": ref.startsWith("refs/tags/v"),
    [targetIs("full")]: target === "full",
    "needs.release-target.result == 'success'": true,
    "needs.verify-source.result == 'success'": true,
    "needs.release-tui.result == 'success'": publisher === "success",
    [webOptIn]: true,
  }
  const condition = parsedWorkflow.jobs["deploy-web"]!.if!.slice(3, -2).trim().split(" && ")
  expect(condition.every((term) => Object.hasOwn(terms, term))).toBe(true)
  expect(condition.every((term) => terms[term])).toBe(expected)
})

test("publish and deploy consume only digest-checked artifacts from the current run", () => {
  const finalizer = workflowJob(workflow, "finalize-release")
  const release = workflowJob(workflow, "release-tui")
  const deploy = workflowJob(workflow, "deploy-web")
  const desktop = workflowJob(workflow, "release-desktop")
  for (const [job, downloads] of [[finalizer, 1], [release, 2], [desktop, 2], [deploy, 1]] as const) {
    expect(job).not.toMatch(/run-id:|github-token:|artifact-ids:/)
    expect(job.match(/digest-mismatch: error/g)).toHaveLength(downloads)
  }
  expect(finalizer).toContain("name: release-checksums-")
  expect(finalizer).not.toMatch(/gh release|release-publish-manifest/)
  expect(release).toContain("needs.finalize-release.outputs.checksums-sha256")
  expect(release).toContain("cp LICENSE NOTICE release/")
  expect(release.match(/sha256sum --check --strict/g)).toHaveLength(2)
  expect(release).toContain("contents: write")
  expect(deploy).toContain("test -s apps/web/dist/index.html ||")
  expect(deploy).not.toContain("_bun")
})

test("publication checks the tag at the write boundary and retains a replacement recovery manifest", () => {
  const release = workflowJob(workflow, "release-tui")
  expect(release).toContain("persist-credentials: false")
  expect(release).toContain('bash script/release-version.sh --verify-tag\n            bun script/release-publish.ts')
  expect(release).toContain('bash script/release-version.sh --verify-tag\n            gh release create')
  expect(release).toContain('--run "$GITHUB_RUN_ID-$GITHUB_RUN_ATTEMPT" --manifest release-publish-manifest.json release/* "$notes"')
  expect(release.indexOf("- name: Install Bun")).toBeLessThan(release.indexOf("- name: Publish GitHub release"))
  const manifest = release.split("- name: Upload release publication manifest")[1] ?? ""
  expect(manifest).toContain("if: always()")
  expect(manifest).toContain("path: release-publish-manifest.json")
})

test.each([
  ["existing", "0.13.2", [[{ tag_name: "v0.12.2", draft: false }], [{ tag_name: "v0.13.2", draft: true }]], "v0.12.2", true],
  ["new stable", "0.13.2", [[{ tag_name: "v0.12.2", draft: false }]], "v0.13.2", true],
  ["new prerelease", "0.13.2-rc.1", [[{ tag_name: "v0.12.2", draft: false }]], "v0.12.2", true],
  ["wrong Latest", "0.13.2", [[]], "v0.12.2", false],
  ["incomplete API response", "0.13.2", [], "v0.13.2", false],
  ["invalid API records", "0.13.2", [[{ message: "Bad credentials" }]], "v0.13.2", false],
  ["failed API request", "0.13.2", null, "v0.13.2", false],
] as const)("the publication step handles %s without guessing release state", (scenario, version, pages, latestAfter, success) => {
  const publish = workflowJob(workflow, "release-tui").split("- name: Publish GitHub release")[1]?.split("\n      - name:")[0] ?? ""
  const command = /^ {8}run: \|\n([\s\S]*)/m.exec(publish)?.[1]
  expect(command).toBeDefined()
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "ycoding-release-step-"))
  try {
    const notes = `docs/releases/v${version}.md`
    fs.mkdirSync(path.join(directory, "docs/releases"), { recursive: true })
    fs.mkdirSync(path.join(directory, "script"))
    fs.mkdirSync(path.join(directory, "release"))
    fs.writeFileSync(path.join(directory, "release/asset"), "archive")
    fs.writeFileSync(path.join(directory, notes), "Tagged notes\n")
    fs.writeFileSync(path.join(directory, "script/release-version.sh"), '[ "$1" = --verify-tag ] || exit 2\nprintf "checked tag\\n" >> calls\n')
    fs.writeFileSync(path.join(directory, "calls"), "")
    fs.writeFileSync(path.join(directory, "gh"), [
      '#!/bin/sh',
      'case "$1 $2" in',
      '  "api --paginate") [ "$3" = --slurp ] && [ -n "$RELEASE_PAGES" ] || exit 1; printf "%s\\n" "$RELEASE_PAGES" ;;',
      '  "api repos/example/ycoding/releases/latest") if [ -e created ]; then printf "%s\\n" "$LATEST_AFTER"; else echo v0.12.2; fi ;;',
      '  "release create") printf "create %s\\n" "$*" >> calls; touch created ;;',
      '  *) exit 2 ;;',
      'esac',
    ].join("\n"), { mode: 0o755 })
    fs.writeFileSync(path.join(directory, "bun"), [
      '#!/bin/sh',
      'case "$2" in',
      '  latest) exec "$REAL_BUN" "$PUBLISHER" latest "$3" "$4" ;;',
      '  --repository) printf "replace %s\\n" "$*" >> calls ;;',
      '  *) exit 2 ;;',
      'esac',
    ].join("\n"), { mode: 0o755 })
    const result = Bun.spawnSync(["bash", "-c", command!], {
      cwd: directory,
      env: { ...process.env, PATH: `${directory}:${process.env.PATH}`, GH_TOKEN: "fixture", GH_REPO: "example/ycoding",
        RELEASE_VERSION: version, GITHUB_RUN_ID: "77", GITHUB_RUN_ATTEMPT: "1", LATEST_AFTER: latestAfter,
        RELEASE_PAGES: pages === null ? "" : JSON.stringify(pages), REAL_BUN: process.execPath, PUBLISHER: path.join(import.meta.dir, "release-publish.ts") },
    })
    expect(result.success, result.stderr.toString()).toBe(success)
    const calls = fs.readFileSync(path.join(directory, "calls"), "utf8")
    if (scenario === "existing") {
      expect(calls).toStartWith("checked tag\nreplace ")
      expect(calls).toContain(`--tag v${version}`)
      expect(calls).not.toContain("create ")
    } else if (scenario.startsWith("new") || scenario === "wrong Latest") {
      expect(calls).toStartWith(`checked tag\ncreate release create v${version} `)
      expect(calls).toContain(`release/asset ${notes} --verify-tag --latest=${scenario !== "new prerelease"}`)
      expect(calls.includes(" --prerelease ")).toBe(scenario === "new prerelease")
    } else {
      expect(calls).toBe("")
    }
    if (success) expect(fs.readFileSync(path.join(directory, "release-notes.md"), "utf8")).toBe(
      `Tagged notes\n\n**Full Changelog**: https://github.com/example/ycoding/compare/v0.12.2...v${version}\n`,
    )
  } finally {
    fs.rmSync(directory, { recursive: true, force: true })
  }
})

test("Cloudflare deployment requires a scoped Actions token before Wrangler runs", () => {
  const deploy = workflow.split("\n  deploy-web:")[1]
  expect(deploy).toContain("CLOUDFLARE_API_TOKEN: ${{ secrets.CLOUDFLARE_API_TOKEN }}")
  expect(deploy).toContain('test -n "$CLOUDFLARE_API_TOKEN"')
  expect(deploy?.indexOf('test -n "$CLOUDFLARE_API_TOKEN"')).toBeLessThan(
    deploy?.indexOf("bun run deploy:cloudflare") ?? -1,
  )
})

test("release contexts stay out of the version resolver's shell source", () => {
  expect(workflow).toContain("REQUESTED_RELEASE_VERSION: ${{ inputs.version }}")
  expect(workflow).toContain("RELEASE_REF_NAME: ${{ github.ref_name }}")
  expect(workflow).toContain("REQUESTED_RELEASE_TARGET: ${{ inputs.target }}")
  expect(workflow).not.toMatch(/"\$\{\{ (?:inputs.version|inputs.target|github.ref_name) \}\}"/)
})

test("release source checks cover Interaction and stored OpenAI Responses without live services", () => {
  const verify = workflowJob(workflow, "verify-source")
  const expected = [
    ["Verify Interaction wire and runtime boundaries", "types", [
      "./test/interaction-chrome.test.ts", "./test/interaction-macos.test.ts", "./test/session-interaction.test.ts", "./test/interaction-platform.test.ts",
    ]],
    ["Verify stored OpenAI Responses continuation", "types", [
      "./test/provider/openai-responses.test.ts", "./test/openai-api-key-cache-boundary.test.ts",
    ]],
    ["Verify Interaction connector and extension", "cli", [
      "./test/remote-interaction.test.ts", "./test/interaction-chrome-controller.test.js",
    ]],
  ] as const
  for (const [name, suite, files] of expected) {
    const step = verify.split(`      - name: ${name}\n`)[1]?.split("\n      - name: ")[0] ?? ""
    expect(step).toContain(`if: matrix.suite == '${suite}'`)
    expect(step).not.toMatch(/test-integration|\.integration\.test|smoke:/)
    for (const file of files) expect(step).toContain(file)
  }
})

function resolveReleaseVersion(directory: string, envFile: string, input: Record<string, string>) {
  return Bun.spawnSync(["bash", path.join(import.meta.dir, "release-version.sh")], {
    cwd: directory,
    env: { PATH: process.env.PATH, GITHUB_ENV: envFile, ...input },
    stdout: "pipe",
    stderr: "pipe",
  })
}

test.each([
  ["0.12.0-rc.1+build.2", "preview", "branch", "0.12.0-rc.1+build.2"],
  ["", "v0.12.0", "tag", "0.12.0"],
  ["", "v0.13.0", "tag", "0.13.0"],
  ["", "v0.11.0-preview", "branch", "0.13.1"],
  ["0.12.04", "preview", "branch", null],
  ["0.12.0-rc.01", "preview", "branch", null],
  ["0.12.0\nANOTHER=value", "preview", "branch", null],
  ["0.12.0$(printf unexpected)", "preview", "branch", null],
  ["", "v0.12.0/invalid", "tag", null],
])("release version validates the selected input before environment export (%j, %j, %s)", (requested, ref, type, expected) => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "ycoding-release-version-"))
  try {
    const envFile = path.join(directory, "github-env")
    const initial = "EXISTING=value\n"
    fs.writeFileSync(envFile, initial)
    fs.mkdirSync(path.join(directory, "docs/releases"), { recursive: true })
    for (const version of ["0.12.0", "0.12.0-rc.1+build.2", "0.12.2", "0.13.1", "0.13.0"]) {
      fs.writeFileSync(path.join(directory, `docs/releases/v${version}.md`), "Release notes\n")
    }
    const result = resolveReleaseVersion(directory, envFile, {
      REQUESTED_RELEASE_VERSION: requested, RELEASE_REF_NAME: ref, RELEASE_REF_TYPE: type,
    })
    expect(result.exitCode, result.stderr.toString()).toBe(expected === null ? 1 : 0)
    expect(result.stdout.toString()).toBe("")
    expect(result.stderr.toString()).toBe(expected === null ? "Invalid release version\n" : "")
    expect(fs.readFileSync(envFile, "utf8")).toBe(
      expected === null ? initial : `${initial}RELEASE_VERSION=${expected}\nYCODING_VERSION=${expected}\n`,
    )
  } finally {
    fs.rmSync(directory, { recursive: true, force: true })
  }
})

test.each(["missing", "empty"])("a release with %s notes fails before exporting its version", (notes) => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "ycoding-release-notes-"))
  try {
    const envFile = path.join(directory, "github-env")
    fs.writeFileSync(envFile, "")
    if (notes === "empty") {
      fs.mkdirSync(path.join(directory, "docs/releases"), { recursive: true })
      fs.writeFileSync(path.join(directory, "docs/releases/v0.13.0.md"), "")
    }
    const result = resolveReleaseVersion(directory, envFile, { REQUESTED_RELEASE_VERSION: "0.13.0" })
    expect(result.exitCode, result.stderr.toString()).toBe(1)
    expect(fs.readFileSync(envFile, "utf8")).toBe("")
  } finally {
    fs.rmSync(directory, { recursive: true, force: true })
  }
})

test.each([
  ["refs/tags/v0.13.0", 0, ""],
  ["refs/tags/v0.12.2", 1, "Release version does not match the pushed tag\n"],
])("release version binds exports to a synthetic tag push for %s", (ref, exitCode, diagnostic) => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "ycoding-release-tag-version-"))
  try {
    const envFile = path.join(directory, "github-env")
    fs.writeFileSync(envFile, "")
    fs.mkdirSync(path.join(directory, "docs/releases"), { recursive: true })
    fs.writeFileSync(path.join(directory, "docs/releases/v0.13.0.md"), "Release notes\n")
    const result = resolveReleaseVersion(directory, envFile, {
      GITHUB_EVENT_NAME: "push", GITHUB_REF: ref, RELEASE_REF_TYPE: "tag", RELEASE_REF_NAME: "v0.13.0",
    })
    expect(result.exitCode, result.stderr.toString()).toBe(exitCode)
    expect(result.stderr.toString()).toBe(diagnostic)
    expect(fs.readFileSync(envFile, "utf8")).toBe(exitCode === 0 ? "RELEASE_VERSION=0.13.0\nYCODING_VERSION=0.13.0\n" : "")
  } finally {
    fs.rmSync(directory, { recursive: true, force: true })
  }
})

test("release workflow verifies the web application and relay before the Cloudflare build", () => {
  expect(workflow).toContain("bun test --cwd apps/web ./src/content/changelog.test.ts")
  expect(workflow).toContain("bun test --cwd packages/remote ./test/contract.test.ts")
  expect(workflow).toContain("bun run build:web")
  expect(workflow).toContain("bun test --cwd infra/cloudflare ./test/mcp-boundary.test.ts")
  expect(workflow).toContain("bun run build:cloudflare")
  expect(workflow.indexOf("bun run build:web")).toBeLessThan(workflow.indexOf("bun run build:cloudflare"))
  expect(workflow).toContain("bun test --cwd packages/cli ./test/import-boundaries.test.ts")
  expect(workflow).not.toContain("bun run test:integration:browser")
  expect(workflow).not.toContain("isolated-browser-smoke.ts")
})

test("the verified Web artifact contains only the current Web build", () => {
  const source = workflowJob(workflow, "verify-source")
  expect(source).not.toContain("BUN_WEB_SOURCE")
  expect(source).not.toContain("--bun-dist")
  expect(source.indexOf("bun run build:web")).toBeLessThan(source.indexOf("name: verified-web"))
  expect(source.match(/name: verified-web/g)).toHaveLength(1)
})

test("active source checks select named files without package-wide test commands", () => {
  const source = [workflowJob(workflow, "verify-source"), workflowJob(testWorkflow, "source")].join("\n")
  for (const script of ["test:web", "test:remote", "test:integration:web", "test:cloudflare", "test:extension"])
    expect(source).not.toContain(`bun run ${script}`)
  const commands = source.split("\n").filter((line) => /\bbun test\b/.test(line))
  expect(commands.length).toBeGreaterThan(10)
  for (const command of commands) {
    expect(command).not.toMatch(/\*|\?[^\s]*\.test/)
    const args = Array.from(command.replace(/^.*?\bbun test\s+/, "").matchAll(/"([^"]*)"|'([^']*)'|\S+/g),
      ([token, doubleQuoted, singleQuoted]) => doubleQuoted ?? singleQuoted ?? token,
    )
    const files = args.filter((argument, index) =>
      !argument.startsWith("-") && !["--cwd", "--timeout", "-t"].includes(args[index - 1] ?? ""),
    )
    expect(files.length, command).toBeGreaterThan(0)
    for (const file of files) expect(file, command).toMatch(/\.test\.[jt]sx?$/)
  }
})

test("active test manifests resolve every selected file in its owning directory", async () => {
  const source = [workflowJob(workflow, "verify-source"), darwinBuild, workflowJob(testWorkflow, "source"), workflowJob(testWorkflow, "build")].join("\n      - name:")
  for (const step of source.split("\n      - name:")) {
    for (const command of step.split("\n").filter((line) => /\bbun test\b/.test(line))) {
      const cwd = /--cwd\s+(\S+)/.exec(command)?.[1] ?? /\n        working-directory: (\S+)/.exec(step)?.[1] ?? "."
      const files = command.match(/(?:\.\/|test\/|\$GITHUB_WORKSPACE\/)[\w/.-]+\.test\.[jt]sx?/g) ?? []
      expect(files.length).toBeGreaterThan(0)
      for (const file of files) {
        const selected = file.startsWith("$GITHUB_WORKSPACE/")
          ? file.slice("$GITHUB_WORKSPACE/".length)
          : path.join(cwd, file)
        expect(await Bun.file(path.join(import.meta.dir, "..", selected)).exists(), selected).toBe(true)
      }
    }
  }
})

for (const [name, file, retained, excluded] of [
  ["connector", "./test/remote-bridge.test.ts", ["remote bridge", "quota observations use the global control frame without Session subscriptions or private fields", "global Dots reads remain available during a pending write without Session inventory"], ["MCP Events relay authorization budget", "relay MCP mutation lanes", "MCP event authority uses the current connector credential and cancels on detach", "connector reconnect discards registered apps without renewing old access", "connector reconnect retires MRTR tokens and observations while preserving uncertain exchange holds", "relay MCP state is acknowledged only for the current enable epoch"]],
  ["native control", "./test/remote-control.test.ts", ["remote-control wire types", "remote-control envelope", "remote-control app-server mapping", "state store persists installation and enrollment without configuration or tokens", "host enrolls, connects with headers, serves one RPC, and answers ping with pong", "enabling reports connecting before credentials resolve", "fresh host enrolls when only an old websocket URL key exists", "fresh host refreshes saved enrollment and uses the refreshed token", "refresh 404 deletes the enrollment and re-enrolls; unrecognized enroll 404 preserves and fails closed"], ["socket sends handshake headers over a local websocket"]],
  ["native access", "./test/remote-access.test.ts", ["global Dots operations need no Session inventory and preserve exact revision and conflicts"], ["global Dots local adapter sends no Session or Location and only revision-fenced fields"]],
  ["helper", "./test/computer-use-packaging.test.ts", ["filters unsupported targets without planning a native helper", "plans a sibling helper for each supported macOS architecture", "signs with a configured stable identity and a secure timestamp, otherwise ad hoc", "keeps only complete artifacts when the host cannot compile the macOS helper", "plans the explicit source-development helper in Core's ignored cache", "rejects a macOS package without the signed application bundle", "rejects an unexpected macOS application bundle in a non-macOS package"], ["builds a signed YCoding Computer Use app with the product icon", "lists every desktop window with a Space placement consistent with its visibility"]],
  ["transcript", "./test/session-transcript-live-fixes.test.tsx", ["derives pending, running, terminal, cancelled, and overridden tool lifecycle states from durable time"], ["sleeping header does not warn that the machine may sleep before its keep-awake read settles", "caps large transcript at bounded mounted window"]],
  ["picker", "./test/screen/subagent-picker-capture.test.tsx", ["captures populated subagent picker states at reference terminal dimensions", "sizes picker metadata to the measured composer width with and without the docked rail"], ["renders populated subagents in the parent-session rail", "keeps the parent header status informational while subagents are active"]],
  ["Dots attribution", "./test/screen/dots.screen.test.ts", ["remote source attribution accepts resident reactive metadata"], ["stored named exchanges retain external provenance and canonical source details"]],
  ["web todo", "./test/remote-todo.test.ts", ["a connector that never answers todo.list does not hold Session hydration or raise a state notice", "a superseded same-Session read cannot overwrite reconnect's newer todo list"], ["selection reads todos, live updates replace the list, and reconnect reads again"]],
  ["web guardrail", "./test/remote-guardrail.test.ts", ["preserves inspectable guardrail metadata in the family read"], ["a human can reject a review with missing targets but cannot approve it blindly"]],
] as const)
  test(`mixed ${name} suites select only named unit and mock cases`, () => {
    const commands = workflowJob(workflow, "verify-source").split("\n").filter((line) => line.includes(file))
    expect(commands).toHaveLength(1)
    const pattern = /-t "([^"]+)"/.exec(commands[0] ?? "")?.[1] ?? ""
    expect(pattern).not.toBe("")
    const match = new RegExp(pattern)
    for (const title of retained) expect(match.test(title), title).toBe(true)
    for (const title of excluded) expect(match.test(title), title).toBe(false)
    expect(commands[0]?.match(/\.test\.[jt]sx?/g)).toHaveLength(1)
  })

test("release verification covers incomplete provider streams and disabled tool declarations", () => {
  const verify = workflowJob(workflow, "verify-source")
  const step = verify.split("      - name: Check workspace and types\n")[1]?.split("\n      - name: ")[0] ?? ""
  expect(step).toContain("if: matrix.suite == 'types'")
  expect(step).toContain('bun test --cwd packages/core ./test/aisdk.test.ts -t "AI SDK incomplete completion|AI SDK disabled-tool declarations"')
  expect(step).toContain('bun test --cwd packages/core --timeout 40000 ./test/session-runner.test.ts -t "disabled-tool declarations|rejects a declared (Google|Codex|OpenAI SDK) tool during terminal recovery|fails provider-executed tool-only terminal response recovery without a third request|fails repeated (empty|reasoning-only) responses without a third response step"')
})

test("release source gates retain native access, retirement and web unit contracts", () => {
  const verify = workflowJob(workflow, "verify-source")
  for (const file of [
    "./test/dots-context.test.ts",
    "./test/dots-access.test.ts",
    "./test/dots-access-config.test.ts",
    "./test/dots-native.test.ts",
    "./test/dots-native-admission.test.ts",
    "./test/dots-native-projection.test.ts",
    "./test/dots-native-decisions.test.ts",
    "./test/dots-native-source.test.ts",
    "./test/dots-retirement.test.ts",
    "./test/dots-retirement-promotion.test.ts",
    "./test/native-dots-only.test.ts",
    "./test/dots-access-contract.test.ts",
    "./test/dots-report-state.test.ts",
    "./test/dots-peer.test.ts",
    "./test/dots-codegen.test.ts",
    "./test/dots-connection.test.ts",
    "./test/dots-connection-dialog.test.tsx",
    "./test/dots-access-boundary.test.ts",
    "./test/dots-delegation-review.test.tsx",
    "./test/screen/dots.screen.test.ts",
    "./src/remote/autonomy.test.ts",
    "./src/remote/ui/composer-layout.test.ts",
    "./src/remote/ui/settings-layout.test.ts",
    "./src/remote/ui/status-bar.test.ts",
    "./src/remote/ui/todo-panel.test.ts",
    "./src/remote/ui/usage-accounting.test.ts",
    "./src/remote/ui/usage-filters.test.ts",
    "./src/remote/ui/usage-layout.test.ts",
  ]) expect(verify).toContain(file)
  for (const file of ["remote-retirement", "remote-decision-boundary", "remote-control-config", "remote-control-native", "remote-control-native-escalation", "remote-control-projection", "remote-control-sequence", "remote-control-stream-isolation", "mcp-boundary"])
    expect(verify).toContain(`./test/${file}.test.ts`)
  for (const file of ["remote-mcp", "remote-mcp-schemas", "remote-mcp-directory", "mcp-consent", "mcp-router", "dots-exchange", "dots-report-tool", "dots-session"])
    expect(verify).not.toContain(`./test/${file}.test.ts`)
  expect(verify).toContain("bun test --cwd apps/web ./test/dots.test.ts ./src/remote/ui/dots-composer.test.ts")
  expect(verify).not.toContain("YCODING_WEB_CHROME")
})

test("global Dots release gates select current mocks once and leave listener acceptance local", async () => {
  const verify = workflowJob(workflow, "verify-source")
  const steps = verify.split("\n      - name: ").slice(1)
  for (const [file, suite] of [
    ["./test/dots-connection.test.ts", "tui-project"],
    ["./test/dots-connection-dialog.test.tsx", "tui-project"],
    ["./test/dots-native.test.ts", "tui-project"],
    ["./test/remote-control-native.test.ts", "cli"],
    ["./test/remote-control-sequence.test.ts", "cli"],
  ] as const) {
    const selected = steps.filter((step) => step.split("\n").some((line) => /\bbun test\b/.test(line) && line.includes(file)))
    expect(selected, file).toHaveLength(1)
    expect(selected[0]).toContain(`if: matrix.suite == '${suite}'`)
    const commands = selected[0]!.split("\n").filter((line) => /\bbun test\b/.test(line) && line.includes(file))
    expect(commands, file).toHaveLength(1)
    expect(commands[0]).not.toMatch(/\s-t\s/)
  }
  for (const [file, title] of [
    ["./test/remote-access.test.ts", "global Dots operations need no Session inventory and preserve exact revision and conflicts"],
    ["./test/remote-bridge.test.ts", "global Dots reads remain available during a pending write without Session inventory"],
  ] as const) {
    const commands = verify.split("\n").filter((line) => /\bbun test\b/.test(line) && line.includes(file))
    expect(commands).toHaveLength(1)
    expect(new RegExp(/-t "([^"]+)"/.exec(commands[0] ?? "")?.[1] ?? "^$").test(title)).toBe(true)
    expect(await Bun.file(path.join(import.meta.dir, "../packages/cli", file)).text()).toContain(`test("${title}"`)
  }
  for (const file of ["./test/prompt/dots-access.test.ts", "./test/dots-access-palette.test.tsx", "./test/screen/dots-connection.screen.test.ts"])
    expect(verify).not.toContain(file)
  expect(await Bun.file(path.join(import.meta.dir, "../packages/tui/test/screen/dots-connection.screen.test.ts")).exists()).toBe(true)
})

test("release source gates select native task delegation and question grading", () => {
  const verify = workflowJob(workflow, "verify-source")
  for (const file of [
    "./test/question-grading.test.ts",
    "./test/yolo-decision.test.ts",
    "./test/form.test.ts",
    "./test/cli/tui/form.test.tsx",
  ])
    expect(verify).toContain(file)
  expect(verify).toContain("bun test --cwd packages/schema ./test/form.test.ts")
  expect(verify).toContain(
    'bun test --cwd packages/core --timeout 40000 ./test/yolo-decision.test.ts -t "graded values retain their original mapping when an environment credential rotates during evaluation"',
  )
  expect(verify).toContain(
    "graded values retain their original mapping when an environment credential rotates during evaluation",
  )
  const questionGate =
    verify.split("      - name: Verify question grading and native Form views\n")[1]?.split("\n      - name: ")[0] ?? ""
  expect(questionGate).toContain("if: matrix.suite == 'tui-project'")
  expect(questionGate).toContain(
    'bun test --cwd packages/tui --timeout 40000 ./test/cli/tui/inline-tool-wrap-snapshot.test.tsx -t "filters malformed nested tool wire data|preserves native question selection modes|renders parsed multi-choice recommendations"',
  )
})

test("release source gates select Form, access clients, model-selection and runner regressions", () => {
  const verify = workflowJob(workflow, "verify-source")
  for (const file of [
    "./src/remote/form-contract.test.ts",
    "./src/remote/question-history.test.ts",
    "./test/session-orchestration.test.ts",
    "./test/subagent-model-selection.test.ts",
    "./test/session-step-boundary.test.ts",
    "./test/session-subagent-model-switch.test.ts",
    "./test/subagent-model-codegen.test.ts",
    "./test/dots-access.test.ts",
    "./test/subagent-model-boundary.test.ts",
    "./test/cli/tui/subagent-model-selection.test.tsx",
    "test/session-runner.test.ts",
  ])
    expect(verify).toContain(file)
  expect(
    verify
      .split("\n")
      .some(
        (line) =>
          line.includes("bun test --cwd apps/web") &&
          line.includes("./src/remote/form-contract.test.ts") &&
          line.includes("./src/remote/question-history.test.ts"),
      ),
  ).toBe(true)
  expect(verify).toContain("Verify subagent model selection boundaries")
  expect(verify).toContain(
    "- name: Verify subagent model selection boundaries\n        if: matrix.suite == 'tui-project'\n        run: |",
  )
  for (const command of [
    "bun test --cwd packages/schema ./test/subagent-model-selection.test.ts",
    "bun test --cwd packages/core --timeout 40000 ./test/session-step-boundary.test.ts ./test/session-subagent-model-switch.test.ts",
    "bun test --cwd packages/server --timeout 40000 ./test/session-subagent-model-switch.test.ts",
    "bun test --cwd packages/client ./test/subagent-model-codegen.test.ts",
    "bun test --cwd packages/remote ./test/subagent-model-boundary.test.ts",
    "bun test --cwd packages/protocol ./test/session-orchestration.test.ts",
    "bun test --cwd packages/tui --timeout 40000 ./test/cli/tui/subagent-model-selection.test.tsx",
    "bun test --cwd packages/client ./test/dots-peer.test.ts ./test/dots-access.test.ts ./test/dots-codegen.test.ts",
  ])
    expect(verify).toContain(command)
  const runnerCases = [
    "promotes queued input after continuation ends",
    "resets the configured step allowance when steering input promotes",
    "keeps the configured step allowance when only Dots peer input promotes",
    "resets the step allowance when Dots peer input promotes with user steering",
    "resets the step allowance when an ordinary synthetic input promotes without Dots attribution",
    "promotes queued inputs one at a time in FIFO order",
    "promotes queued input after steering continuation ends",
    "promotes steers before the next queued input",
    "coalesces multiple active steering prompts into one continuation step",
    "preserves durable queued input for a later wake after interruption",
  ].join("|")
  expect(verify).toContain(`bun test --timeout 40000 test/session-runner.test.ts -t "${runnerCases}"`)
})

test("release source gates include ownership, chronology and compact-footer regressions", () => {
  const verify = workflowJob(workflow, "verify-source")
  for (const file of [
    "./src/styles/design-md.test.ts",
    "./src/content/boundary.test.ts",
    "./src/remote/ui/transcript-rows.test.ts",
    "./test/coordination-assignment.test.ts",
    "./test/coordination-hierarchy-prompt.test.ts",
    "./test/database-migration.test.ts",
    "./test/coordination-decisions-native.test.ts",
    "./test/coordination-decision-runtime.test.ts",
    "./test/coordination-instructions.test.ts",
    "./test/coordination-model-request.test.ts",
    "./test/session-projector.test.ts",
    "./test/session-footer-autonomy.test.tsx",
    "./test/theme-v1-parity.test.ts",
    "./test/isolated-browser-dialog.test.tsx",
    "./test/cli/tui/projects-layout.test.tsx",
    "./test/decision-choice-redaction.test.ts",
    "./script/migration.test.ts",
    "./test/coordination-http.test.ts",
    "./test/coordination.test.ts",
    "./test/session-text.test.ts",
    "./test/form-contract.test.ts",
    "./test/cli/tui/session-rows-chronology.test.tsx",
  ]) expect(verify).toContain(file)
  expect(darwinBuild).toContain("bun test --cwd packages/cli ./test/import-boundaries.test.ts")
})

test("test workflow verifies the web application and relay before the Cloudflare build", () => {
  expect(testWorkflow).toContain("bun test --cwd apps/web ./src/content/changelog.test.ts")
  expect(testWorkflow).toContain("bun test --cwd packages/remote ./test/contract.test.ts")
  expect(testWorkflow).toContain("bun run build:web")
  expect(testWorkflow).toContain("bun test --cwd infra/cloudflare ./test/mcp-boundary.test.ts")
  expect(testWorkflow).toContain("bun run build:cloudflare")
  expect(testWorkflow.indexOf("bun run build:web")).toBeLessThan(testWorkflow.indexOf("bun run build:cloudflare"))
})

test("release and test workflows keep both relay versions in source verification", () => {
  const releaseSource = workflowJob(workflow, "verify-source")
  for (const source of [releaseSource, workflowJob(testWorkflow, "source")]) {
    for (const check of [
      "./test/router.test.ts",
      "./test/relay-authority.test.ts",
      "./test/relay-handoff.test.ts",
      "./test/relay-http.test.ts",
      "./test/relay-mcp.test.ts",
      "./test/relay-resync.test.ts",
      "./test/remote-http.test.ts",
      "./test/remote-http-bulk.test.ts",
      "./test/remote-sync.test.ts -t 'oversized live invalidations'",
      "./test/http-bulk.test.ts",
      "./src/pwa/offline.test.ts",
      "./src/service-worker.push.test.ts",
      "bun run build:cloudflare",
    ]) expect(source).toContain(check)
    expect(source).not.toContain("wrangler dev")
  }
  expect(releaseSource).toContain("ac_wire_002_handshake_invalid_input_matrix_dispatches_nothing")
  const deploy = workflowJob(workflow, "deploy-web")
  expect(deploy).toContain("needs: [release-target, verify-source, release-tui]")
  expect(workflow).toContain("\npermissions:\n  contents: read\n")
  expect(deploy).toContain("    permissions:\n      contents: read\n    steps:")
  expect(deploy).toContain("name: verified-web\n          path: apps/web/dist")
  expect(deploy).toContain("bun run deploy:cloudflare")
})

test("release verification runs the Cloudflare typecheck through the required types leg once", () => {
  const source = workflowJob(workflow, "verify-source")
  const types = source.split("      - name: Check workspace and types\n")[1]?.split("\n      - name: ")[0] ?? ""
  const pkg = JSON.parse(fs.readFileSync(path.join(import.meta.dir, "../package.json"), "utf8"))
  expect(types).toContain("if: matrix.suite == 'types'")
  expect(types).toContain("bun run typecheck\n")
  expect(pkg.scripts.typecheck).toEndWith(" && bun run typecheck:cloudflare")
  expect(source).not.toContain("bun run typecheck:cloudflare")
  expect(workflowJob(testWorkflow, "source")).toContain("bun run typecheck:cloudflare")
})

test("active verification selects unit and mock boundaries without browser, listener or runtime suites", () => {
  for (const content of [workflowJob(workflow, "verify-source"), workflowJob(testWorkflow, "source")]) {
    for (const excluded of [
      "test:integration:", "./verify/", "./test/build-output.test.ts", "./test/commands.test.ts",
      "./test/remote-session.test.ts", "./test/remote-session-send.test.ts", "./test/remote-speed.test.ts",
      "./test/remote-control-flow.integration.test.ts", "./test/remote-goal-deadline.test.ts",
      "./test/remote-coordination.integration.test.ts",
      "./test/coordination-activation.integration.test.ts", "./test/decision-recovery.integration.test.ts",
      "./test/yolo-continuation.integration.test.ts", "./test/screen/projects-tab.screen.test.tsx",
      "./test/screen/projects-flow.screen.test.tsx", "./test/screen/session-chrome-row.screen.test.tsx",
      "./test/screen/autonomy-summaries.screen.test.tsx", "./test/screen/session-rail-design-match.test.tsx",
      "./test/screen/transcript-chronology.screen.test.tsx", "./test/screen/dots-notice-display.screen.test.ts",
      "./test/cli/tui/projects-screen.test.tsx",
      "script/release-publish.test.ts", "YCODING_WEB_CHROME", "verify-browser-host",
    ]) expect(content, excluded).not.toContain(excluded)
    expect(content).not.toContain("continue-on-error:")
    expect(content).toContain("bun test --cwd apps/web ./test/remote-store-container.test.ts")
  }
})

test("real browser, relay, publisher and runtime suites remain available locally", async () => {
  const rootPackage = JSON.parse(await Bun.file(path.join(import.meta.dir, "../package.json")).text())
  expect(rootPackage.scripts["test:integration:remote"]).toBe("bun infra/cloudflare/test/integration/real-flow.ts")
  for (const name of ["test:integration:web", "test:integration:browser", "test:integration:extension", "smoke:tui", "smoke:runtime"])
    expect(rootPackage.scripts[name]).toBeTruthy()
  for (const file of [
    "infra/cloudflare/test/integration/real-flow.ts", "script/release-publish.test.ts", "script/chrome-for-testing.test.ts",
    "packages/cli/script/isolated-browser-smoke.ts", "packages/cli/script/service-smoke.ts",
    "packages/cli/test/commands.test.ts", "packages/cli/test/remote-control-flow.integration.test.ts",
    "packages/cli/test/remote-goal-deadline.test.ts", "packages/cli/test/remote-access.test.ts",
    "packages/cli/test/remote-coordination.integration.test.ts", "packages/cli/test/coordination-activation.integration.test.ts",
    "packages/cli/test/decision-recovery.integration.test.ts", "packages/cli/test/yolo-continuation.integration.test.ts",
    "apps/web/test/build-output.test.ts", "apps/web/test/remote-session.test.ts", "apps/web/test/remote-session-send.test.ts",
    "apps/web/test/remote-speed.test.ts", "apps/web/verify/composer-controls.integration.test.ts",
    "apps/web/verify/conversation-questions.integration.test.ts", "apps/web/verify/project-notification-card.integration.test.ts",
    "apps/web/verify/model-replay.integration.test.ts", "apps/web/verify/incident-usage.integration.test.ts",
    "apps/web/verify/keep-awake-settings.integration.test.ts", "apps/web/verify/machine-row.integration.test.ts",
    "apps/web/verify/mobile-composer.integration.test.ts", "apps/web/verify/mobile-usage.integration.test.ts",
    "apps/web/verify/remote-shell-layout.integration.test.ts", "apps/web/verify/status-panel-motion.integration.test.ts",
    "apps/web/verify/todo.integration.test.ts", "apps/web/verify/usage-page.integration.test.ts",
    "packages/tui/test/screen/projects-tab.screen.test.tsx", "packages/tui/test/screen/projects-flow.screen.test.tsx",
    "packages/tui/test/screen/session-chrome-row.screen.test.tsx", "packages/tui/test/screen/autonomy-summaries.screen.test.tsx",
    "packages/tui/test/screen/session-rail-design-match.test.tsx", "packages/tui/test/screen/transcript-chronology.screen.test.tsx",
    "packages/tui/test/screen/dots-notice-display.screen.test.ts", "packages/tui/test/screen/dots.screen.test.ts",
    "packages/tui/test/cli/tui/projects-screen.test.tsx",
  ]) expect(await Bun.file(path.join(import.meta.dir, "..", file)).exists(), file).toBe(true)
})

test("release types verification checks cache invalidation before typechecking", () => {
  const step = workflow.split("      - name: Check workspace and types")[1]?.split("\n      - name:")[0] ?? ""
  const check = "bun test --cwd script ./typecheck-cache.integration.test.ts"
  expect(step).toContain("if: matrix.suite == 'types'")
  expect(step).toContain(check)
  expect(step.indexOf(check)).toBeLessThan(step.indexOf("bun run typecheck"))
})

test("Chrome pin selector names an existing source case", async () => {
  const verify = workflowJob(workflow, "verify-source")
  const selected = /bun test "\$GITHUB_WORKSPACE\/script\/chrome-for-testing\.test\.ts" -t "([^"]+)"/.exec(verify)?.[1]
  expect(selected).toBeDefined()
  const source = await Bun.file(path.join(import.meta.dir, "chrome-for-testing.test.ts")).text()
  expect([...source.matchAll(/^\s*test\("([^"]+)",/gm)].map((match) => match[1])).toContain(selected)
})

test("source verification legs start in parallel with the native builds", () => {
  const verify = workflowJob(workflow, "verify-source")
  const build = darwinBuild
  expect(parsedWorkflow.jobs["verify-source"]!.needs).toBe("release-target")
  expect(parsedWorkflow.jobs["build-desktop-runtime"]!.needs).toBe("release-target")
  expect(workflowJob(workflow, "release-target")).not.toContain("needs:")
  expect(verify).toContain("fail-fast: false")
  expect(verify).toContain("runs-on: ubuntu-24.04")
  expect(targetSuites("full")).toEqual(fullSuites)
  for (const [step, condition] of [
    ["Check workspace and types", "matrix.suite == 'types'"],
    ["Verify web application and relay", "matrix.suite == 'web'"],
    ["Build web application", "matrix.suite == 'web'"],
    ["Verify Cloudflare Worker", "matrix.suite == 'web'"],
    ["Verify CLI suites", "matrix.suite == 'cli'"],
    ["Verify Chrome extension suites", "matrix.suite == 'cli'"],
    ["Verify transcript and approval suites", "matrix.suite == 'tui-project'"],
    ["Verify typed decision suites", "matrix.suite == 'tui-project'"],
    ["Verify installer and web assets", "matrix.suite == 'web'"],
  ])
    expect(verify).toContain(`      - name: ${step}\n        if: ${condition}\n`)
  expect(verify).not.toContain("uses: ./.github/actions/verify-browser-host")
  expect(verify).toContain("bun test --cwd extensions/chrome ./test/protocol.test.js ./test/service-worker.test.js ./test/design-md.test.js")
  expect(verify).not.toContain("test:integration:")
  expect(verify).not.toContain("script/chrome-for-testing.ts")
  expect(verify).not.toContain("YCODING_TEST_ISOLATED_BROWSER_CHROME")
  expect(verify).not.toContain("YCODING_WEB_CHROME")
  expect(verify).not.toContain("puppeteer")
  expect(verify).toContain('"$GITHUB_WORKSPACE/script/chrome-for-testing.test.ts"')
  expect(verify).toContain('-t "pins one exact version whose root metadata document is the default source"')
  expect(build).toContain("bun test --cwd packages/cli ./test/import-boundaries.test.ts")
  expect(build).not.toMatch(/smoke:|service-smoke|isolated-browser-smoke|test:integration:/)
})

test("one release run gates publication and deployment on its own verification and archives", () => {
  const parsed: unknown = Bun.YAML.parse(workflow)
  expect(parsed).toHaveProperty("on.workflow_dispatch.inputs", {
    version: { description: expect.any(String), required: false, default: "" },
    target: { description: expect.any(String), required: false, type: "choice", options: ["full", "desktop", "web", "prepare"], default: "full" },
  })
  expect(parsed).toHaveProperty("on.push.tags", ["v*", "desktop-v*", "web-v*"])
  expect(parsed).toHaveProperty("concurrency", { group: "release", "cancel-in-progress": false })
  expect(parsed).toHaveProperty("permissions", { contents: "read" })
  const jobs = workflow.split("\njobs:\n")[1]!.split(/(?:^|\n)  ([\w-]+):\n/).slice(1)
  const releaseTag = "startsWith(github.ref, 'refs/tags/v') || startsWith(github.ref, 'refs/tags/desktop-v') || startsWith(github.ref, 'refs/tags/web-v')"
  const dependencies = [
    ["release-target", "resolve release target", undefined, `\${{ github.event_name == 'workflow_dispatch' || (github.event_name == 'push' && !github.event.deleted && (${releaseTag})) }}`],
    ["verify-source", "verify release source (${{ matrix.suite }})", "release-target", skipsPreparation],
    [darwinJob, "build Apple Silicon release packages", "release-target", buildsAppleRuntime],
    ["finalize-release", "finalize release archives and checksums", `[release-target, verify-source, ${darwinJob}]`, buildsDesktop],
    ["release-tui", "publish TUI release", "[release-target, finalize-release]", tuiPublication],
    ["release-desktop", "publish Desktop release", "[release-target, finalize-release]", desktopPublication],
    ["deploy-web", "deploy web (cloudflare)", "[release-target, verify-source, release-tui]", webDeployment],
  ] as const
  expect(jobs.filter((_, index) => index % 2 === 0)).toEqual(dependencies.map(([name]) => name))
  for (const [name, title, needs, condition] of dependencies) {
    const job = jobs[jobs.indexOf(name) + 1] ?? ""
    expect(parsedWorkflow.jobs[name]!.name).toBe(title)
    expect(/^    needs: (.+)$/m.exec(job)?.[1]).toBe(needs)
    expect(/^    if: (.+)$/m.exec(job)?.[1]).toBe(condition)
    expect(job).not.toMatch(/^    environment:/m)
    if (name !== "release-tui" && name !== "release-desktop") expect(job).not.toContain("contents: write")
  }
  expect(parsedWorkflow.jobs["release-tui"]!.permissions).toEqual({ contents: "write" })
  expect(parsedWorkflow.jobs["release-desktop"]!.permissions).toEqual({ contents: "write" })
  expect(parsedWorkflow.jobs["deploy-web"]!.permissions).toEqual({ contents: "read" })
  expect(parsedWorkflow.jobs["finalize-release"]!.permissions).toEqual({ contents: "read" })
  expect(workflow).not.toContain("continue-on-error:")
  expect(workflow).toContain("permissions:\n  contents: read\n")
  const verify = workflowJob(workflow, "verify-source")
  expect(verify).not.toContain("secrets.")
  expect(verify).not.toContain("token:")
  expect(verify).not.toContain("permissions:")
  expect(verify).toContain("persist-credentials: false")
})

test("both Darwin packagers and the artifact receive the same signed runtime from their own attempt", () => {
  expect(darwinBuild.match(/^    runs-on: macos-26$/gm)).toHaveLength(1)
  expect(darwinBuild).not.toContain("actions/download-artifact@")
  const prerequisites = ["Checkout repository", "Setup Bun", "Setup Rust", "Compile Apple Silicon release runtime", "Import macOS signing identity", "Sign and stage Apple Silicon release runtime", "Upload Apple Silicon release runtime", "Stage native executables", "Build desktop app", "Remove macOS signing keychain"]
  for (const name of prerequisites)
    expect(darwinBuild.split(`      - name: ${name}\n`)).toHaveLength(2)
  const compile = darwinStep("Compile Apple Silicon release runtime")
  expect(compile).toContain('compile-release "$RUNNER_TEMP/ycoding-runtime"')
  expect(compile).not.toContain("codesign")
  const stage = darwinStep("Sign and stage Apple Silicon release runtime")
  expect(stage).toContain("id: runtime")
  const signer = "9dd524184b0db949ffac7f0ada0ae860ac7f5f85"
  const stages = [
    'set -euo pipefail',
    'runtime="$RUNNER_TEMP/runtime-signing/ycoding-runtime"',
    'install -m 755 "$RUNNER_TEMP/ycoding-runtime" "$runtime"',
    `codesign --sign ${signer} --force --timestamp=none --identifier app.ycoding.runtime "$runtime"`,
    'codesign --verify --strict -R "$requirement" "$runtime"',
    'test "$(lipo -archs "$runtime")" = arm64',
    'test "$(unset YCODING_VERSION; "$runtime" --version)" = "ycoding-runtime $RELEASE_VERSION"',
    'bun packages/cli/script/runtime.ts stage-release "$runtime" "$RUNNER_TEMP/release-runtime"',
    'cmp "$runtime" "$RUNNER_TEMP/release-runtime/ycoding-runtime"',
    'codesign --verify --strict -R "$requirement" "$RUNNER_TEMP/release-runtime/ycoding-runtime"',
    'shasum -a 256 < "$RUNNER_TEMP/release-runtime/receipt.json"',
    `printf 'receipt-sha256=%s\\n' "$digest" >> "$GITHUB_OUTPUT"`,
  ].map((command) => stage.indexOf(command))
  expect(stage).toContain(`requirement='=identifier "app.ycoding.runtime" and certificate leaf = H"${signer}"'`)
  expect(stages.every((index) => index >= 0)).toBe(true)
  expect(stages).toEqual([...stages].sort((a, b) => a - b))
  const upload = darwinStep("Upload Apple Silicon release runtime")
  expect(upload).toContain("uses: actions/upload-artifact@")
  expect(upload).toContain("name: release-runtime-darwin-arm64-${{ github.run_attempt }}")
  expect(upload).toContain("if-no-files-found: error")
  expect(jobStep(darwinJob, "Upload Apple Silicon release runtime").with?.path).toBe(
    "${{ runner.temp }}/release-runtime/ycoding-runtime\n${{ runner.temp }}/release-runtime/receipt.json\n",
  )
  const order = prerequisites.map((name) => darwinBuild.indexOf(`- name: ${name}\n`))
  expect(order).toEqual([...order].sort((a, b) => a - b))
  const producer = darwinBuild.slice(0, order[4])
  expect(producer).not.toContain("secrets.")
  for (const name of ["YCODING_MACOS_SIGNING_P12", "YCODING_MACOS_SIGNING_PASSWORD"]) {
    expect([...darwinBuild.matchAll(new RegExp(`secrets\\.${name}`, "g"))]).toHaveLength(1)
    expect(darwinStep("Import macOS signing identity")).toContain(`secrets.${name}`)
  }
  for (const name of ["Stage native executables", "Build desktop app"])
    expect(darwinStep(name)).toContain("RECEIPT_SHA256: ${{ steps.runtime.outputs.receipt-sha256 }}")
  expect(darwinStep("Stage native executables")).toContain('bash script/runtime-receipt.sh verify "$RUNNER_TEMP/release-runtime" "$staging/ycoding-runtime"')
  expect(darwinStep("Stage native executables")).toContain(String.raw`codesign --verify --strict -R "=identifier \"app.ycoding.runtime\" and certificate leaf = H\"$YCODING_MACOS_SIGNING_SHA1\"" "$staging/ycoding-runtime"`)
  expect(darwinStep("Build desktop app")).toContain("YCODING_RELEASE_RUNTIME_DIR: ${{ runner.temp }}/release-runtime\n")
  expect(darwinStep("Verify packaged macOS signatures")).toContain('cmp "$payload/ycoding-runtime" "$RUNNER_TEMP/release-runtime/ycoding-runtime"')
  expect(darwinStep("Verify archived Desktop signatures")).toContain('cmp "$runtime" "$RUNNER_TEMP/release-runtime/ycoding-runtime"')
})

test("Apple Silicon compilation runs on a cache miss and uploads only real Cargo timings", () => {
  const compile = jobStep(darwinJob, "Compile Apple Silicon release runtime")
  expect(compile.id).toBe("compile-runtime")
  expect(compile.if).toBe(needsNativeCompile)
  expect(compile.env?.MODELS_DEV_API_JSON).toBe("")
  expect(compile.run).toContain('bun packages/cli/script/runtime.ts compile-release "$RUNNER_TEMP/ycoding-runtime"')
  expect(jobStep(darwinJob, "Compile native release launchers").if).toBe(needsNativeCompile)
  expect(jobStep(darwinJob, "Verify unsigned Apple Silicon executables").if).toBeUndefined()
  expect(darwinBuild).not.toMatch(/sccache|bin-ycoding-runtime\*|RUSTC_WRAPPER/i)
  const timings = jobStep(darwinJob, "Upload release build timings")
  expect(timings.if).toBe(`steps.compile-runtime.outcome == 'success' && (${packagesAppleRuntime})`)
  expect(timings.uses).toMatch(/^actions\/upload-artifact@[a-f0-9]{40}$/)
  expect(timings.with).toEqual({
    name: 'release-runtime-timings-${{ github.run_attempt }}', path: "rust/target/cargo-timings/",
    "if-no-files-found": "error", "retention-days": 1,
  })
})

test.each(["complete", "missing executable", "wrong architecture"] as const)("a restored native cache uses the warm path only for a complete arm64 set: %s", (state) => {
  const probe = jobStep(darwinJob, "Check prepared Apple Silicon executables")
  expect(probe.id).toBe("prepared")
  expect(probe.if).toBe("steps.native-cache.outcome == 'success' && steps.native-cache.outputs.cache-hit == 'true'")
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "ycoding-prepared-executables-"))
  try {
    const output = path.join(directory, "output")
    fs.writeFileSync(output, "")
    fs.mkdirSync(path.join(directory, "launchers"))
    for (const binary of ["ycoding-runtime", "launchers/ycoding-desktop", "launchers/ycoding-tui"]) {
      if (state === "missing executable" && binary.endsWith("ycoding-tui")) continue
      fs.writeFileSync(path.join(directory, binary), state === "wrong architecture" && binary.endsWith("ycoding-runtime") ? "x86_64\n" : "arm64\n", { mode: 0o755 })
    }
    const result = Bun.spawnSync(["bash", "-c", `lipo() { test "$1" = -archs && cat "$2"; }\n${probe.run}`], {
      env: { PATH: process.env.PATH, RUNNER_TEMP: directory, GITHUB_OUTPUT: output }, stdout: "pipe", stderr: "pipe",
    })
    expect(result.exitCode, result.stderr.toString()).toBe(0)
    expect(fs.readFileSync(output, "utf8")).toBe(state === "complete" ? "usable=true\n" : "")
    expect(result.stdout.toString()).toContain(state === "complete" ? "reusing" : "compiling")
  } finally {
    fs.rmSync(directory, { recursive: true, force: true })
  }
})

test("test workflow saves generic Rust dependency caches only after workspace artifacts are removed", () => {
  const saves = [
    ["build", "Save Rust dependencies", "needs.build-inputs.outputs.native != 'false' && steps.rust.outcome == 'success'", "steps.rust"],
    ["native-windows", "Save Rust dependencies", "needs.build-inputs.outputs.native != 'false' && steps.rust.outcome == 'success'", "steps.rust"],
  ] as const
  for (const [job, name, condition, id] of saves) {
    const step = workflowJob(testWorkflow, job).split(`      - name: ${name}\n`)[1]?.split("\n      - name: ")[0] ?? ""
    expect(step).toContain(`if: always() && ${condition}`)
    expect(step).toContain("uses: ./.github/actions/setup-rust/save")
    expect(step).toContain(`cache-key: \${{ ${id}.outputs.cargo-cache-key }}`)
    expect(step).toContain(`cache-hit: \${{ ${id}.outputs.cargo-cache-hit }}`)
  }
  const build = workflowJob(testWorkflow, "build")
  expect(build.indexOf("- name: Build native executable")).toBeLessThan(build.indexOf("- name: Verify Node build"))
  expect(build.indexOf("- name: Verify Node build")).toBeLessThan(build.indexOf("- name: Save Rust dependencies"))
  const verify = workflowJob(workflow, "verify-source")
  const save = verify.split("      - name: Save native contract dependencies\n")[1]?.split("\n      - name: ")[0] ?? ""
  expect(save).toContain("if: always() && (matrix.suite == 'tui-runtime' || matrix.suite == 'tui-project') && steps.native-rust.outcome == 'success'")
  expect(save).toContain("uses: ./.github/actions/setup-rust/save")
  expect(save).toContain("cache-key: ${{ steps.native-rust.outputs.cargo-cache-key }}")
  expect(save).toContain("cache-hit: ${{ steps.native-rust.outputs.cargo-cache-hit }}")
  expect(verify).toContain("      - name: Setup Rust for native contracts\n        id: native-rust\n")
  expect(verify).not.toContain("secrets.")
  for (const job of ["build", "native-windows"]) expect(workflowJob(testWorkflow, job)).not.toContain("secrets.")
})

test("source and package jobs reject unsafe tags and missing notes before setup", () => {
  for (const job of [workflowJob(workflow, "verify-source"), darwinBuild]) {
    const order = ["ref: ${{ github.sha }}", "persist-credentials: false", "- name: Verify release tag provenance",
      "bash script/release-version.sh --verify-tag", "run: bash script/release-version.sh\n", "- name: Setup Bun"].map((step) => job.indexOf(step))
    expect(order.every((index) => index >= 0)).toBe(true)
    expect(order).toEqual([...order].sort((a, b) => a - b))
  }
  expect(darwinBuild.indexOf("- name: Setup Bun")).toBeLessThan(darwinBuild.indexOf("- name: Setup Rust"))
  expect(darwinBuild.indexOf("- name: Setup Rust")).toBeLessThan(darwinBuild.indexOf("- name: Import macOS signing identity"))
})

test("release workflow builds and archives the macOS Desktop app from its native launcher", () => {
  const desktop = darwinBuild
  expect(desktop).toContain("timeout-minutes: 60")
  expect(desktop).toContain("runs-on: macos-26")
  expect(desktop).toContain("      - name: Setup Bun\n        uses: ./.github/actions/setup-bun\n        with:\n          install-flags: --frozen-lockfile\n")
  const build = '/bin/sh packages/desktop/script/build.sh --outdir="$RUNNER_TEMP/desktop"'
  const archive = 'bun script/release-archive.ts create-desktop "$RELEASE_VERSION" "$RUNNER_TEMP/desktop/YCoding Desktop.app" dist/release-archive/desktop-darwin-arm64'
  expect(darwinStep("Build desktop app")).toContain(build)
  expect(darwinStep("Build desktop app")).toContain('--executable="$RUNNER_TEMP/launchers/ycoding-desktop" --executable-sha256="$DESKTOP_LAUNCHER_SHA256"')
  expect(darwinStep("Build desktop app")).toContain('--sign-identity=9dd524184b0db949ffac7f0ada0ae860ac7f5f85')
  expect(jobStep(darwinJob, "Build desktop app").env).toEqual({
    YCODING_RELEASE_RUNTIME_DIR: "${{ runner.temp }}/release-runtime",
    RECEIPT_SHA256: "${{ steps.runtime.outputs.receipt-sha256 }}",
    DESKTOP_LAUNCHER_SHA256: "${{ steps.launchers.outputs.desktop-sha256 }}",
  })
  expect(darwinStep("Verify desktop backend version")).toContain(".version == $version and .runtimeReceiptSha256 == $receipt and .executable.inputSha256 == $launcher")
  expect(desktop).toContain(archive)
  const upload = desktop.split("      - name: Upload desktop archive\n")[1] ?? ""
  expect(upload).toContain("name: release-archive-desktop-darwin-arm64")
  expect(upload).toContain("path: dist/release-archive/desktop-darwin-arm64/")
  expect(upload).toContain("compression-level: 0")
  expect(upload).toContain("if-no-files-found: error")
  const order = ["- name: Compile native release launchers", "- name: Sign and stage Apple Silicon release runtime", build, "- name: Verify desktop backend version", archive, "- name: Verify archived Desktop signatures", "- name: Upload desktop archive"].map((marker) => desktop.indexOf(marker))
  expect(order.every((index) => index >= 0)).toBe(true)
  expect(order).toEqual([...order].sort((a, b) => a - b))
})

test("Desktop uploads its native build receipt separately from public release archives", () => {
  const desktop = darwinBuild
  const upload = darwinStep("Upload Desktop build receipt")
  expect(upload).toContain("name: desktop-build-receipt-darwin-arm64-${{ github.run_attempt }}")
  expect(upload).toContain("${{ runner.temp }}/desktop/build-receipt.json")
  expect(upload).toContain("if-no-files-found: error")
  const order = ["Build desktop app", "Verify desktop signature", "Upload Desktop build receipt", "Verify archived Desktop signatures", "Upload desktop archive"].map((name) => desktop.indexOf(`- name: ${name}\n`))
  expect(order.every((index) => index >= 0)).toBe(true)
  expect(order).toEqual([...order].sort((a, b) => a - b))
  expect(workflowJob(workflow, "finalize-release")).not.toContain("desktop-build-receipt")
  expect(workflowJob(workflow, "release-tui")).not.toContain("desktop-build-receipt")
})

test("release workflow signs the desktop app with the pinned self-signed identity, verifies it and always removes the keychain", () => {
  const desktop = darwinBuild
  const importStep = darwinStep("Import macOS signing identity")
  const build = darwinStep("Build desktop app")
  const verify = darwinStep("Verify desktop signature")
  const cleanup = darwinStep("Remove macOS signing keychain")
  expect(importStep).toContain("        env:\n          YCODING_MACOS_SIGNING_P12: ${{ secrets.YCODING_MACOS_SIGNING_P12 }}\n          YCODING_MACOS_SIGNING_PASSWORD: ${{ secrets.YCODING_MACOS_SIGNING_PASSWORD }}\n          YCODING_MACOS_SIGNING_IDENTITY: YCoding Code Signing\n          YCODING_MACOS_SIGNING_SHA1: 9dd524184b0db949ffac7f0ada0ae860ac7f5f85\n")
  for (const command of [
    'security create-keychain -p "$keychain_password" "$keychain"',
    'security import "$RUNNER_TEMP/ycoding-signing.p12" -k "$keychain" -P "$YCODING_MACOS_SIGNING_PASSWORD" -T /usr/bin/codesign',
    'security set-key-partition-list -S apple-tool:,apple: -s -k "$keychain_password" "$keychain"',
    'security list-keychains -d user -s "$keychain" ${original[@]+"${original[@]}"}',
    'echo "::add-mask::$keychain_password"',
    'grep -F "$(printf \'%s\' "$YCODING_MACOS_SIGNING_SHA1" | tr a-f A-F) \\"$YCODING_MACOS_SIGNING_IDENTITY\\""',
  ])
    expect(importStep).toContain(command)
  expect(importStep).not.toContain("|| true")
  expect(importStep).not.toContain("login.keychain")
  const outside = desktop.replace(importStep, "")
  expect(outside).not.toContain("secrets.")
  expect(outside).not.toContain("YCODING_MACOS_SIGNING_P12")
  expect(outside).not.toContain("YCODING_MACOS_SIGNING_PASSWORD")
  expect(build).toContain('--sign-identity=9dd524184b0db949ffac7f0ada0ae860ac7f5f85')
  expect([...build.matchAll(/^          ([A-Z0-9_]+):/gm)].map((match) => match[1]).sort()).toEqual([
    "DESKTOP_LAUNCHER_SHA256", "RECEIPT_SHA256", "YCODING_RELEASE_RUNTIME_DIR",
  ])
  expect(verify).toContain(`codesign --verify --deep --strict -R '=identifier "app.ycoding.desktop" and certificate leaf = H"9dd524184b0db949ffac7f0ada0ae860ac7f5f85"' "$RUNNER_TEMP/desktop/YCoding Desktop.app"`)
  expect(cleanup).toContain(`        if: always() && (${packagesAppleRuntime})\n`)
  const archived = darwinStep("Verify archived Desktop signatures")
  expect(archived).toContain('certificate leaf = H"9dd524184b0db949ffac7f0ada0ae860ac7f5f85"')
  expect(archived).toContain('codesign --verify --deep --strict -R "$requirement" "$app"')
  expect(archived).toContain('runtime="$app/Contents/Resources/backend/ycoding-runtime"')
  expect(archived).toContain('executable:Contents/MacOS/ycoding-desktop manifest:Contents/Resources/backend-manifest.json')
  expect(desktop.indexOf("- name: Verify archived Desktop signatures")).toBeLessThan(desktop.indexOf("- name: Upload desktop archive"))
  for (const command of ['security list-keychains -d user -s "${original[@]}"', 'security delete-keychain "$keychain"', 'rm -f "$RUNNER_TEMP/ycoding-signing.p12"'])
    expect(cleanup).toContain(command)
  const order = ["- name: Compile native release launchers", "- name: Import macOS signing identity", "- name: Build desktop app", "- name: Verify desktop signature", "- name: Upload desktop archive", "- name: Remove macOS signing keychain"].map((marker) => desktop.indexOf(marker))
  expect(order.every((index) => index >= 0)).toBe(true)
  expect(order).toEqual([...order].sort((a, b) => a - b))
  expect(desktop.indexOf("bun script/release-archive.ts create-desktop")).toBeGreaterThan(desktop.indexOf("- name: Verify desktop signature"))
})

test.each([0, 42])("desktop signature verification passes the pinned requirement and propagates codesign exit %i", (status) => {
  const run = jobStep(darwinJob, "Verify desktop signature").run
  expect(run).toBeDefined()
  const result = Bun.spawnSync(["bash", "-euo", "pipefail", "-c", `
codesign() { printf '%s\\n' "$@"; return "$SIGNATURE_EXIT"; }
${run}
printf '%s\\n' VERIFIED
`], {
    env: { ...process.env, RUNNER_TEMP: "/tmp/release runner", SIGNATURE_EXIT: String(status) },
    stdout: "pipe", stderr: "pipe",
  })
  expect(result.exitCode, result.stderr.toString()).toBe(status)
  expect(result.stdout.toString().trimEnd().split("\n")).toEqual([
    "--verify", "--deep", "--strict", "-R",
    '=identifier "app.ycoding.desktop" and certificate leaf = H"9dd524184b0db949ffac7f0ada0ae860ac7f5f85"',
    "/tmp/release runner/desktop/YCoding Desktop.app",
    ...(status === 0 ? ["VERIFIED"] : []),
  ])
})

test.each(["lightweight", "annotated", "moved", "deleted", "off main", "wrong checkout"].flatMap((scenario) => ["v", "desktop-v", "web-v"].map((prefix) => [scenario, prefix])))("release provenance reads main and the exact incoming tag: %s (%s)", (scenario, prefix) => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "ycoding-release-ancestry-"))
  try {
    const git = (cwd: string, args: string[], stdin = "") => {
      const result = Bun.spawnSync(["git", ...args], { cwd, stdin: Buffer.from(stdin), stdout: "pipe", stderr: "pipe" })
      if (result.exitCode !== 0) throw new Error(result.stderr.toString())
      return result.stdout.toString().trim()
    }
    const remote = path.join(directory, "origin.git")
    git(directory, ["init", "--quiet", "--bare", remote])
    const tree = git(remote, ["mktree"])
    const author = "Release Fixture <release@example.test> 0 +0000"
    const commit = (label: string, parent?: string) => git(remote, ["hash-object", "-t", "commit", "-w", "--stdin"],
      [`tree ${tree}`, ...(parent ? [`parent ${parent}`] : []), `author ${author}`, `committer ${author}`, "", label, ""].join("\n"))
    const released = commit("release")
    const main = commit("main", released)
    const outside = commit("other branch", released)
    const sha = scenario === "off main" ? outside : released
    const ref = `refs/tags/${prefix}0.13.2`
    git(remote, ["update-ref", "refs/heads/main", main])
    git(remote, ["update-ref", "refs/heads/other", outside])
    git(remote, ["update-ref", "refs/tags/v0.13.1", main])
    if (scenario !== "deleted") {
      const tag = scenario === "annotated"
        ? git(remote, ["mktag"], `object ${sha}\ntype commit\ntag ${prefix}0.13.2\ntagger ${author}\n\nRelease\n`)
        : scenario === "moved" ? main : sha
      git(remote, ["update-ref", ref, tag])
    }
    const checkout = path.join(directory, "checkout")
    git(directory, ["init", "--quiet", checkout])
    git(checkout, ["remote", "add", "origin", pathToFileURL(remote).href])
    git(checkout, ["fetch", "--depth=1", "--no-tags", "origin", scenario === "wrong checkout" ? main : sha])
    git(checkout, ["checkout", "--quiet", "--detach", "FETCH_HEAD"])
    const result = Bun.spawnSync(["bash", path.join(import.meta.dir, "release-version.sh"), "--verify-tag"], {
      cwd: checkout,
      env: { ...process.env, GITHUB_EVENT_NAME: "push", GITHUB_REF: ref, GITHUB_SHA: sha, GIT_TERMINAL_PROMPT: "0" },
      stdout: "pipe", stderr: "pipe",
    })
    const accepted = scenario === "lightweight" || scenario === "annotated"
    expect(result.exitCode === 0, result.stderr.toString()).toBe(accepted)
    if (accepted) {
      expect(git(checkout, ["for-each-ref", "--format=%(refname)", "refs/tags"])).toBe(ref)
      expect(git(checkout, ["rev-parse", "refs/remotes/origin/main"])).toBe(main)
    } else if (scenario === "deleted" || scenario === "wrong checkout") {
      expect(git(checkout, ["for-each-ref", "--format=%(refname)", "refs/remotes/origin", "refs/tags"])).toBe("")
    }
  } finally {
    fs.rmSync(directory, { recursive: true, force: true })
  }
})

test("release runs serialize without cancelling a preceding release", () => {
  expect(workflow).not.toContain("\n  isolated-browser-acceptance:")
  expect(workflow).toContain("concurrency:\n  group: release\n  cancel-in-progress: false")
})

test("obsolete Pages publishing is replaced by the web asset publisher", async () => {
  expect(await Bun.file(path.join(import.meta.dir, "../.github/workflows/pages.yml")).exists()).toBe(false)
  expect(await Bun.file(path.join(import.meta.dir, "pages.ts")).exists()).toBe(false)
  expect(await Bun.file(path.join(import.meta.dir, "pages.test.ts")).exists()).toBe(false)
  expect(await Bun.file(path.join(import.meta.dir, "build-pages.ts")).exists()).toBe(false)
  expect(await Bun.file(path.join(import.meta.dir, "build-web-assets.ts")).exists()).toBe(true)
  expect(workflow).toContain("script/build-web-assets.test.ts")
  expect(workflow).not.toContain("script/pages.test.ts")
})

const setupBun = await Bun.file(path.join(import.meta.dir, "../.github/actions/setup-bun/action.yml")).text()
const installBun = await Bun.file(path.join(import.meta.dir, "../.github/actions/install-bun/action.yml")).text()

test("every Bun-installing job installs the pinned Bun through the hardened install action", async () => {
  const workflows = path.join(import.meta.dir, "../.github/workflows")
  for (const name of ["release.yml", "test.yml", "typecheck.yml"]) {
    const content = await Bun.file(path.join(workflows, name)).text()
    expect(content).not.toContain("oven-sh/setup-bun")
    expect(content).not.toContain("bun-download-url")
    expect(content).not.toContain("bun-version")
  }
  expect(setupBun).toContain("      uses: ./.github/actions/install-bun\n")
  expect(setupBun).not.toContain("oven-sh/setup-bun")
  expect(setupBun.indexOf("uses: ./.github/actions/install-bun")).toBeLessThan(setupBun.indexOf("Install dependencies"))
  for (const job of ["finalize-release", "release-tui"]) expect(workflowJob(workflow, job)).toContain("      - name: Install Bun\n        uses: ./.github/actions/install-bun\n")
  for (const job of ["verify-source", darwinJob, "deploy-web"]) expect(workflowJob(workflow, job)).toContain("uses: ./.github/actions/setup-bun")
})

test("install pins one Bun version for the release download, the setup action and the npm fallback", () => {
  const pins = installBun.match(/version=\d+\.\d+\.\d+/g) ?? []
  expect(pins).toEqual(["version=1.4.4"])
  expect(installBun).toContain("      id: bun-pin\n")
  expect(installBun).toContain("releases/download/bun-v${{ steps.bun-pin.outputs.version }}/bun-${OS}-x64-baseline.zip")
  expect(installBun).not.toContain("releases/latest")
  expect(installBun).not.toContain("latest")
  expect(installBun.match(/\n {8}bun-version: \$\{\{ steps\.bun-pin\.outputs\.version \}\}\n/g)).toHaveLength(2)
  expect(installBun.match(/\n {8}bun-download-url: \$\{\{ steps\.bun-url\.outputs\.url \}\}\n/g)).toHaveLength(2)
  expect(installBun).not.toContain("bun-version-file")
  expect(installBun).not.toContain("packageManager")
})

test("install retries the pinned Bun action once, then installs the same pinned Bun from npm and fails the job if that fails", () => {
  const pinned = "oven-sh/setup-bun@0c5077e51419868618aeaa5fe8019c62421857d6"
  expect(installBun.split(pinned)).toHaveLength(3)
  expect(installBun).toContain("      id: bun-attempt-1\n      continue-on-error: true\n")
  expect(installBun).toContain("      id: bun-attempt-2\n      if: steps.bun-attempt-1.outcome == 'failure'\n      continue-on-error: true\n")
  const fallback = installBun.split("    - name: Install Bun from the npm registry\n")[1] ?? ""
  expect(fallback).toContain("      if: steps.bun-attempt-1.outcome == 'failure' && steps.bun-attempt-2.outcome == 'failure'\n")
  expect(fallback).not.toContain("continue-on-error")
  expect(fallback).toContain("BUN_VERSION: ${{ steps.bun-pin.outputs.version }}")
  for (const entry of [
    "Linux-X64) package=@oven/bun-linux-x64-baseline",
    "macOS-X64) package=@oven/bun-darwin-x64-baseline",
    "macOS-ARM64) package=@oven/bun-darwin-aarch64",
    "Windows-X64) package=@oven/bun-windows-x64-baseline",
  ])
    expect(fallback).toContain(entry)
  expect(fallback).toContain("set -euo pipefail")
  expect(fallback).toContain('"$package@$BUN_VERSION"')
  expect(fallback).toContain('test "$installed" = "$BUN_VERSION"')
  expect(fallback).not.toContain("|| true")
  expect(installBun).not.toContain("actions/setup-node")
  expect(installBun).not.toContain("bun install")
})

test("Bun setup installs dependencies without transferring the remote package store", async () => {
  expect(setupBun).not.toContain("actions/cache")
  expect(setupBun).not.toContain("BUN_INSTALL_CACHE_DIR")
  expect(setupBun).toContain("bun install ${{ inputs.install-flags }}")
  expect(setupBun).toContain("bun install --linker hoisted ${{ inputs.install-flags }}")
  expect(await Bun.file(path.join(import.meta.dir, "../.github/workflows/bun-cache.yml")).exists()).toBe(false)
})

test("Turbo restore keys are shared across CI without hashing installed packages", async () => {
  const types = await Bun.file(path.join(import.meta.dir, "../.github/workflows/typecheck.yml")).text()
  const key = "turbo-${{ runner.os }}-${{ runner.arch }}-${{ hashFiles('turbo.json', 'tsconfig.json', 'bun.lock') }}-"
  for (const content of [workflow, testWorkflow, types]) {
    const cache = content.split("- name: Cache Turbo\n")[1]?.split("\n      - name: ")[0] ?? ""
    expect(cache).toContain(`key: ${key}\${{ github.sha }}`)
    expect(cache).toContain(`\n            ${key}\n`)
    expect(cache).not.toContain("**/")
  }
})

test("PR verification retains the standard Linux and Windows runners", async () => {
  for (const runner of ["ubuntu-24.04", "windows-2025"]) expect(testWorkflow).toContain(`host: ${runner}`)
  const types = await Bun.file(path.join(import.meta.dir, "../.github/workflows/typecheck.yml")).text()
  expect(types).toContain("runs-on: ubuntu-24.04")
})

test("local and remote Usage budgets remain explicit developer benchmarks", async () => {
  for (const [name, file] of [["core", "usage-dashboard.performance.ts"], ["cli", "remote-usage-dashboard.performance.ts"]]) {
    const pkg = await Bun.file(path.join(import.meta.dir, `../packages/${name}/package.json`)).json()
    expect(pkg.scripts["test:performance"]).toContain(`./test/${file}`)
    expect(await Bun.file(path.join(import.meta.dir, `../packages/${name}/test/${file}`)).exists()).toBe(true)
    expect(pkg.scripts.test).not.toContain("performance")
  }
  expect(await Bun.file(path.join(import.meta.dir, "../packages/core/test/usage-dashboard-performance.test.ts")).exists()).toBe(false)
  expect(workflow).not.toContain("test:performance")
  expect(testWorkflow).not.toContain("test:performance")
})

test("Windows portability regressions run directly without replacing the full unit matrix", () => {
  const portability = testWorkflow.slice(testWorkflow.indexOf("  portability:"))
  expect(portability).toContain("runs-on: windows-2025")
  expect(portability).toContain("permissions:\n      contents: read")
  expect(portability).not.toContain("checks: write")
  expect(portability).toContain("test/remote-operations.test.ts")
  expect(portability).toContain("test-integration/task-mcp-node.test.ts")
  expect(portability).toContain("test/session-guardrail-service.test.ts")
  expect(portability).toContain("test/project-inventory.test.ts")
  expect(portability).toContain("if: always()")
  expect(testWorkflow).toContain("run: GITHUB_ACTIONS=false bun turbo test")
  for (const host of ["ubuntu-24.04", "windows-2025"]) expect(testWorkflow).toContain(`host: ${host}`)
})

test("source contracts and production builds run independently while legacy jobs stay skipped", () => {
  const skipped = "    # Temporarily disabled until the Rust release; remove this job-level if to restore.\n    if: ${{ false }}\n"
  const unit = workflowJob(testWorkflow, "unit")
  const source = workflowJob(testWorkflow, "source")
  const build = workflowJob(testWorkflow, "build")
  expect(unit).toContain(skipped)
  expect(workflowJob(testWorkflow, "portability")).toContain(skipped)
  expect(unit).toContain("run: GITHUB_ACTIONS=false bun turbo test")
  expect(unit).toContain("name: Cache Turbo")
  expect(source).toContain("    needs: build-inputs\n    if: ${{ !cancelled() }}\n")
  expect(build).toContain("    needs: build-inputs\n    if: ${{ !cancelled() }}\n")
  for (const job of [source, build]) {
    expect(job).not.toContain("continue-on-error:")
    expect(job).not.toContain("actions/cache")
    expect(job).not.toContain("secrets.")
    expect(job).toContain("    permissions:\n      contents: read\n")
    expect(job).not.toContain("checks: write")
    expect(job).toContain("uses: ./.github/actions/setup-bun")
    expect(job).toContain('git config --global user.name "ycoding"')
  }
  for (const command of [
    "bun test --cwd apps/web ./src/content/changelog.test.ts",
    "bun test --cwd packages/remote ./test/contract.test.ts",
    "bun run build:web",
    "bun test --cwd infra/cloudflare ./test/mcp-boundary.test.ts",
    "bun run build:cloudflare",
    "bun run check:generated",
    "bun run script/build.ts --single",
    "bun run script/build-node.ts --single --skip-install --outdir=dist/node",
  ]) {
    expect(unit).not.toContain(command)
    expect(testWorkflow.split(command).length - 1, command).toBeGreaterThanOrEqual(1)
  }
  expect(unit).not.toContain("service-smoke")
  expect(build).not.toMatch(/service-smoke|smoke:|test:integration:/)
  expect(testWorkflow).not.toContain("\n  lifecycle:")
  expect(unit).not.toContain("runner.os == 'Linux'")
  expect(unit).not.toContain("setup-node@820762786026740c76f36085b0efc47a31fe5020 # v7.0.0\n        with:\n          node-version: \"26.4.0\"")
})

test("the independent source verification job runs the Linux-only gates in order", () => {
  const source = workflowJob(testWorkflow, "source")
  expect(source).toContain("name: source verification (linux)")
  expect(source).toContain("runs-on: ubuntu-24.04")
  expect(source).toContain("timeout-minutes: 20")
  const order = [
    "bun test --cwd apps/web ./src/content/changelog.test.ts",
    "bun test --cwd packages/remote ./test/contract.test.ts",
    "bun run build:web",
    "bun test --cwd infra/cloudflare ./test/mcp-boundary.test.ts",
    "bun run build:cloudflare",
    "bun run check:generated",
  ].map((command) => source.indexOf(command))
  expect(order.every((index) => index >= 0)).toBe(true)
  expect(order).toEqual([...order].sort((a, b) => a - b))
  expect(source).toContain("working-directory: packages/client\n        run: bun run check:generated")
  expect(source).not.toContain("matrix.")
})

test("the independent build matrix retains native and Node compilations on Linux", () => {
  const lifecycle = workflowJob(testWorkflow, "build")
  expect(lifecycle).toContain("name: native and Node builds (${{ matrix.settings.name }})")
  expect(lifecycle).toContain("fail-fast: false")
  expect(lifecycle).toContain("runs-on: ${{ matrix.settings.host }}")
  expect(lifecycle).toContain("host: ubuntu-24.04")
  expect(lifecycle).not.toContain("windows-2025")
  expect(lifecycle).toContain("shell: bash")
  expect(lifecycle.indexOf("uses: ./.github/actions/setup-rust")).toBeGreaterThan(-1)
  expect(lifecycle.indexOf("uses: ./.github/actions/setup-rust")).toBeLessThan(lifecycle.indexOf("name: Build native executable"))
  const compiled = lifecycle.split("      - name: Build native executable\n")[1]?.split("\n      - name:")[0] ?? ""
  expect(compiled).toContain("timeout-minutes: 30")
  expect(compiled).toContain("working-directory: packages/cli")
  expect(compiled).toContain("run: bun run script/build.ts --single")
  const node = lifecycle.split("      - name: Verify Node build\n")[1] ?? ""
  expect(node).toContain("if: always() && needs.build-inputs.outputs.native != 'false'")
  expect(node).toContain("timeout-minutes: 10")
  expect(node).toContain("run: bun run script/build-node.ts --single --skip-install --outdir=dist/node")
  expect(lifecycle).not.toContain("service-smoke")
  // Setup Bun installs Node 24 for dependency installation; the Node build then selects its own runtime.
  expect(setupBun).toContain('node-version: "24"')
  expect(lifecycle).not.toContain('node-version: "24"')
  expect(lifecycle).toContain('node-version: "26.4.0"')
  expect(lifecycle.indexOf("uses: ./.github/actions/setup-bun")).toBeGreaterThan(-1)
  expect(lifecycle.indexOf("uses: ./.github/actions/setup-bun")).toBeLessThan(lifecycle.indexOf('node-version: "26.4.0"'))
  expect(lifecycle.indexOf("Verify compiled service lifecycle")).toBeLessThan(lifecycle.indexOf('node-version: "26.4.0"'))
  expect(lifecycle.indexOf('node-version: "26.4.0"')).toBeLessThan(lifecycle.indexOf("Verify Node build"))
})

test("native build jobs run only for native inputs and report each skip", () => {
  expect(testWorkflow).toContain("      native: ${{ steps.select.outputs.native }}")
  for (const name of ["build", "native-windows"]) {
    const job = workflowJob(testWorkflow, name)
    const steps = job.split("\n      - name: ").slice(1)
    const skip = steps.filter((step) => step.startsWith("Report native build skip\n"))
    expect(skip).toHaveLength(1)
    expect(skip[0]).toContain("if: needs.build-inputs.outputs.native == 'false'")
    expect(skip[0]).toContain('run: echo "Native runtime build inputs are unchanged."')
    for (const step of steps.filter((step) => !step.startsWith("Report native build skip\n")))
      expect(step, step.split("\n")[0]).toMatch(/if: (?:always\(\) && )?needs\.build-inputs\.outputs\.native != 'false'/)
  }
})

test("every external action in the test workflow is pinned to a full commit", () => {
  const uses = [...testWorkflow.matchAll(/^\s+uses: (\S+)/gm)].map((match) => match[1]!)
  expect(uses.length).toBeGreaterThan(0)
  for (const action of uses) expect(action.startsWith("./") || /^[\w.-]+\/[\w.-]+@[0-9a-f]{40}$/.test(action), action).toBe(true)
})

test("release source verification runs the typed decision suites and the guardrail failure-reason regression in the TUI leg", () => {
  const verify = workflowJob(workflow, "verify-source")
  const step = verify.split("      - name: Verify typed decision suites\n")[1]?.split("\n      - name:")[0] ?? ""
  expect(step).toContain("if: matrix.suite == 'tui-project'")
  expect(step).toContain("working-directory: packages/core")
  expect(step).toContain(
    "run: bun test test/decision-agent-provider.test.ts test/decision-agent.test.ts test/decision-judgment.test.ts test/decision.test.ts test/session-guardrail-service.test.ts",
  )
  const transcript = verify.split("      - name: Verify transcript and approval suites\n")[1]?.split("\n      - name:")[0] ?? ""
  expect(transcript).toContain("working-directory: packages/tui")
  expect(transcript).toContain("test/cli/tui/permission.test.ts test/cli/tui/guardrail.test.tsx")
  expect(verify).not.toContain("continue-on-error")
  expect(Object.values(parsedWorkflow.jobs).flatMap((job) => job.steps.filter((step) => step["continue-on-error"]).map((step) => step.name))).toEqual([
    "Resolve unsigned Apple Silicon build identity", "Restore prepared Apple Silicon executables", "Save prepared Apple Silicon executables",
  ])
})

test("release excludes retired provider checks and their build credentials", () => {
  expect(JSON.stringify(parsedWorkflow.jobs["verify-source"]!.steps)).not.toMatch(/antigravity|muse/i)
  expect(workflow).not.toMatch(/YCODING_(?:ANTIGRAVITY|MUSE)_/)
})

test.each([
  ["a v tag push", { GITHUB_EVENT_NAME: "push", GITHUB_REF: "refs/tags/v0.13.2" }, "full", fullSuites],
  ["a desktop-v tag push", { GITHUB_EVENT_NAME: "push", GITHUB_REF: "refs/tags/desktop-v0.14.0" }, "desktop", fullSuites.filter((suite) => suite !== "web")],
  ["a web-v tag push", { GITHUB_EVENT_NAME: "push", GITHUB_REF: "refs/tags/web-v0.2.0" }, "web", ["types", "web"]],
  ["a tag push that ignores a stray target input", { GITHUB_EVENT_NAME: "push", GITHUB_REF: "refs/tags/web-v0.2.0", REQUESTED_RELEASE_TARGET: "desktop" }, "web", ["types", "web"]],
  ["a tag push that ignores the preparation input", { GITHUB_EVENT_NAME: "push", GITHUB_REF: "refs/tags/v0.13.7", REQUESTED_RELEASE_TARGET: "prepare", RELEASE_DEFAULT_BRANCH: "main" }, "full", fullSuites],
  ["a manual run without a target", { GITHUB_EVENT_NAME: "workflow_dispatch" }, "full", fullSuites],
  ["a manual full run", { GITHUB_EVENT_NAME: "workflow_dispatch", REQUESTED_RELEASE_TARGET: "full" }, "full", fullSuites],
  ["a manual Desktop run", { GITHUB_EVENT_NAME: "workflow_dispatch", REQUESTED_RELEASE_TARGET: "desktop" }, "desktop", fullSuites.filter((suite) => suite !== "web")],
  ["a manual Web run", { GITHUB_EVENT_NAME: "workflow_dispatch", REQUESTED_RELEASE_TARGET: "web" }, "web", ["types", "web"]],
  ["manual preparation on the configured default branch", { GITHUB_EVENT_NAME: "workflow_dispatch", GITHUB_REF: "refs/heads/trunk", REQUESTED_RELEASE_TARGET: "prepare", RELEASE_DEFAULT_BRANCH: "trunk" }, "prepare", []],
  ["a tui-v tag push", { GITHUB_EVENT_NAME: "push", GITHUB_REF: "refs/tags/tui-v0.2.0" }, null, null],
  ["a branch push", { GITHUB_EVENT_NAME: "push", GITHUB_REF: "refs/heads/main" }, null, null],
  ["a manual run with an unknown target", { GITHUB_EVENT_NAME: "workflow_dispatch", REQUESTED_RELEASE_TARGET: "tui" }, null, null],
] as const)("release target resolution for %s selects its target and source suites", (_, input, target, suites) => {
  const result = releaseTarget(input)
  expect(result.exitCode, result.stderr).toBe(target === null ? 1 : 0)
  expect(result.stdout).toBe("")
  expect(result.stderr).toBe(target === null ? "Invalid release target\n" : "")
  expect(result.output).toBe(target === null ? "" : `target=${target}\nsuites=${JSON.stringify(suites)}\n`)
})

test.each([
  ["a non-default branch", "refs/heads/feature", "main"],
  ["a tag with the default branch's name", "refs/tags/main", "main"],
  ["a missing default branch", "refs/heads/main", ""],
] as const)("manual preparation refuses %s before selecting any jobs", (_, ref, branch) => {
  const result = releaseTarget({ GITHUB_EVENT_NAME: "workflow_dispatch", GITHUB_REF: ref, REQUESTED_RELEASE_TARGET: "prepare", RELEASE_DEFAULT_BRANCH: branch })
  expect(result.exitCode).toBe(1)
  expect(result.stderr).toBe("Release cache preparation requires a manual run on the default branch\n")
  expect(result.output).toBe("")
})

test.each([
  ["a Desktop tag push", { GITHUB_EVENT_NAME: "push", GITHUB_REF: "refs/tags/desktop-v0.14.0", RELEASE_REF_TYPE: "tag", RELEASE_REF_NAME: "desktop-v0.14.0" }, "0.14.0", ""],
  ["a Web tag push", { GITHUB_EVENT_NAME: "push", GITHUB_REF: "refs/tags/web-v0.2.0", RELEASE_REF_TYPE: "tag", RELEASE_REF_NAME: "web-v0.2.0" }, "0.2.0", ""],
  ["a full tag push with only Desktop notes", { GITHUB_EVENT_NAME: "push", GITHUB_REF: "refs/tags/v0.14.0", RELEASE_REF_TYPE: "tag", RELEASE_REF_NAME: "v0.14.0" }, null, "Missing or empty release notes: docs/releases/v0.14.0.md\n"],
  ["a Desktop tag push with only shared notes", { GITHUB_EVENT_NAME: "push", GITHUB_REF: "refs/tags/desktop-v0.13.2", RELEASE_REF_TYPE: "tag", RELEASE_REF_NAME: "desktop-v0.13.2" }, null, "Missing or empty release notes: docs/releases/desktop/v0.13.2.md\n"],
  ["a Desktop tag push with an unprefixed ref name", { GITHUB_EVENT_NAME: "push", GITHUB_REF: "refs/tags/desktop-v0.14.0", RELEASE_REF_TYPE: "tag", RELEASE_REF_NAME: "v0.14.0" }, null, "Invalid release version\n"],
  ["a Web tag push with another requested version", { GITHUB_EVENT_NAME: "push", GITHUB_REF: "refs/tags/web-v0.2.0", REQUESTED_RELEASE_VERSION: "0.1.1" }, null, "Release version does not match the pushed tag\n"],
  ["a manual full run", { GITHUB_EVENT_NAME: "workflow_dispatch", REQUESTED_RELEASE_TARGET: "full" }, "0.13.2", ""],
  ["a manual Desktop run", { GITHUB_EVENT_NAME: "workflow_dispatch", REQUESTED_RELEASE_TARGET: "desktop" }, "0.13.2", ""],
  ["a manual Web run", { GITHUB_EVENT_NAME: "workflow_dispatch", REQUESTED_RELEASE_TARGET: "web" }, "0.13.2", ""],
  ["manual preparation", { GITHUB_EVENT_NAME: "workflow_dispatch", GITHUB_REF: "refs/heads/main", REQUESTED_RELEASE_TARGET: "prepare", RELEASE_DEFAULT_BRANCH: "main" }, "0.13.2", ""],
  ["manual preparation explicitly selecting a Desktop-only note", { GITHUB_EVENT_NAME: "workflow_dispatch", GITHUB_REF: "refs/heads/main", REQUESTED_RELEASE_TARGET: "prepare", RELEASE_DEFAULT_BRANCH: "main", REQUESTED_RELEASE_VERSION: "0.14.1" }, "0.14.1", ""],
  ["manual preparation explicitly selecting an empty Desktop-only note", { GITHUB_EVENT_NAME: "workflow_dispatch", GITHUB_REF: "refs/heads/main", REQUESTED_RELEASE_TARGET: "prepare", RELEASE_DEFAULT_BRANCH: "main", REQUESTED_RELEASE_VERSION: "0.14.2" }, null, "Missing or empty release notes: docs/releases/v0.14.2.md\n"],
  ["manual preparation explicitly selecting a Web-only note", { GITHUB_EVENT_NAME: "workflow_dispatch", GITHUB_REF: "refs/heads/main", REQUESTED_RELEASE_TARGET: "prepare", RELEASE_DEFAULT_BRANCH: "main", REQUESTED_RELEASE_VERSION: "0.2.0" }, null, "Missing or empty release notes: docs/releases/v0.2.0.md\n"],
  ["a manual Desktop run for an older shared note", { GITHUB_EVENT_NAME: "workflow_dispatch", REQUESTED_RELEASE_TARGET: "desktop", REQUESTED_RELEASE_VERSION: "0.13.1" }, "0.13.1", ""],
  ["a manual Web run for an older shared note", { GITHUB_EVENT_NAME: "workflow_dispatch", REQUESTED_RELEASE_TARGET: "web", REQUESTED_RELEASE_VERSION: "0.13.1" }, "0.13.1", ""],
  ["a manual Desktop run for a Desktop-only note", { GITHUB_EVENT_NAME: "workflow_dispatch", REQUESTED_RELEASE_TARGET: "desktop", REQUESTED_RELEASE_VERSION: "0.14.1" }, null, "Missing or empty release notes: docs/releases/v0.14.1.md\n"],
  ["a manual Web run for a Web-only note", { GITHUB_EVENT_NAME: "workflow_dispatch", REQUESTED_RELEASE_TARGET: "web", REQUESTED_RELEASE_VERSION: "0.2.0" }, null, "Missing or empty release notes: docs/releases/v0.2.0.md\n"],
  ["a manual Desktop run from a v tag", { GITHUB_EVENT_NAME: "workflow_dispatch", REQUESTED_RELEASE_TARGET: "desktop", RELEASE_REF_TYPE: "tag", RELEASE_REF_NAME: "v0.13.1" }, "0.13.1", ""],
  ["a manual Desktop run from a Desktop tag", { GITHUB_EVENT_NAME: "workflow_dispatch", REQUESTED_RELEASE_TARGET: "desktop", RELEASE_REF_TYPE: "tag", RELEASE_REF_NAME: "desktop-v0.14.0" }, null, "Invalid release version\n"],
  ["a manual run with an unknown target", { GITHUB_EVENT_NAME: "workflow_dispatch", REQUESTED_RELEASE_TARGET: "tui" }, null, "Invalid release target\n"],
] as const)("release version for %s requires the appropriate nonempty notes", (_, input, expected, diagnostic) => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "ycoding-release-target-version-"))
  try {
    const envFile = path.join(directory, "github-env")
    fs.writeFileSync(envFile, "")
    for (const [folder, versions] of [["", ["0.13.1", "0.13.2"]], ["desktop/", ["0.14.0", "0.14.1"]], ["web/", ["0.1.1", "0.2.0"]]] as const) {
      fs.mkdirSync(path.join(directory, "docs/releases", folder), { recursive: true })
      for (const version of versions) fs.writeFileSync(path.join(directory, `docs/releases/${folder}v${version}.md`), "Release notes\n")
    }
    fs.writeFileSync(path.join(directory, "docs/releases/desktop/v0.14.2.md"), "")
    const result = resolveReleaseVersion(directory, envFile, input)
    expect(result.exitCode, result.stderr.toString()).toBe(expected === null ? 1 : 0)
    expect(result.stdout.toString()).toBe("")
    expect(result.stderr.toString()).toBe(diagnostic)
    expect(fs.readFileSync(envFile, "utf8")).toBe(expected === null ? "" : `RELEASE_VERSION=${expected}\nYCODING_VERSION=${expected}\n`)
  } finally {
    fs.rmSync(directory, { recursive: true, force: true })
  }
})

test.each([
  ["push", "refs/tags/tui-v0.13.2", "Expected a version tag push with a commit SHA\n"],
  ["push", "refs/tags/desktop-0.13.2", "Expected a version tag push with a commit SHA\n"],
  ["push", "refs/heads/main", "Expected a version tag push with a commit SHA\n"],
  ["push", "refs/tags/web-v0.13", "Expected a version tag push with a commit SHA\n"],
  ["push", "refs/tags/desktop-v0.13.2/x", "Expected a version tag push with a commit SHA\n"],
  ["workflow_dispatch", "refs/tags/desktop-v0.13.2", "Expected a version tag push with a commit SHA\n"],
])("tag provenance for a %s of %s fails before reading Git", (event, ref, diagnostic) => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "ycoding-release-prefix-"))
  try {
    const result = Bun.spawnSync(["bash", path.join(import.meta.dir, "release-version.sh"), "--verify-tag"], {
      cwd: directory, env: { PATH: process.env.PATH, GITHUB_EVENT_NAME: event, GITHUB_REF: ref, GITHUB_SHA: "a".repeat(40) }, stdout: "pipe", stderr: "pipe",
    })
    expect(result.exitCode).toBe(1)
    expect(result.stderr.toString()).toBe(diagnostic)
  } finally {
    fs.rmSync(directory, { recursive: true, force: true })
  }
})

test("one release target job resolves the target before every other job", () => {
  const target = parsedWorkflow.jobs["release-target"]!
  expect(target["runs-on"]).toBe("ubuntu-24.04")
  expect(target.permissions).toBeUndefined()
  expect(target.outputs).toEqual({ target: "${{ steps.target.outputs.target }}", suites: "${{ steps.target.outputs.suites }}" })
  expect(target.steps.map((step) => step.name)).toEqual(["Checkout release source", "Resolve release target"])
  expect(target.steps[0]!.uses).toMatch(/^actions\/checkout@[0-9a-f]{40}$/)
  expect(target.steps[0]!.with).toEqual({ ref: "${{ github.sha }}", "fetch-depth": 1, "persist-credentials": false })
  expect(target.steps[1]).toEqual({ name: "Resolve release target", id: "target", run: "bash script/release-version.sh --target" })
  expect(workflowJob(workflow, "release-target")).not.toContain("secrets.")
  for (const [name, job] of Object.entries(parsedWorkflow.jobs))
    if (name !== "release-target") expect([job.needs].flat(), name).toContain("release-target")
  const verify = parsedWorkflow.jobs["verify-source"]!
  expect(verify.name).toBe("verify release source (${{ matrix.suite }})")
  expect(verify.strategy).toEqual({ "fail-fast": false, matrix: { suite: "${{ fromJSON(needs.release-target.outputs.suites) }}" } })
})

test("a Desktop-only release runs no Web build, upload or deployment", () => {
  expect(targetSuites("desktop")).toEqual(fullSuites.filter((suite) => suite !== "web"))
  const web = /build:web|build:cloudflare|verified-web|deploy:cloudflare/
  const steps = parsedWorkflow.jobs["verify-source"]!.steps.filter((step) => web.test(JSON.stringify(step)))
  expect(steps.map((step) => step.name)).toEqual(["Build web application", "Verify Cloudflare Worker", "Upload verified web build"])
  for (const step of steps) expect(step.if, step.name).toBe("matrix.suite == 'web'")
  for (const name of Object.keys(parsedWorkflow.jobs).filter((name) => name !== "verify-source" && name !== "deploy-web"))
    expect(JSON.stringify(parsedWorkflow.jobs[name]), name).not.toMatch(web)
  const deploy = parsedWorkflow.jobs["deploy-web"]!
  expect(deploy.if).toBe(webDeployment)
  expect(deploy.if).not.toContain("desktop")
})

test("a Web-only release builds no Desktop runtime or archive and publishes no GitHub release", () => {
  expect(targetSuites("web")).toEqual(["types", "web"])
  expect(parsedWorkflow.jobs[darwinJob]!.if).toBe(buildsAppleRuntime)
  expect(parsedWorkflow.jobs["finalize-release"]!.if).toBe(buildsDesktop)
  expect(parsedWorkflow.jobs["finalize-release"]!.needs).toContain(darwinJob)
  for (const name of ["release-tui", "release-desktop"]) expect(parsedWorkflow.jobs[name]!.needs).toContain("finalize-release")
  expect(parsedWorkflow.jobs["release-tui"]!.if).toBe(tuiPublication)
  expect(parsedWorkflow.jobs["release-desktop"]!.if).toBe(desktopPublication)
  for (const condition of [buildsDesktop, tuiPublication, desktopPublication]) expect(condition).not.toContain("'web'")
  const shared = parsedWorkflow.jobs["verify-source"]!.steps.filter((step) =>
    step.if === undefined || step.if === "github.event_name == 'push'" || step.if === "matrix.suite == 'types'" || step.if === "matrix.suite == 'web'")
  expect(shared.length).toBeGreaterThan(5)
  for (const step of shared) expect(JSON.stringify(step), step.name).not.toMatch(/release-runtime|packages\/desktop|release-archive\.ts|codesign|secrets\./)
})

test("preparation builds the full unsigned native set without running Desktop packaging checks", () => {
  expect(parsedWorkflow).toHaveProperty("env.RELEASE_DEFAULT_BRANCH", "${{ github.event.repository.default_branch }}")
  const steps = parsedWorkflow.jobs[darwinJob]!.steps
  expect(steps.filter((step) => step.if === undefined).map((step) => step.name)).toEqual([
    "Checkout repository", "Resolve release version", "Setup Bun", "Verify native build host", "Setup Rust",
    "Resolve unsigned Apple Silicon build identity", "Verify unsigned Apple Silicon executables",
  ])
  const conditional = Object.fromEntries(steps.filter((step) => step.if !== undefined).map((step) => [step.name, step.if]))
  expect(conditional).toEqual({
    "Verify release tag provenance": "github.event_name == 'push'",
    "Restore prepared Apple Silicon executables": "steps.native-key.outcome == 'success'",
    "Check prepared Apple Silicon executables": "steps.native-cache.outcome == 'success' && steps.native-cache.outputs.cache-hit == 'true'",
    "Compile Apple Silicon release runtime": needsNativeCompile,
    "Compile native release launchers": needsNativeCompile,
    "Upload release build timings": `steps.compile-runtime.outcome == 'success' && (${packagesAppleRuntime})`,
    "Sign and stage Apple Silicon release runtime": packagesAppleRuntime,
    "Upload Apple Silicon release runtime": packagesAppleRuntime,
    "Stage native executables": targetIs("full"),
    "Create and validate native archive": targetIs("full"),
    "Verify packaged macOS signatures": targetIs("full"),
    "Upload native archive": targetIs("full"),
    "Save prepared Apple Silicon executables": `${defaultBranchDispatch} && steps.native-key.outcome == 'success' && steps.native-cache.outputs.cache-hit != 'true' && (${completeNativeSet})`,
    "Remove macOS signing keychain": `always() && (${packagesAppleRuntime})`,
    ...Object.fromEntries([
      "Import macOS signing identity", "Verify standalone TUI build boundary", "Build desktop app",
      "Verify desktop backend version", "Verify desktop signature", "Upload Desktop build receipt", "Create and validate desktop archive", "Verify archived Desktop signatures",
      "Upload desktop archive",
    ].map((name) => [name, packagesAppleRuntime])),
  })
  const preparation = steps.filter((step) => step.name !== "Verify release tag provenance" &&
    step.if !== targetIs("full") && !step.if?.includes(targetIs("desktop")))
  for (const step of preparation) {
    expect(JSON.stringify(step), step.name).not.toMatch(/secrets\.|codesign|security import|stage-release|upload-artifact/)
  }
  expect(jobStep(darwinJob, "Compile Apple Silicon release runtime").run).toContain('bun packages/cli/script/runtime.ts compile-release "$RUNNER_TEMP/ycoding-runtime"')
})

test.each([
  ["full", "finalize", "ycoding-0.14.0-checksums.txt"],
  ["desktop", "finalize-desktop", "ycoding-desktop-0.14.0-checksums.txt"],
])("finalization for the %s target validates its archive set and exposes its own checksum digest", (target, mode, manifest) => {
  const step = jobStep("finalize-release", "Validate release archives and checksums")
  expect(step.id).toBe("finalize")
  expect(step.env).toEqual({ RELEASE_TARGET: "${{ needs.release-target.outputs.target }}" })
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "ycoding-release-finalize-step-"))
  try {
    fs.writeFileSync(path.join(directory, "bun"), [
      "#!/bin/sh",
      'printf "%s\\n" "$*" >> calls',
      'case "$2" in',
      '  finalize) name="ycoding-$3-checksums.txt" ;;',
      '  finalize-desktop) name="ycoding-desktop-$3-checksums.txt" ;;',
      "  *) exit 2 ;;",
      "esac",
      'mkdir -p "$5" && printf "checksums for %s\\n" "$2" > "$5/$name"',
    ].join("\n"), { mode: 0o755 })
    fs.writeFileSync(path.join(directory, "github-output"), "")
    const result = Bun.spawnSync(["bash", "-e", "-c", step.run!], {
      cwd: directory, stdout: "pipe", stderr: "pipe",
      env: { ...process.env, PATH: `${directory}:${process.env.PATH}`, RELEASE_TARGET: target, RELEASE_VERSION: "0.14.0", GITHUB_OUTPUT: path.join(directory, "github-output") },
    })
    expect(result.exitCode, result.stderr.toString()).toBe(0)
    expect(fs.readFileSync(path.join(directory, "calls"), "utf8")).toBe(`script/release-archive.ts ${mode} 0.14.0 downloaded release\n`)
    expect(fs.readdirSync(path.join(directory, "release"))).toEqual([manifest])
    const digest = new Bun.CryptoHasher("sha256").update(`checksums for ${mode}\n`).digest("hex")
    expect(fs.readFileSync(path.join(directory, "github-output"), "utf8")).toBe(`checksums-sha256=${digest}\n`)
  } finally {
    fs.rmSync(directory, { recursive: true, force: true })
  }
})

test("every published archive set is checksum-verified against the finalizer before publication", () => {
  for (const [job, download, archives, checksums] of [
    ["release-tui", "Download prepared target archives", { pattern: "release-archive-*", "merge-multiple": true }, "ycoding-$RELEASE_VERSION-checksums.txt"],
    ["release-desktop", "Download prepared Desktop archive", { name: "release-archive-desktop-darwin-arm64" }, "ycoding-desktop-$RELEASE_VERSION-checksums.txt"],
  ] as const) {
    const names = parsedWorkflow.jobs[job]!.steps.map((step) => step.name)
    expect(jobStep(job, download).with).toEqual({ path: "release", ...archives, "digest-mismatch": "error" })
    expect(jobStep(job, "Download validated checksums").with).toEqual({ name: "release-checksums-${{ env.RELEASE_VERSION }}", path: "release", "digest-mismatch": "error" })
    const verify = jobStep(job, "Verify publication inputs")
    expect(verify.env).toEqual({ EXPECTED_CHECKSUMS: "${{ needs.finalize-release.outputs.checksums-sha256 }}" })
    expect(verify.run).toBe([
      "set -euo pipefail",
      "cp LICENSE NOTICE release/",
      `printf '%s  %s\\n' "$EXPECTED_CHECKSUMS" "release/${checksums}" | sha256sum --check --strict`,
      `(cd release && sha256sum --check --strict "${checksums}")`,
    ].join("\n") + "\n")
    const order = [download, "Download validated checksums", "Verify publication inputs", "Publish GitHub release"].map((name) => names.indexOf(name))
    expect(order.every((index) => index >= 0)).toBe(true)
    expect(order).toEqual([...order].sort((a, b) => a - b))
  }
  expect(parsedWorkflow.jobs["finalize-release"]!.outputs).toEqual({ "checksums-sha256": "${{ steps.finalize.outputs.checksums-sha256 }}" })
  expect(jobStep("finalize-release", "Upload release checksums").with).toEqual({
    name: "release-checksums-${{ env.RELEASE_VERSION }}", path: "release/*-checksums.txt", "if-no-files-found": "error", "retention-days": 7,
  })
})

test("publication and deployment run only for their own tag push and never for a manual run", () => {
  for (const [job, tag, target] of [["release-tui", "v", "full"], ["release-desktop", "desktop-v", "desktop"], ["deploy-web", "v", "full"]] as const) {
    const condition = parsedWorkflow.jobs[job]!.if ?? ""
    expect(condition).toContain("github.event_name == 'push' && !github.event.deleted")
    expect(condition).toContain(`startsWith(github.ref, 'refs/tags/${tag}') && ${targetIs(target)}`)
    expect(condition).not.toContain("workflow_dispatch")
  }
  const desktop = parsedWorkflow.jobs["release-desktop"]!
  expect(desktop.permissions).toEqual({ contents: "write" })
  expect(desktop.steps.map((step) => step.name)).toEqual([
    "Checkout repository", "Resolve release version", "Download prepared Desktop archive", "Download validated checksums", "Verify publication inputs", "Publish GitHub release",
  ])
  expect(desktop.steps[0]!.with).toEqual({ ref: "${{ github.sha }}", "fetch-depth": 1, "persist-credentials": false })
  expect(jobStep("release-desktop", "Publish GitHub release").env).toEqual({ GH_TOKEN: "${{ github.token }}", GH_REPO: "${{ github.repository }}" })
  expect(jobStep("verify-source", "Verify release tag provenance").run).toBe("bash script/release-version.sh --verify-tag")
  expect(jobStep("release-tui", "Publish GitHub release").run).toContain("bash script/release-version.sh --verify-tag")
})

test.each([
  ["new stable", "0.14.0", [[{ tag_name: "v0.13.2", draft: false }]], "v0.13.2", true],
  ["new prerelease", "0.14.1-rc.1", [[{ tag_name: "v0.13.2", draft: false }]], "v0.13.2", true],
  ["existing release", "0.14.0", [[{ tag_name: "v0.13.2", draft: false }], [{ tag_name: "desktop-v0.14.0", draft: true }]], "v0.13.2", false],
  ["changed Latest", "0.14.0", [[{ tag_name: "v0.13.2", draft: false }]], "desktop-v0.14.0", false],
  ["invalid API records", "0.14.0", [[{ message: "Bad credentials" }]], "v0.13.2", false],
  ["failed API request", "0.14.0", null, "v0.13.2", false],
] as const)("Desktop publication handles %s without replacing a release or moving Latest", (scenario, version, pages, latestAfter, success) => {
  const command = jobStep("release-desktop", "Publish GitHub release").run
  expect(command).toBeDefined()
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "ycoding-desktop-release-step-"))
  try {
    const notes = `docs/releases/desktop/v${version}.md`
    fs.mkdirSync(path.join(directory, "docs/releases/desktop"), { recursive: true })
    fs.mkdirSync(path.join(directory, "script"))
    fs.mkdirSync(path.join(directory, "release"))
    fs.writeFileSync(path.join(directory, "release/asset"), "archive")
    fs.writeFileSync(path.join(directory, notes), "Desktop notes\n")
    fs.writeFileSync(path.join(directory, "script/release-version.sh"), '[ "$1" = --verify-tag ] || exit 2\nprintf "checked tag\\n" >> calls\n')
    fs.writeFileSync(path.join(directory, "calls"), "")
    fs.writeFileSync(path.join(directory, "gh"), [
      "#!/bin/sh",
      'case "$1 $2" in',
      '  "api --paginate") [ "$3" = --slurp ] && [ -n "$RELEASE_PAGES" ] || exit 1; printf "%s\\n" "$RELEASE_PAGES" ;;',
      '  "api repos/example/ycoding/releases/latest") if [ -e created ]; then printf "%s\\n" "$LATEST_AFTER"; else echo v0.13.2; fi ;;',
      '  "release create") printf "create %s\\n" "$*" >> calls; touch created ;;',
      "  *) exit 2 ;;",
      "esac",
    ].join("\n"), { mode: 0o755 })
    const result = Bun.spawnSync(["bash", "-c", command!], {
      cwd: directory,
      env: { ...process.env, PATH: `${directory}:${process.env.PATH}`, GH_TOKEN: "fixture", GH_REPO: "example/ycoding",
        RELEASE_VERSION: version, LATEST_AFTER: latestAfter, RELEASE_PAGES: pages === null ? "" : JSON.stringify(pages) },
    })
    expect(result.success, result.stderr.toString()).toBe(success)
    const calls = fs.readFileSync(path.join(directory, "calls"), "utf8")
    const create = `checked tag\ncreate release create desktop-v${version} release/asset ${notes} --verify-tag --latest=false ${scenario === "new prerelease" ? "--prerelease " : ""}--title YCoding Desktop ${version} --notes-file ${notes}\n`
    expect(calls).toBe(scenario.startsWith("new") || scenario === "changed Latest" ? create : "")
    if (scenario === "changed Latest") expect(result.stderr.toString()).toContain("GitHub Latest changed")
    if (scenario === "existing release") expect(result.stderr.toString()).toContain("A release for desktop-v0.14.0 already exists")
  } finally {
    fs.rmSync(directory, { recursive: true, force: true })
  }
})
