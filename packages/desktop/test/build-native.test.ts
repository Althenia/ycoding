import { expect, test } from "bun:test"
import fs from "node:fs/promises"
import os from "node:os"
import path from "node:path"

const identity = "9dd524184b0db949ffac7f0ada0ae860ac7f5f85"
const version = "0.14.0-rc.1"
const runtimePath = "backend/ycoding-runtime"
const sha256 = (value: string) => new Bun.CryptoHasher("sha256").update(value).digest("hex")

async function fixture(root: string, kind: string) {
  const repo = path.join(root, "repo")
  const tools = path.join(root, "tools")
  const artifact = path.join(root, "runtime artifact")
  const out = path.join(root, "build result")
  const frontend = path.join(root, "ycoding-desktop")
  const log = path.join(root, "actions")
  const launched = path.join(root, "launched")
  const runtime = `#!/bin/sh
[ "$#" -eq 1 ] && [ "$1" = --version ] && [ "\${YCODING_VERSION+set}" != set ] || exit 73
echo runtime-version >> "$ACTIONS"
printf 'ycoding-runtime %s\\n' '${kind === "runtime version" ? "0.1.0" : version}'
# pinned signature
`
  const launcher = `#!/bin/sh\ntouch "$LAUNCHED"\nexit 75\n`
  const write = async (file: string, content: string, executable = false) => {
    await fs.mkdir(path.dirname(file), { recursive: true })
    await fs.writeFile(file, content, { mode: executable ? 0o755 : 0o644 })
  }
  const scripts = path.join(repo, "packages/desktop/script")
  await fs.mkdir(scripts, { recursive: true })
  await fs.mkdir(path.join(repo, "packages/desktop/icon.iconset"))
  await fs.mkdir(path.join(repo, "packages/cli"))
  await fs.copyFile(path.join(import.meta.dir, "../script/build.sh"), path.join(scripts, "build.sh"))
  const native = Bun.file(path.join(import.meta.dir, "../script/build-native.sh"))
  if (await native.exists()) await Bun.write(path.join(scripts, "build-native.sh"), native)
  await write(frontend, launcher, true)
  await write(path.join(artifact, "ycoding-runtime"), runtime, true)
  const receipt = JSON.stringify({ version, binary: { sha256: sha256(runtime), bytes: Buffer.byteLength(runtime) } }) + "\n"
  await write(path.join(artifact, "receipt.json"), receipt)
  await write(path.join(repo, "script/runtime-receipt.sh"), `#!/bin/sh
set -eu
[ "$#" -eq 3 ] && [ "$1" = verify ] && [ "$RECEIPT_PROFILE:$RECEIPT_TARGET" = release:darwin-arm64 ]
[ "$(shasum -a 256 < "$2/receipt.json" | cut -d' ' -f1)" = "$RECEIPT_SHA256" ] || { echo 'fixture receipt digest rejected' >&2; exit 76; }
[ "$YCODING_BUNDLED_MODELS_PATH" = "$PWD/packages/cli/script/models-dev.snapshot.json" ]
echo verify-receipt >> "$ACTIONS"
mkdir -p "$(dirname "$3")"
cp "$2/ycoding-runtime" "$3"
`)
  await write(path.join(tools, "uname"), `#!/bin/sh\ncase "$1" in -s) echo Darwin;; -m) echo arm64;; *) exit 1;; esac\n`, true)
  await write(path.join(tools, "lipo"), `#!/bin/sh\n[ "$1" = -archs ] && [ -s "$2" ] && echo arm64\n`, true)
  await write(path.join(tools, "iconutil"), `#!/bin/sh\nset -eu\n[ "$1 $2 $3" = '-c icns -o' ] && [ -d "$5" ]\nprintf 'synthetic icns' > "$4"\n`, true)
  const jq = Bun.which("jq")
  if (!jq) throw new Error("The native Desktop build requires jq")
  await fs.symlink(jq, path.join(tools, "jq"))
  await write(path.join(tools, "codesign"), `#!/bin/sh
set -eu
for argument do target=$argument; done
case "\${target##*/}" in
  ycoding-runtime)
    [ "$1" = --verify ] && [ "$2" = --strict ] && [ "$3" = -R ]
    printf '%s' "$4" | grep -F 'app.ycoding.runtime' | grep -F '${identity}' >/dev/null
    tail -n 1 "$target" | grep -Fx '# pinned signature' >/dev/null
    echo verify-runtime >> "$ACTIONS" ;;
  'YCoding Desktop.app')
    case " $* " in
      *' --sign '*)
        [ "$2" = '${identity}' ]
        sed -n '/^verify-runtime$/p' "$ACTIONS" | grep -q verify-runtime
        [ -s "$target/Contents/Resources/backend-manifest.json" ]
        echo sign-app >> "$ACTIONS"
        mkdir "$target/Contents/_CodeSignature"
        printf 'synthetic seal' > "$target/Contents/_CodeSignature/CodeResources"
        printf '\\n# signed Desktop' >> "$target/Contents/MacOS/ycoding-desktop" ;;
      *' --verify '*)
        [ -s "$target/Contents/_CodeSignature/CodeResources" ]
        echo verify-app >> "$ACTIONS" ;;
      *) exit 77 ;;
    esac ;;
  *) exit 78 ;;
esac
`, true)
  const run = () => Bun.spawnSync(["/bin/sh", path.join(scripts, "build.sh"),
    `--outdir=${out}`, `--sign-identity=${identity}`, `--executable=${frontend}`, `--executable-sha256=${kind === "launcher digest" ? "0".repeat(64) : sha256(launcher)}`], {
    env: { PATH: `${tools}:/usr/bin:/bin`, ACTIONS: log, LAUNCHED: launched, RELEASE_VERSION: version, YCODING_VERSION: version,
      YCODING_RELEASE_RUNTIME_DIR: artifact, RECEIPT_SHA256: kind === "runtime receipt" ? "0".repeat(64) : sha256(receipt) },
    stdout: "pipe", stderr: "pipe", cwd: root,
  })
  return { out, log, launched, run, runtime, receipt, launcher }
}

test.each(["valid", "runtime receipt", "launcher digest", "runtime version"])("native Desktop shell build validates %s artifact inputs without launching the app", async (kind) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "ycoding-build-native-"))
  try {
    const f = await fixture(root, kind)
    const result = f.run()
    expect(await Bun.file(f.launched).exists()).toBe(false)
    if (kind !== "valid") {
      expect(result.exitCode).not.toBe(0)
      expect(result.stderr.toString()).toMatch(new RegExp(kind, "i"))
      expect(await Bun.file(path.join(f.out, "build-receipt.json")).exists()).toBe(false)
      return
    }
    expect(result.exitCode, result.stderr.toString()).toBe(0)
    const contents = path.join(f.out, "YCoding Desktop.app/Contents")
    const resources = path.join(contents, "Resources")
    expect((await fs.readdir(f.out)).sort()).toEqual(["YCoding Desktop.app", "build-receipt.json"])
    expect((await fs.readdir(contents)).sort()).toEqual(["Info.plist", "MacOS", "Resources", "_CodeSignature"])
    expect((await fs.readdir(resources)).sort()).toEqual(["AppIcon.icns", "backend", "backend-manifest.json"])
    expect((await fs.readdir(path.join(resources, "backend")))).toEqual(["ycoding-runtime"])
    expect(await Bun.file(path.join(resources, runtimePath)).text()).toBe(f.runtime)
    expect(await Bun.file(path.join(resources, "backend-manifest.json")).json()).toEqual({ version, files: { [runtimePath]: sha256(f.runtime) } })
    expect(await Bun.file(path.join(contents, "Info.plist")).text()).toContain(`<key>YCodingReleaseVersion</key><string>${version}</string>`)
    expect(await Bun.file(path.join(contents, "Info.plist")).text()).toContain("<key>CFBundleVersion</key><string>0.14.0</string>")
    expect(await Bun.file(path.join(f.out, "build-receipt.json")).json()).toEqual({
      version,
      runtimeReceiptSha256: sha256(f.receipt),
      runtime: { sha256: sha256(f.runtime), bytes: Buffer.byteLength(f.runtime) },
      executable: { inputSha256: sha256(f.launcher), sha256: sha256(`${f.launcher}\n# signed Desktop`) },
      manifest: { sha256: sha256(await Bun.file(path.join(resources, "backend-manifest.json")).text()) },
    })
    expect((await Bun.file(f.log).text()).trim().split("\n")).toEqual(["verify-receipt", "verify-runtime", "runtime-version", "sign-app", "verify-app"])
  } finally {
    await fs.rm(root, { recursive: true, force: true })
  }
}, 30_000)
