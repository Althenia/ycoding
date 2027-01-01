import path from "node:path"

const root = path.resolve(import.meta.dir, "..")
const full = { web: true, native: true, clients: true, appkit: true, tui: true, "rust-audit": true }
const sha = /^(?!0+$)(?:[0-9a-f]{40}|[0-9a-f]{64})$/

function git(...args: string[]) {
  const result = Bun.spawnSync(["git", ...args], { stderr: "pipe", timeout: 30_000 })
  if (!result.success) throw new Error(`git ${args[0]} did not complete successfully`)
  return result.stdout
}

function changedPaths() {
  const env = process.env
  const head = env.GITHUB_SHA ?? ""
  if (!sha.test(head) || git("rev-parse", "HEAD").toString().trim() !== head) throw new Error("The event revision is not checked out")
  const base = env.CI_PR_BASE
  if (!base || !sha.test(base)) throw new Error("The event has no usable comparison base")
  const parents = git("rev-list", "--parents", "-n", "1", head).toString().trim().split(" ")
  if (parents.length !== 3 || parents[1] !== base || parents[2] !== env.CI_PR_HEAD) {
    throw new Error("The checked-out PR merge does not match the event parents")
  }
  const output = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(
    git("diff", "--no-ext-diff", "--no-renames", "--name-only", "-z", base, head, "--"),
  )
  if (output && !output.endsWith("\0")) throw new Error("Git returned an incomplete path list")
  return output.split("\0").slice(0, -1)
}

function matches(file: string, inputs: readonly string[]) {
  return inputs.some((input) => input.endsWith("/") ? file.startsWith(input) : file === input)
}

const shared = [
  "package.json", "bun.lock", "bunfig.toml", "tsconfig.json", ".gitattributes", "patches/",
  ".github/workflows/test.yml", ".github/actions/setup-bun/", ".github/actions/install-bun/",
  "script/ci-build-inputs.ts",
]
const web = [
  "apps/web/", "apps/shared/", "infra/cloudflare/", "protocol/", "assets/brand/",
  "script/build-web-assets.ts", "script/install.sh", "docs/examples/ycoding.jsonc",
]
const rust = ["Cargo.toml", "Cargo.lock", "vendor/", "protocol/", ".cargo/", ".github/actions/setup-rust/"]
const crates = (names: string[]) => names.map((name) => `apps/${name}/`)
const native = [
  ...rust, ...crates(["ai", "core", "crash", "runtime", "store", "schema", "jsonc", "protocol", "moq", "client", "tui", "native-executor"]),
  "extensions/", "assets/", "script/release-version.sh", "script/runtime-receipt.sh", "script/test-harness-plugin-linux.sh",
  "script/install.sh",
]
const tui = [...rust, ...crates(["crash", "schema", "jsonc", "protocol", "moq", "client", "tui"]), "assets/", "script/install.sh"]
const appkit = [...rust, ...crates(["crash", "schema", "jsonc", "protocol", "moq", "client", "desktop"]), "assets/", "script/install.sh"]
const clients = [...appkit, "apps/tui/", "apps/native-executor/"]
const rustAudit = [
  ...rust, ...native.filter((input) => input.startsWith("apps/")), "apps/desktop/", "NOTICE", "script/rust-notices.ts",
  "script/rust-notices.test.ts", "script/rust-notices/", "script/rust-workspace-check.py", "script/rust_test_layout.py",
  "script/yecho-sdk.py",
  ".github/workflows/test.yml", ".github/workflows/release.yml", "script/ci-build-inputs.ts", "script/ci-build-inputs.test.ts",
]
const sourceTest = /^(?:apps\/(?:web|shared)|infra\/cloudflare)\/src\/.*\.test(?:-helper)?\.[cm]?[jt]sx?$/

async function selectBuilds() {
  if (process.env.GITHUB_EVENT_NAME !== "pull_request") return full
  try {
    const changed = changedPaths()
    const manifest: { workspaces: { packages: string[] } } = await Bun.file(path.join(root, "package.json")).json()
    if (!manifest.workspaces.packages.every((workspace) => /^(?:(?:apps|extensions)\/[\w.-]+|infra\/cloudflare(?:\/preview)?)$/.test(workspace))) {
      throw new Error("The workspace manifest uses an unrecognized package layout")
    }
    const workspaceManifests = new Set(manifest.workspaces.packages.map((workspace) => `${workspace}/package.json`))
    const audit = changed.some((file) => matches(file, rustAudit))
    if (changed.some((file) => workspaceManifests.has(file) || matches(file, shared))) return { ...full, "rust-audit": audit }
    const inputs = changed.filter((file) => !sourceTest.test(file))
    return {
      web: inputs.some((file) => matches(file, web)),
      native: inputs.some((file) => matches(file, native)),
      clients: inputs.some((file) => matches(file, clients)),
      appkit: inputs.some((file) => matches(file, appkit)),
      tui: inputs.some((file) => matches(file, tui)),
      "rust-audit": audit,
    }
  } catch (error) {
    console.error(`Build input selection is uncertain; running every build: ${error instanceof Error ? error.message : String(error)}`)
    return full
  }
}

const selected = await selectBuilds()
console.log(Object.entries(selected).map(([name, value]) => `${name}=${value}`).join("\n"))
