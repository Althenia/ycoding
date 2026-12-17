import { afterAll, expect, test } from "bun:test"
import fs from "node:fs/promises"
import os from "node:os"
import path from "node:path"
import { interactionApplication, interactionChromeHostIdentifier } from "./release-layout"

const root = path.resolve(import.meta.dir, "..")
const contract = path.join(import.meta.dir, "macos-signing.sh")
const signer = "f1e7c84dcbf980e9bfd3aa046f56111796a7d363"
const bundles = new Set(["interaction", "desktop"])
const components = ["cli", "runtime", "chrome-host", "speech", "interaction", "desktop"] as const
const workspace = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-macos-signing-"))
afterAll(() => fs.rm(workspace, { recursive: true, force: true }))

// Records each signature in a sidecar directory so verification reports what was signed.
const codesign = String.raw`#!/bin/sh
printf '%s\n' "$*" >> "$SHIM_LOG"
eval "target=\${$#}"
sig="$target.signature"
case "$1" in
  --sign)
    rm -rf "$sig"
    mkdir "$sig"
    printf '%s' "$2" > "$sig/identity"
    printf none > "$sig/options"
    : > "$sig/entitlements"
    shift 2
    while [ "$#" -gt 1 ]; do
      case "$1" in
        --force | --timestamp=none) shift ;;
        --identifier) printf '%s' "$2" > "$sig/identifier"; shift 2 ;;
        --options) printf '%s' "$2" > "$sig/options"; shift 2 ;;
        --requirements) printf '%s' "$2" | sed 's/^=designated => //' > "$sig/designated"; shift 2 ;;
        *) exit 64 ;;
      esac
    done ;;
  --verify)
    [ -d "$sig" ] || exit 1
    if [ -d "$target" ]; then [ "$2" = --deep ] || exit 1; fi
    eval "requirement=\${$(($# - 1))}"
    [ "$requirement" = "=identifier \"$(cat "$sig/identifier")\" and certificate leaf = H\"$(cat "$sig/identity")\"" ] ;;
  -d)
    [ -d "$sig" ] || exit 1
    case "$2" in
      -r-)
        flags='0x0(none)'
        if [ "$(cat "$sig/options")" = runtime ]; then flags='0x10000(runtime)'; fi
        printf 'Executable=%s\nIdentifier=%s\nCodeDirectory v=20500 size=512 flags=%s hashes=8+2 location=embedded\n' "$target" "$(cat "$sig/identifier")" "$flags" >&2
        if [ -e "$sig/timestamp" ]; then echo 'Timestamp=Dec 7, 2026 at 12:00:00' >&2; else echo 'Signed Time=Dec 7, 2026 at 12:00:00' >&2; fi
        echo 'TeamIdentifier=not set' >&2
        if [ -e "$sig/designated" ]; then
          printf 'designated => %s\n' "$(cat "$sig/designated")"
        else
          printf 'designated => identifier "%s" and certificate root = H"%s"\n' "$(cat "$sig/identifier")" "$(cat "$sig/identity")"
        fi ;;
      --entitlements) cat "$sig/entitlements" ;;
      *) exit 64 ;;
    esac ;;
  *) exit 64 ;;
esac
`

const shims: Record<string, string> = {
  codesign,
  uname: '#!/bin/sh\n[ "$1" = -s ] && echo "${SHIM_OS:-Darwin}"\n',
  plutil: [
    "#!/bin/sh",
    '[ "$1 $2 $3 $4 $5" = "-extract CFBundleIdentifier raw -o -" ] || exit 64',
    "sed -n 's:.*<key>CFBundleIdentifier</key><string>\\([^<]*\\)</string>.*:\\1:p' \"$6\"",
  ].join("\n"),
}

async function fixture(component: string, plistIdentifier = `app.ycoding.${component}`) {
  const directory = await fs.mkdtemp(path.join(workspace, `${component}-`))
  const bin = path.join(directory, "shims")
  for (const name of Object.keys(shims)) {
    await Bun.write(path.join(bin, name), shims[name]!)
    await fs.chmod(path.join(bin, name), 0o755)
  }
  const target = bundles.has(component) ? path.join(directory, `${component}.app`) : path.join(directory, component)
  if (bundles.has(component))
    await Bun.write(path.join(target, "Contents/Info.plist"),
      `<plist version="1.0"><dict>\n<key>CFBundleIdentifier</key><string>${plistIdentifier}</string>\n</dict></plist>\n`)
  if (!bundles.has(component)) await Bun.write(target, "synthetic Mach-O\n")
  return { target, log: path.join(directory, "codesign.log"), signature: `${target}.signature`, bin }
}

function run(args: string[], site: { log: string; bin: string }, env: Record<string, string> = {}) {
  const result = Bun.spawnSync(["/bin/sh", contract, ...args], {
    env: { PATH: `${site.bin}:/usr/bin:/bin`, SHIM_LOG: site.log, ...env }, stdout: "pipe", stderr: "pipe",
  })
  return { code: result.exitCode, stderr: result.stderr.toString() }
}

const requirement = (component: string) => `identifier "app.ycoding.${component}" and certificate leaf = H"${signer}"`

test.each(components)("%s is signed with the pinned identity, explicit designated requirement and its contract options", async (component) => {
  const site = await fixture(component)
  const signed = run(["sign", component, site.target], site)
  expect(signed.code, signed.stderr).toBe(0)
  const calls = (await Bun.file(site.log).text()).trimEnd().split("\n")
  const options = component === "interaction" ? "--options runtime " : ""
  const deep = bundles.has(component) ? "--deep " : ""
  expect(calls).toEqual([
    `--sign ${signer} --force --timestamp=none ${options}--identifier app.ycoding.${component} --requirements =designated => ${requirement(component)} ${site.target}`,
    `--verify ${deep}--strict -R =${requirement(component)} ${site.target}`,
    `-d -r- --verbose=2 ${site.target}`,
    `-d --entitlements - --xml ${site.target}`,
  ])
  const verified = run(["verify", component, site.target], site)
  expect(verified.code, verified.stderr).toBe(0)
})

test.each([
  ["runtime", "identity", "0".repeat(40), "does not satisfy"],
  ["runtime", "identifier", "ycoding-runtime", "does not satisfy"],
  ["desktop", "identifier", "app.ycoding.desktop.local", "does not satisfy"],
  ["desktop", "designated", "", "designated requirement"],
  ["runtime", "options", "runtime", "flags 0x10000(runtime), expected 0x0(none)"],
  ["interaction", "options", "none", "flags 0x0(none), expected 0x10000(runtime)"],
  ["chrome-host", "entitlements", "<plist><dict><key>com.apple.security.get-task-allow</key><true/></dict></plist>", "carries entitlements"],
  ["cli", "timestamp", "", "secure timestamp"],
] as const)("verification of %s rejects a signature whose %s differs from the contract", async (component, field, value, diagnostic) => {
  const site = await fixture(component)
  expect(run(["sign", component, site.target], site).code).toBe(0)
  if (field === "designated") await fs.rm(path.join(site.signature, field))
  if (field !== "designated") await Bun.write(path.join(site.signature, field), value)
  const rejected = run(["verify", component, site.target], site)
  expect(rejected.code).toBe(1)
  expect(rejected.stderr).toContain(diagnostic)
})

test("the contract refuses unknown components, foreign hosts, symlinks and bundles that declare another identifier", async () => {
  const site = await fixture("interaction", "app.ycoding.interaction.dev")
  const refused = run(["sign", "interaction", site.target], site)
  expect(refused.code).toBe(1)
  expect(refused.stderr).toContain("does not declare CFBundleIdentifier app.ycoding.interaction")
  expect(await Bun.file(site.log).exists()).toBe(false)
  const file = await fixture("runtime")
  const link = path.join(path.dirname(file.target), "linked-runtime")
  await fs.symlink(file.target, link)
  for (const [args, env, diagnostic] of [
    [["sign", "desktop.local", file.target], {}, "unknown component desktop.local"],
    [["sign", "runtime", file.target], { SHIM_OS: "Linux" }, "macOS is required"],
    [["sign", "runtime", link], {}, "is not a regular file"],
    [["sign", "desktop", file.target], {}, "is not an application bundle"],
    [["adhoc", "runtime", file.target], {}, "usage:"],
    [["sign", "runtime"], {}, "usage:"],
  ] as const) {
    const result = run([...args], file, env)
    expect(result.code).toBe(1)
    expect(result.stderr).toContain(diagnostic)
  }
  expect(await Bun.file(file.log).exists()).toBe(false)
})

test("every release producer signs through the one contract and passes no identity of its own", async () => {
  const producers = [
    ...await Array.fromAsync(new Bun.Glob("script/*.{sh,ts}").scan({ cwd: root })),
    ...await Array.fromAsync(new Bun.Glob(".github/**/*.yml").scan({ cwd: root, dot: true })),
  ].filter((file) => file !== "script/macos-signing.sh" && !file.endsWith(".test.ts"))
  const signing = await Promise.all(producers.map(async (file) => [file, await Bun.file(path.join(root, file)).text()] as const))
  expect(signing.filter((entry) => /codesign\b[^\n]*(?:--sign|\s-s\s)|"--sign"/.test(entry[1])).map((entry) => entry[0])).toEqual([])
  const text = (file: string) => signing.find((entry) => entry[0] === file)?.[1] ?? ""
  for (const call of [
    '/bin/sh script/macos-signing.sh sign runtime "$runtime"',
    '/bin/sh script/macos-signing.sh sign chrome-host "$host"',
    '/bin/sh script/macos-signing.sh sign cli "$staging/ycoding"',
    'bun script/build-interaction-macos.ts "$GITHUB_WORKSPACE/$staging/YCoding Interaction.app"\n',
  ])
    expect(text(".github/workflows/release.yml")).toContain(call)
  expect(text("script/build-desktop-release.sh")).toContain('/bin/sh "$here/macos-signing.sh" sign desktop "$app"')
  expect(text("script/build-desktop-release.sh")).toContain('/bin/sh "$here/macos-signing.sh" sign speech "$speech"')
  expect(text("script/build-desktop-release.sh")).toContain('/bin/sh "$here/macos-signing.sh" verify runtime "$runtime"')
  expect(text("script/build-interaction-macos.ts")).toContain('"sign", "interaction", application')
  expect(text("script/runtime-receipt.sh")).toContain('/bin/sh "$(dirname "$0")/macos-signing.sh" verify runtime "$1"')
})

test("every signature consumer requires the identity and identifiers the contract signs", async () => {
  const consumers = [
    "script/install.sh", "script/runtime-receipt.sh", "script/build-desktop-release.sh", ".github/workflows/release.yml",
    "apps/desktop/src/resources.rs", "apps/desktop/src/updates/transaction.rs", "apps/core/src/platform/interaction/macos.rs",
  ]
  const sources = await Promise.all(consumers.map((file) => Bun.file(path.join(root, file)).text()))
  const pins = new Set(sources.flatMap((source) => [...source.matchAll(/H\\?"([0-9a-fA-F]{40})\\?"|(?:PIN|SIGNING_SHA1): &str = "([0-9a-f]{40})"/g)])
    .map((match) => (match[1] ?? match[2] ?? "").toLowerCase()))
  expect([...pins]).toEqual([signer])
  const identifiers = new Set(sources.flatMap((source) => [...source.matchAll(/identifier \\?"(app\.ycoding\.[a-z.-]+)\\?"/g)]).map((match) => match[1]))
  const production = new Set(components.map((component) => `app.ycoding.${component}`))
  expect([...identifiers].filter((identifier) => !production.has(identifier ?? ""))).toEqual(["app.ycoding.desktop.local"])
  expect(production.has("app.ycoding.desktop.local")).toBe(false)
  expect(production.has(interactionApplication.identifier)).toBe(true)
  expect(production.has(interactionChromeHostIdentifier)).toBe(true)
})
