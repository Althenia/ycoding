import { expect, test } from "bun:test"
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs"
import os from "node:os"
import path from "node:path"

const root = path.resolve(import.meta.dir, "..")
const json = (file: string) => JSON.parse(readFileSync(path.join(root, file), "utf8"))

test("Rust setup pins tools, skips rustup caching, configures fast Windows Cargo home, and verifies protoc before extraction", () => {
  const action = readFileSync(path.join(root, ".github/actions/setup-rust/action.yml"), "utf8")
  expect(action).toContain('RUST_VERSION: "1.100.0"')
  expect(action).toContain('PROTOC_VERSION: "36.2"')
  expect(action).toContain('test "$actual" = "$sha256"')
  expect(action).toContain('echo "PROTOC=$executable" >> "$GITHUB_ENV"')
  expect(action).not.toMatch(/actions\/cache(?:\/[a-z]+)?@(?![a-f0-9]{40}\b)/)
  expect(action).not.toContain("-rustup-1.100.0")
  expect(action).not.toContain("~/.rustup/toolchains")
  const before = action.split("- name: Install Rust toolchain")[0]
  expect(before).toContain("CARGO_HOME=$cargo_home")
  expect(before).toContain("YCODING_CARGO_CACHE_HOME=$cache_home")
  expect(before).toContain('cygpath -w "$RUNNER_TEMP/cargo-home"')
  expect(before).toContain("Add-MpPreference -ExclusionPath")
})

test("generic Rust dependency cache keys on toolchain, vendor and lockfile and saves without poisoning the primary key", () => {
  const action = readFileSync(path.join(root, ".github/actions/setup-rust/action.yml"), "utf8")
  const save = readFileSync(path.join(root, ".github/actions/setup-rust/save/action.yml"), "utf8")
  const restore = action.split("- name: Restore Rust dependencies and build artifacts\n")[1]?.split("\n    - name: ")[0] ?? ""
  expect(restore).toContain("if: inputs.cache-profile != ''")
  expect(restore).toContain("id: cargo-cache")
  expect(restore).toContain("uses: actions/cache/restore@55cc8345863c7cc4c66a329aec7e433d2d1c52a9")
  expect(restore).toContain("key: ${{ runner.os }}-${{ runner.arch }}-cargo-${{ inputs.cache-profile }}-rust-1.100.0-v-${{ hashFiles('vendor/**') }}-${{ hashFiles('Cargo.lock', 'Cargo.toml') }}\n")
  expect(restore).toContain("restore-keys: |\n          ${{ runner.os }}-${{ runner.arch }}-cargo-${{ inputs.cache-profile }}-rust-1.100.0-v-${{ hashFiles('vendor/**') }}-\n          ${{ runner.os }}-${{ runner.arch }}-cargo-${{ inputs.cache-profile }}-rust-1.100.0-\n")
  expect(restore).not.toContain("**/*.rs")
  expect(action).toContain("value: ${{ steps.cargo-cache.outputs.cache-hit }}")
  expect(action).toContain("value: ${{ steps.cargo-cache.outputs.cache-primary-key }}")
  expect(action).not.toContain("- name: Cache Rust dependencies and build artifacts")
  const purge = save.split("- name: Remove workspace build artifacts\n")[1]?.split("\n    - name: ")[0] ?? ""
  const saveStep = save.split("- name: Save Rust dependencies and build artifacts\n")[1] ?? ""
  for (const step of [purge, saveStep]) expect(step).toContain("if: ${{ !cancelled() && inputs.cache-key != '' && inputs.cache-hit != 'true' }}")
  expect(purge).toContain("rm -rf target/cargo-timings")
  expect(purge).toContain('rm -rf "$profile/incremental"')
  expect(purge).toContain("cargo metadata --locked --manifest-path Cargo.toml --no-deps")
  expect(purge).toContain('rm -rf "$profile/build/$name"')
  expect(saveStep).toContain("uses: actions/cache/save@55cc8345863c7cc4c66a329aec7e433d2d1c52a9")
  expect(saveStep).toContain("key: ${{ inputs.build-succeeded == 'true' && inputs.cache-key || format('{0}-partial-{1}-{2}', inputs.cache-key, github.run_id, github.run_attempt) }}")
  expect(save.indexOf("- name: Remove workspace build artifacts")).toBeLessThan(save.indexOf("- name: Save Rust dependencies and build artifacts"))
  expect(saveStep.match(/path: \|\n([\s\S]+?)\n\s+key:/)?.[1]?.trim().split(/\n\s*/)).toEqual(
    restore.match(/path: \|\n([\s\S]+?)\s+key:/)?.[1]?.trim().split(/\n\s*/),
  )
})

test("workspace artifact purge keeps third-party artifacts whose names match workspace target names", () => {
  const save = Bun.YAML.parse(readFileSync(path.join(root, ".github/actions/setup-rust/save/action.yml"), "utf8")) as {
    runs: { steps: Array<{ name: string; run?: string }> }
  }
  const script = save.runs.steps.find((step) => step.name === "Remove workspace build artifacts")?.run ?? ""
  const work = mkdtempSync(path.join(os.tmpdir(), "ycoding-purge-"))
  try {
    for (const entry of ["Cargo.toml", "Cargo.lock", "apps", "vendor"])
      symlinkSync(path.join(root, entry), path.join(work, entry))
    const release = path.join(work, "target/release")
    const hash = "0123456789abcdef"
    const thirdParty = [
      `deps/liblog-${hash}.rlib`,
      `deps/liblog-${hash}.rmeta`,
      `deps/log-${hash}.d`,
      `.fingerprint/log-${hash}/lib-log`,
      `build/log/${hash}/out/liblog-${hash}.rlib`,
    ]
    const workspace = [
      `deps/libycoding_core-${hash}.rlib`,
      `.fingerprint/ycoding-core-${hash}/lib-ycoding_core`,
      `build/ycoding-core/${hash}/out/libycoding_core-${hash}.rlib`,
      "libycoding_core.rlib",
      "ycoding-runtime",
    ]
    for (const file of [...thirdParty, ...workspace]) {
      mkdirSync(path.dirname(path.join(release, file)), { recursive: true })
      writeFileSync(path.join(release, file), "")
    }
    const buildDirOnly = path.join(work, "target/debug")
    const modernThirdParty = `build/serde/${hash}/out/libserde-${hash}.rlib`
    const modernWorkspace = `build/ycoding-runtime/${hash}/out/ycoding-runtime`
    for (const file of [modernThirdParty, modernWorkspace]) {
      mkdirSync(path.dirname(path.join(buildDirOnly, file)), { recursive: true })
      writeFileSync(path.join(buildDirOnly, file), "")
    }
    const result = Bun.spawnSync(["bash", "-c", script], { cwd: work, stdout: "pipe", stderr: "pipe" })
    expect(result.stderr.toString()).toBe("")
    expect(result.exitCode).toBe(0)
    expect(thirdParty.filter((file) => !existsSync(path.join(release, file)))).toEqual([])
    expect(workspace.filter((file) => existsSync(path.join(release, file)))).toEqual([])
    expect(existsSync(path.join(buildDirOnly, modernThirdParty))).toBe(true)
    expect(existsSync(path.join(buildDirOnly, modernWorkspace))).toBe(false)
  } finally {
    rmSync(work, { recursive: true, force: true })
  }
}, 120_000)

test("vendored timestamps normalize whenever the restored dependency cache matches the current vendor hash", () => {
  const action = readFileSync(path.join(root, ".github/actions/setup-rust/action.yml"), "utf8")
  const step = action.split("- name: Normalize vendored source timestamps\n")[1]?.split("\n    - name: ")[0] ?? ""
  expect(step).toContain("if: inputs.cache-profile != '' && startsWith(steps.cargo-cache.outputs.cache-matched-key, format('{0}-{1}-cargo-{2}-rust-1.100.0-v-{3}-', runner.os, runner.arch, inputs.cache-profile, hashFiles('vendor/**')))")
  expect(step).toContain("run: find vendor -exec touch -t 200001010000 {} +")
  expect(action.indexOf("- name: Restore Rust dependencies and build artifacts")).toBeLessThan(action.indexOf("- name: Normalize vendored source timestamps"))
})

test("warm-rust-cache seeds default-branch caches on schedule or manual dispatch without secrets or branch pushes", () => {
  const content = readFileSync(path.join(root, ".github/workflows/warm-rust-cache.yml"), "utf8")
  const parsed = Bun.YAML.parse(content) as {
    on: Record<string, unknown>
    permissions: Record<string, string>
    jobs: { warm: { if: string; strategy: { matrix: { target: Array<{ name: string; os: string; cache_profile: string }> } }; steps: Array<{ name?: string; if?: string; uses?: string }> } }
  }
  expect(parsed.on).not.toHaveProperty("push")
  expect(parsed.on).toHaveProperty("schedule")
  expect(parsed.on).toHaveProperty("workflow_dispatch")
  expect(parsed.permissions).toEqual({ contents: "read" })
  expect(content).not.toContain("secrets.")
  expect(parsed.jobs.warm.if).toBe("github.ref == format('refs/heads/{0}', github.event.repository.default_branch)")
  expect(parsed.jobs.warm.strategy.matrix.target.map((entry) => `${entry.os}:${entry.cache_profile}`)).toEqual([
    "ubuntu-24.04:pr-release",
    "windows-2025:pr-release",
    "ubuntu-24.04:linux-debug",
    "macos-26:desktop-macos-1.100.0",
    "macos-26:release",
  ])
  const warmStep = parsed.jobs.warm.steps.find((step) => step.name === "Warm Rust dependency cache")
  expect(warmStep?.if).toBe("steps.rust.outputs.cargo-cache-hit != 'true'")
  const uses = [...content.matchAll(/^\s+uses: (\S+)/gm)].map((match) => match[1]!)
  for (const action of uses) expect(action.startsWith("./") || /^[\w.-]+\/[\w.-]+@[0-9a-f]{40}$/.test(action), action).toBe(true)
})

test("Rust notices commands remain available", () => {
  const scripts = json("package.json").scripts
  expect(scripts["generate:rust-notices"]).toBe("bun script/rust-notices.ts")
  expect(scripts["check:rust-notices"]).toBe("bun script/rust-notices.ts --check")
})


test("the Apple Silicon runtime producer installs checksum-verified native Rust and protoc", () => {
  const action = readFileSync(path.join(root, ".github/actions/setup-rust/action.yml"), "utf8")
  for (const platform of ["Linux-X64", "macOS-ARM64", "macOS-X64", "Windows-X64"])
    expect(action).toContain(`${platform})`)
  expect(action).toContain("228cc7add4616cc14ca5e80dee83209d44449a7aee95a914ae748fa374efb078")
  const workflow = Bun.YAML.parse(readFileSync(path.join(root, ".github/workflows/release.yml"), "utf8")) as {
    jobs: { "build-desktop-runtime": { "runs-on": string; steps: { name: string; uses?: string }[] } }
  }
  const build = workflow.jobs["build-desktop-runtime"]
  expect(build["runs-on"]).toBe("macos-26")
  expect(build.steps.filter((step) => step.uses === "./.github/actions/setup-rust").map((step) => step.name)).toEqual(["Setup Rust"])
})

test("only the default-branch Apple Silicon producer can seed unsigned executables for an exact build identity", () => {
  const action = readFileSync(path.join(root, ".github/actions/setup-rust/action.yml"), "utf8")
  const workflow = readFileSync(path.join(root, ".github/workflows/release.yml"), "utf8")
  const build = workflow.split("\n  build-desktop-runtime:\n")[1]?.split("\n  finalize-release:\n")[0] ?? ""
  const [producer, packagers] = build.split("\n      - name: Import macOS signing identity\n")
  if (producer === undefined || packagers === undefined) throw new Error("Missing Apple Silicon runtime or signing steps")
  const step = (name: string) => producer.split(`- name: ${name}\n`)[1]?.split("\n      - name: ")[0] ?? ""
  const identity = step("Resolve unsigned Apple Silicon build identity")
  const restore = step("Restore prepared Apple Silicon executables")
  const save = step("Save prepared Apple Silicon executables")
  expect(step("Setup Rust")).toContain('cache-profile: release')
  expect(build).not.toContain('uses: ./.github/actions/setup-rust/save')
  expect(action).not.toMatch(/sccache|release-cache:/i)
  expect(identity).toContain('source="$(git rev-parse HEAD)"')
  expect(identity).toContain('test "$source" = "$GITHUB_SHA"')
  expect(identity).toContain('git diff --quiet HEAD --')
  expect(identity).toContain('test "$YCODING_VERSION" = "$RELEASE_VERSION"')
  expect(identity).toContain('RECEIPT_PROFILE=release bash script/runtime-receipt.sh identity')
  expect(identity).not.toContain('bun --revision')
  expect(identity).toContain('"$source" "$RELEASE_VERSION" "$YCODING_CHANNEL" "$toolchain"')
  expect(restore).toMatch(/uses: actions\/cache\/restore@[a-f0-9]{40}/)
  expect(restore).toContain("key: ${{ steps.native-key.outputs.key }}")
  expect(restore).not.toContain("restore-keys:")
  expect(save).toMatch(/uses: actions\/cache\/save@[a-f0-9]{40}/)
  expect(save).toContain("(github.event_name == 'workflow_dispatch' || github.event_name == 'push') && github.ref == format('refs/heads/{0}', github.event.repository.default_branch)")
  expect(save).toContain("key: ${{ steps.native-cache.outputs.cache-primary-key }}")
  for (const cache of [restore, save]) expect(cache.match(/path: \|\n([\s\S]+?)\s+key:/)?.[1]?.trim().split(/\n\s*/)).toEqual([
    "${{ runner.temp }}/ycoding-runtime", "${{ runner.temp }}/ycoding-chrome-host", "${{ runner.temp }}/launchers/ycoding-desktop", "${{ runner.temp }}/launchers/ycoding-tui",
  ])
  const order = ["Resolve unsigned Apple Silicon build identity", "Restore prepared Apple Silicon executables", "Compile Apple Silicon release runtime",
    "Compile native release launchers", "Verify unsigned Apple Silicon executables", "Save prepared Apple Silicon executables"].map((name) => producer.indexOf(`- name: ${name}\n`))
  expect(order.every((index) => index >= 0)).toBe(true)
  expect(order).toEqual([...order].sort((a, b) => a - b))
  const runtime = step("Compile Apple Silicon release runtime")
  for (const name of ["CLIENT_ID", "CLIENT_SECRET", "USER_AGENT", "X_GOOG_API_CLIENT"])
    expect(runtime).toContain(`YCODING_ANTIGRAVITY_${name}: \${{ secrets.YCODING_ANTIGRAVITY_${name} }}`)
  expect(producer.replace(runtime, "")).not.toMatch(/YCODING_ANTIGRAVITY_|secrets\./)
  expect(build).not.toMatch(/YCODING_MUSE_(?:CLIENT_ID|CLIENT_SECRET)/)
  for (const name of ["YCODING_MACOS_SIGNING_P12", "YCODING_MACOS_SIGNING_PASSWORD"]) {
    expect([...build.matchAll(new RegExp(`secrets\\.${name}`, "g"))]).toHaveLength(1)
    expect(packagers.split("\n      - name: ")[0]).toContain(`secrets.${name}`)
  }
  expect(packagers).not.toContain("actions/cache/save@")
})


test("source verification selects native wire and autonomy contracts", () => {
  const workflow = Bun.YAML.parse(readFileSync(path.join(root, ".github/workflows/release.yml"), "utf8")) as {
    jobs: { "verify-source": { steps: { name: string; if?: string; run?: string }[] } }
  }
  const steps = workflow.jobs["verify-source"].steps
  const selected = steps.find((step) => step.name === "Verify native contract boundaries")
  expect(selected?.if).toBe("matrix.suite == 'tui-runtime'")
  expect(selected?.run).toContain("-p ycoding-schema")
  expect(selected?.run).toContain("--test autonomy_review")
  expect(selected?.run).toContain("-p ycoding-protocol")
  expect(selected?.run).toContain("--test wire_session")
  expect(selected?.run).not.toContain("--workspace")
})


test("native contract runtime is built and verified before test feature unification", () => {
  const workflow = Bun.YAML.parse(readFileSync(path.join(root, ".github/workflows/release.yml"), "utf8")) as {
    jobs: { "verify-source": { steps: { name: string; if?: string; run?: string }[] } }
  }
  const steps = workflow.jobs["verify-source"].steps
  const build = steps.findIndex((step) => step.name === "Build native runtime")
  const receipt = steps.findIndex((step) => step.name === "Verify native runtime receipt")
  const contracts = steps.findIndex((step) => step.name === "Verify native contract boundaries")
  const project = steps.findIndex((step) => step.name === "Verify native Project orchestration")
  expect(build).toBeGreaterThanOrEqual(0)
  expect(build).toBeLessThan(receipt)
  expect(receipt).toBeLessThan(contracts)
  expect(build).toBeLessThan(project)
  expect(steps[build]?.if).toBe("matrix.suite == 'tui-runtime'")
  expect(steps[build]?.run).toContain("cargo build --locked --manifest-path Cargo.toml -p ycoding-runtime --bin ycoding-runtime")
  expect(steps[receipt]?.run).toContain("script/runtime-receipt.sh write")
  expect(steps[receipt]?.run).toContain("script/runtime-receipt.sh verify")
})
