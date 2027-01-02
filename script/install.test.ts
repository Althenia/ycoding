import { afterEach, describe, expect, setDefaultTimeout, test } from "bun:test"
import { chmod, copyFile, lstat, mkdir, mkdtemp, readdir, readFile, rm, symlink, writeFile } from "node:fs/promises"
import os from "node:os"
import path from "node:path"
import {
  interactionChromeHostExecutable, interactionChromeHostManifest, interactionChromeHostManifestDescription,
  interactionChromeHostOrigins, interactionExtensionFiles, legacyExtensionFiles, usesChromeHostLayout,
} from "./release-layout"

const temporary: string[] = []
const installer = path.join(import.meta.dir, "install.sh")
const fixtureVersion = "0.7.0"
const releaseListURL = "https://api.github.com/repos/Althenia/ycoding/releases?per_page=20"
const macTest = process.platform === "darwin" ? test : test.skip
const pinnedSigner = "f1e7c84dcbf980e9bfd3aa046f56111796a7d363"
const pinnedTest = process.env.YCODING_TEST_WITHOUT_SIGNING_IDENTITIES !== "1" && process.platform === "darwin" && Bun.spawnSync(["/usr/bin/security", "find-identity", "-p", "codesigning"]).stdout.toString().toLowerCase().includes(pinnedSigner) ? test : test.skip
setDefaultTimeout(30_000)

afterEach(async () => {
  await Promise.all(temporary.splice(0).map((directory) => rm(directory, { recursive: true, force: true })))
})

describe("combined installer", () => {
  test("selects across preserved release pages without a download", async () => {
    const releases = await Bun.file(path.join(import.meta.dir, "ycoding-releases-through-alpha6.json")).json()
    const source = await readFile(installer, "utf8")
    const selector = source.match(/^stable_rust_version\(\) \{[\s\S]*?^\}/m)?.[0]
    expect(selector).toBeDefined()
    const select = (rows: unknown[], previous = "", truncate = false, pageSize = 12) => {
      const input = JSON.stringify(rows)
      const result = Bun.spawnSync(["/bin/sh", "-c", selector + `\nstable_rust_version /dev/stdin ${pageSize}`], {
        env: { PATH: "/usr/bin:/bin", version: previous },
        stdin: Buffer.from(truncate ? input.slice(0, -1) : input),
      })
      return [result.exitCode, result.stdout.toString().trim()]
    }
    expect(releases).toHaveLength(35)
    for (const pageSize of [20, 12]) {
      const first = releases.slice(0, pageSize)
      const second = releases.slice(pageSize, pageSize * 2)
      const third = releases.slice(pageSize * 2)
      if (third.length === 0) {
        expect(select(first, "", false, pageSize)).toEqual([42, "0.4.2"])
        expect(select(second, "0.4.2", false, pageSize)).toEqual([0, "0.4.2"])
        expect(select(second, "0.4.2", true, pageSize)).toEqual([1, ""])
      } else {
        expect(select(first, "", false, pageSize)).toEqual([42, ""])
        expect(select(second, "", false, pageSize)).toEqual([42, "0.4.2"])
        expect(select(third, "0.4.2", false, pageSize)).toEqual([0, "0.4.2"])
        expect(select(third, "0.4.2", true, pageSize)).toEqual([1, ""])
      }
    }
    expect(select(releases.slice(0, 11))).toEqual([43, ""])
    expect(select([], "0.4.2")).toEqual([0, "0.4.2"])
    expect(select(releases.slice(0, 13))).toEqual([1, ""])
  })

  test("enforces YEcho provenance, archive safety, helper metadata, and CLI archive hardening", async () => {
    const sdk = await readFile(path.join(import.meta.dir, "yecho-sdk.py"), "utf8")
    const helperFn = sdk.slice(sdk.indexOf("def check_helper"), sdk.indexOf("def check_relative"))
    const exchangeFn = sdk.slice(sdk.indexOf("def check_exchange"), sdk.indexOf('if __name__'))
    expect(exchangeFn).toContain("isinstance(current, dict)")
    expect(exchangeFn).toContain("isinstance(receipt, dict)")
    expect(exchangeFn).toContain("set(current) != set(expected)")
    expect(exchangeFn).toContain("type(record[key]) is not type(value)")
    expect(exchangeFn).toContain("isinstance(features, list)")
    expect(exchangeFn).toContain("decompressobj")
    expect(exchangeFn).toContain("unused_data")
    expect(exchangeFn).toContain("PurePosixPath(member.name)")
    expect(exchangeFn).toContain(String.raw`[\x00-\x1f\x7f\\]`)
    expect(exchangeFn).toContain("len(extracted) != member.size")
    expect(helperFn).toContain("st_uid")
    expect(helperFn).toContain("@yecho/discord-voice")
    expect(helperFn).toContain("AGPL-3.0-only")
    const source = await readFile(installer, "utf8")
    const tarCheck = source.slice(source.indexOf("max_archive_entries=1024"), source.indexOf("required_files=$binary"))
    expect(tarCheck).toContain("seen[tolower(name)]++")
    expect(source).toContain("^[0-9a-f]{64}$")
    expect(source).not.toContain("^[0-9a-fA-F]{64}$")
  })

  test("checks preserved explicit pins offline without changing the home directory", async () => {
    const home = await mkdtemp(path.join(os.tmpdir(), "ycoding-check-"))
    temporary.push(home)
    const source = await readFile(installer, "utf8")
    for (const version of ["0.4.2", "0.5.0-alpha.6", "0.4.2", "v0.4.2"]) {
      const result = Bun.spawnSync(["/bin/sh", "-c", source, "install.sh", "--check"], {
        cwd: home,
        env: { HOME: home, TMPDIR: home, PATH: "/usr/bin:/bin", YCODING_VERSION: version },
        timeout: 4000,
      })
      const invalid = version.startsWith("v")
      expect(result.exitCode).toBe(invalid ? 1 : 0)
      expect(result.stdout.toString()).toBe(invalid ? "" : "- " + version + "\n")
      expect(await readdir(home)).toEqual([])
    }
  })

  test.each(["0.1.0", "0.1.1", "0.1.2", "0.1.10+build.3", "0.2.0", "0.4.3-alpha.3", "0.4.3-alpha.4", "0.5.0-alpha.1", "0.5.0-alpha.4", "0.5.0-alpha.5", "0.5.0-alpha.6", "0.5.0-alpha.7", "0.5.0-alpha.8", "0.5.0-alpha.9", "0.5.0-alpha.50", "0.5.0-alpha.60", "0.5.0-alpha.70", "0.5.0-alpha.80", "0.16.0", "1.0.0"])("installs Desktop and CLI from the same v%s manifest", async (version) => {
    const f = await desktopFixture(version)
    const base = `https://github.com/Althenia/ycoding/releases/download/v${version}`
    const result = await f.run()
    expect(result.exitCode, result.stderr).toBe(0)
    expect(await releaseRequests(f)).toEqual([`${base}/ycoding-${version}-checksums.txt`, `${base}/${f.asset}`, `${base}/${f.zip}`])
    expect(await readFile(path.join(f.desktop, "Contents/Resources/backend/ycoding-runtime"), "utf8")).toBe(runtimeScript(version))
    expect(await readFile(path.join(f.install, "ycoding-runtime"), "utf8")).toBe(runtimeScript(version))
    expect(await readFile(path.join(f.fixture, "signatures"), "utf8")).toContain("app.ycoding.desktop\n")
    expect(result.stdout).toContain(f.desktop)
    expect(await readdir(path.dirname(f.desktop))).toEqual(["YCoding Desktop.app"])
  })

  test("--check selects a combined release without assets; --cli-only opts out; 0.15.1 needs no zip", async () => {
    const f = await desktopFixture()
    const check = await f.invoke(["--cli-only", "--check"], { YCODING_VERSION: "" })
    expect(check.stdout).toBe("- 0.1.2\n")
    expect(await releaseRequests(f)).toEqual([releaseListURL])
    expect(await readdir(f.home)).toEqual([".zshrc"])
    await rm(path.join(f.fixture, f.zip))
    const result = await f.invoke(["--cli-only"])
    expect(result.exitCode, result.stderr).toBe(0)
    expect(await releaseRequests(f)).toHaveLength(3)
    expect(await readdir(f.home)).not.toContain("Applications")
    const prior = await splitInstallFixture("valid", "0.15.1")
    expect((await prior.run()).exitCode).toBe(0)
    expect(await releaseRequests(prior)).toHaveLength(2)
  })

  test("installs the bundled on-device speech library with Desktop", async () => {
    const f = await desktopFixture("0.1.2", "speech library")
    const result = await f.run()
    expect(result.exitCode, result.stderr).toBe(0)
    expect(await readFile(path.join(f.desktop, "Contents/Frameworks/libycoding_speech.dylib"), "utf8")).toBe("speech library")
  })

  test.each(["missing checksum", "duplicate checksum", "bad checksum", "extra", "stray framework", "empty speech library", "missing", "link", "bad mode", "wrong signature", "wrong version", "wrong manifest", "other runtime"])("refuses Desktop %s before installing either product", async (fault) => {
    const f = await desktopFixture("0.1.2", fault)
    const result = await f.run()
    expect(result.exitCode, result.stderr).not.toBe(0)
    expect(await readdir(f.home)).not.toContain(".ycoding")
    expect(await readdir(path.dirname(f.desktop)).catch(() => [])).toEqual([])
    expect(await readFile(path.join(f.home, ".zshrc"), "utf8")).toBe("# existing profile\n")
  })

  test.each(["symlink", "linked parent", "foreign app", "foreign host"])("leaves %s and the other installation untouched", async (fault) => {
    const f = await desktopFixture()
    const parent = path.dirname(f.desktop)
    const target = path.join(f.home, "keep")
    await mkdir(target)
    await writeFile(path.join(target, "original"), "keep")
    if (fault === "linked parent") await symlink(target, parent)
    if (fault === "symlink") {
      await mkdir(parent)
      await symlink(target, f.desktop)
    }
    if (fault === "foreign app") await Bun.write(path.join(f.desktop, "Contents/_CodeSignature/CodeResources"), "foreign")
    if (fault === "foreign host") await Bun.write(path.join(f.install, interactionChromeHostExecutable), "foreign")
    const result = fault === "foreign host" ? await f.invoke(["--cli-only"], f.pins) : await f.run()
    expect(result.exitCode, result.stderr).not.toBe(0)
    expect(await readdir(target)).toEqual(["original"])
    if (fault === "symlink") expect((await lstat(f.desktop)).isSymbolicLink()).toBe(true)
    if (fault === "foreign app") expect(await readFile(path.join(f.desktop, "Contents/_CodeSignature/CodeResources"), "utf8")).toBe("foreign")
    if (fault === "foreign host") expect(await readFile(path.join(f.install, interactionChromeHostExecutable), "utf8")).toBe("foreign")
    expect(await Bun.file(path.join(f.install, "ycoding")).exists()).toBe(false)
  })

  test.each(["receipt", "desktop"])("restores both old releases after a failed %s swap", async (failed) => {
    const f = await desktopFixture()
    expect((await f.run()).exitCode).toBe(0)
    const update = await desktopFixture("0.1.3")
    await failFirstMove(update, failed === "receipt" ? ".ycoding-native-release" : "../../Applications/YCoding Desktop.app")
    const result = await runInstaller({ ...update, home: f.home }, {}, [], path.join(update.fixture, "install.sh"))
    expect(result.exitCode, result.stderr).not.toBe(0)
    expect(await readFile(path.join(f.desktop, "Contents/Resources/backend/ycoding-runtime"), "utf8")).toBe(runtimeScript("0.1.2"))
    expect(await readFile(path.join(f.install, "ycoding-runtime"), "utf8")).toBe(runtimeScript("0.1.2"))
    expect(await readFile(path.join(f.install, ".ycoding-native-release"), "utf8")).toContain("0.1.2 ")
    expect(await readdir(path.dirname(f.desktop))).toEqual(["YCoding Desktop.app"])
    expect((await readdir(f.install)).filter((name) => name.startsWith("."))).toEqual([".ycoding-native-release"])
  })

  test("YCODING_DESKTOP_APP replaces the Desktop where it is installed, restores it on failure and never creates ~/Applications", async () => {
    const f = await desktopFixture()
    const desktop = path.join(path.dirname(f.home), "Applications", "YCoding Desktop.app")
    const env = { YCODING_VERSION: f.version, YCODING_DESKTOP_APP: desktop }
    expect((await runInstaller(f, env, [], path.join(f.fixture, "install.sh"))).exitCode).toBe(0)
    const update = await desktopFixture("0.1.3")
    await writeExecutable(path.join(update.path.split(":")[0]!, "mv"), `#!/bin/sh
destination=
for argument do destination=$argument; done
if [ "$destination" = '${desktop}' ] && [ ! -e "$FIXTURE/mv-failed" ]; then touch "$FIXTURE/mv-failed"; exit 70; fi
exec /bin/mv "$@"
`)
    const failed = await runInstaller({ ...update, home: f.home }, { ...env, YCODING_VERSION: "0.1.3" }, [], path.join(update.fixture, "install.sh"))
    expect(failed.exitCode, failed.stderr).not.toBe(0)
    expect(await readFile(path.join(desktop, "Contents/Resources/backend/ycoding-runtime"), "utf8")).toBe(runtimeScript("0.1.2"))
    expect(await readFile(path.join(f.install, ".ycoding-native-release"), "utf8")).toContain("0.1.2 ")
    expect(await readdir(path.dirname(desktop))).toEqual(["YCoding Desktop.app"])
    const result = await runInstaller({ ...update, home: f.home }, { ...env, YCODING_VERSION: "0.1.3" }, [], path.join(update.fixture, "install.sh"))
    expect(result.exitCode, result.stderr).toBe(0)
    expect(result.stdout).toContain(`Installed YCoding Desktop 0.1.3 to ${desktop}`)
    expect(await readFile(path.join(desktop, "Contents/Resources/backend/ycoding-runtime"), "utf8")).toBe(runtimeScript("0.1.3"))
    expect(await readFile(path.join(f.install, ".ycoding-native-release"), "utf8")).toContain("0.1.3 ")
    expect(await readdir(f.home)).not.toContain("Applications")
    const cleanup = await runInstaller({ ...update, home: f.home }, { ...env, YCODING_VERSION: "0.1.3" }, ["--cleanup-rollback"], path.join(update.fixture, "install.sh"))
    expect(cleanup.exitCode, cleanup.stderr).toBe(0)
    expect(await readdir(path.dirname(desktop))).toEqual(["YCoding Desktop.app"])
  }, 60_000)

  test.each(["relative/YCoding Desktop.app", "/tmp/Other.app", "/tmp/YCoding Desktop.app/"])("rejects YCODING_DESKTOP_APP %s before any request", async (value) => {
    const f = await desktopFixture()
    const result = await f.invoke([], { YCODING_DESKTOP_APP: value })
    expect(result.exitCode).not.toBe(0)
    expect(result.stderr).toContain("YCODING_DESKTOP_APP")
    expect(await releaseRequests(f)).toEqual([])
  })

  test("pinned embedded CLI rejects incorrect or malformed pins even when the checksum manifest is valid", async () => {
    const f = await desktopFixture()
    for (const key of Object.keys(f.pins)) {
      for (const value of ["", "0".repeat(64), `${f.pins.YCODING_EXPECTED_CLI_SHA256}\nextra`]) {
        const result = await f.invoke(["--cli-only"], { [key]: value })
        expect(result.exitCode).not.toBe(0)
        expect(result.stderr).toContain(key)
        expect(await readdir(f.home)).toEqual([".zshrc"])
      }
    }
  })

  test("pinned CLI refuses newer verified receipts and cannot force an unverified replacement", async () => {
    const f = await desktopFixture()
    await mkdir(f.install, { recursive: true })
    await writeExecutable(path.join(f.install, "ycoding"), nativeExecutable)
    const rejected = await f.invoke(["--cli-only", "--replace-bun"], { ...f.pins, YCODING_REPLACE_BUN: "1" })
    expect(rejected.exitCode).not.toBe(0)
    const runtime = runtimeScript("0.1.10")
    await writeExecutable(path.join(f.install, "ycoding-runtime"), runtime)
    await writeFile(path.join(f.install, ".ycoding-native-release"), `0.1.10 ${digest(nativeExecutable)} ${digest(runtime)}\n`)
    const result = await f.invoke(["--cli-only"], f.pins)
    expect(result.exitCode).not.toBe(0)
    expect(result.stderr).toContain("0.1.10")
    expect(await readFile(path.join(f.install, "ycoding-runtime"), "utf8")).toBe(runtime)
    expect(await releaseRequests(f)).toEqual([])
  })

  test("a pinned update never deletes unrelated extension files or a newer legacy CLI", async () => {
    const f = await desktopFixture()
    const first = await f.invoke(["--cli-only"], f.pins)
    expect(first.exitCode, first.stderr).toBe(0)
    const extra = path.join(f.install, "ycoding-chrome-extension/unrelated")
    await writeFile(extra, "keep")
    const rejected = await f.invoke(["--cli-only"], f.pins)
    expect(rejected.exitCode).not.toBe(0)
    expect(await readFile(extra, "utf8")).toBe("keep")
    await rm(extra)
    const legacy = path.join(f.home, ".local/bin")
    const runtime = runtimeScript("0.1.3")
    await mkdir(legacy, { recursive: true })
    await writeExecutable(path.join(legacy, "ycoding"), nativeExecutable)
    await writeExecutable(path.join(legacy, "ycoding-runtime"), runtime)
    await writeFile(path.join(legacy, ".ycoding-native-release"), `0.1.3 ${digest(nativeExecutable)} ${digest(runtime)}\n`)
    const result = await f.invoke(["--cli-only"], f.pins)
    expect(result.exitCode).not.toBe(0)
    expect(result.stderr).toContain("0.1.3")
    expect(await readFile(path.join(legacy, "ycoding-runtime"), "utf8")).toBe(runtime)
  })

  test("a pinned CLI reinstall registers Chrome added later and preserves Chromium registration", async () => {
    const f = await desktopFixture("0.2.1")
    const support = path.join(f.home, "Library/Application Support")
    const chrome = path.join(support, "Google/Chrome")
    const chromium = path.join(support, "Chromium")
    const manifest = path.join("NativeMessagingHosts", `${interactionChromeHostManifest}.json`)
    await mkdir(chromium, { recursive: true })
    const first = await f.invoke(["--cli-only"], f.pins)
    expect(first.exitCode, first.stderr).toBe(0)
    expect(await readdir(support)).toEqual(["Chromium"])
    const registered = await readFile(path.join(chromium, manifest), "utf8")
    await mkdir(path.join(chrome, "Default"), { recursive: true })
    await mkdir(path.join(support, "Google Chrome"))
    const repair = await f.invoke(["--cli-only"], f.pins)
    expect(repair.exitCode, repair.stderr).toBe(0)
    expect(await readdir(chrome)).toContain("NativeMessagingHosts")
    expect(await readFile(path.join(chrome, manifest), "utf8")).toBe(registered)
    expect(await readFile(path.join(chromium, manifest), "utf8")).toBe(registered)
    expect(await readdir(path.join(support, "Google Chrome"))).toEqual([])
  })

  test("repairs missing Chrome registration after the 0.2.1 embedded installer updates to 0.2.2", async () => {
    const f = await desktopFixture("0.2.2")
    const support = path.join(f.home, "Library/Application Support")
    const chrome = path.join(support, "Google/Chrome/NativeMessagingHosts")
    const manifest = path.join(chrome, `${interactionChromeHostManifest}.json`)
    const chromium = path.join(support, "Chromium/NativeMessagingHosts", `${interactionChromeHostManifest}.json`)
    await mkdir(chrome, { recursive: true })
    await writeFile(path.join(chrome, "other.json"), "other")
    await mkdir(path.join(support, "Chromium"))
    const previous = await desktopFixture("0.2.1")
    const old = path.join(f.fixture, "previous.sh")
    await writeFile(old, (await readFile(path.join(f.fixture, "install.sh"), "utf8")).replaceAll("Google/Chrome", "Google Chrome"))
    const first = await runInstaller({ ...previous, home: f.home }, {}, ["--cli-only"], old)
    expect(first.exitCode, first.stderr).toBe(0)
    const upgrade = await runInstaller(f, {}, ["--cli-only"], old)
    expect(upgrade.exitCode, upgrade.stderr).toBe(0)
    const host = path.join(f.install, interactionChromeHostExecutable)
    expect(await readFile(host, "utf8")).toBe(chromeHostExecutable)
    const snapshot = async () => Promise.all([host, "ycoding", "ycoding-runtime", ".ycoding-native-release", chromium, path.join(f.home, ".zshrc")]
      .map(async (file) => (await lstat(path.resolve(f.install, file))).ino))
    const before = await snapshot()
    await rm(path.join(f.fixture, "requests"))
    const check = await f.invoke(["--check"])
    expect(check.stdout).toBe("0.2.2 0.2.2\n")
    expect(await Bun.file(manifest).exists()).toBe(false)
    const repair = await f.invoke(["--repair-chrome-host"], { YCODING_VERSION: "" })
    expect(await Bun.file(manifest).exists(), repair.stderr).toBe(true)
    expect(repair.exitCode).toBe(0)
    expect(await Bun.file(manifest).json()).toEqual({
      name: interactionChromeHostManifest,
      description: interactionChromeHostManifestDescription,
      path: host,
      type: "stdio",
      allowed_origins: interactionChromeHostOrigins,
    })
    const registered = await lstat(manifest)
    expect((await f.invoke(["--repair-chrome-host"])).exitCode).toBe(0)
    expect((await lstat(manifest)).ino).toBe(registered.ino)
    expect(await snapshot()).toEqual(before)
    expect(await readFile(path.join(chrome, "other.json"), "utf8")).toBe("other")
    expect(await releaseRequests(f)).toEqual([])
    expect((await readdir(support)).sort()).toEqual(["Chromium", "Google"])
  })

  test("repair preserves a conflicting manifest, handles browsers independently and recovers after removal", async () => {
    const f = await desktopFixture("0.2.2")
    expect((await f.invoke(["--cli-only"], f.pins)).exitCode).toBe(0)
    const support = path.join(f.home, "Library/Application Support")
    const chrome = path.join(support, "Google/Chrome/NativeMessagingHosts")
    const manifest = path.join(chrome, `${interactionChromeHostManifest}.json`)
    const chromium = path.join(support, "Chromium")
    await mkdir(chrome, { recursive: true })
    await mkdir(chromium)
    const foreign = JSON.stringify({ name: interactionChromeHostManifest, description: interactionChromeHostManifestDescription,
      path: path.join(f.fixture, "foreign-host"), type: "stdio", allowed_origins: interactionChromeHostOrigins })
    await writeFile(manifest, foreign)
    const conflict = await f.invoke(["--repair-chrome-host"])
    expect(conflict.exitCode).toBe(1)
    expect(conflict.stderr).toContain("leaving a different registration")
    expect(await readFile(manifest, "utf8")).toBe(foreign)
    expect(await Bun.file(path.join(chromium, "NativeMessagingHosts", path.basename(manifest))).exists()).toBe(true)
    await rm(manifest)
    await symlink(f.fixture, manifest)
    expect((await f.invoke(["--repair-chrome-host"])).exitCode).toBe(1)
    expect((await lstat(manifest)).isSymbolicLink()).toBe(true)
    await rm(manifest)
    expect((await f.invoke(["--repair-chrome-host"])).exitCode).toBe(0)
    expect(await readdir(chrome)).toEqual([path.basename(manifest)])
    const compact = JSON.stringify(await Bun.file(manifest).json())
    await writeFile(manifest, compact)
    expect((await f.invoke(["--repair-chrome-host"])).exitCode).toBe(0)
    expect(await readFile(manifest, "utf8")).toBe(compact)
  })

  test("repair refuses a directory that appears at publication and leaves no staged manifest", async () => {
    const f = await desktopFixture("0.2.4")
    expect((await f.invoke(["--cli-only"])).exitCode).toBe(0)
    const chrome = path.join(f.home, "Library/Application Support/Google/Chrome/NativeMessagingHosts")
    const manifest = path.join(chrome, `${interactionChromeHostManifest}.json`)
    await mkdir(chrome, { recursive: true })
    for (const command of ["mv", "link"]) {
      await writeExecutable(path.join(f.path.split(":")[0]!, command), `#!/bin/sh
set -eu
for arg do target=$arg; done
case "$target" in */com.ycoding.extension.json) mkdir "$target" ;; esac
exec /bin/${command} "$@"
`)
    }
    const blocked = await f.invoke(["--repair-chrome-host"])
    expect(blocked.exitCode).toBe(1)
    expect(blocked.stderr).toContain("failed to register")
    expect(await readdir(manifest)).toEqual([])
    expect(await readdir(chrome)).toEqual([path.basename(manifest)])
    await rm(manifest, { recursive: true })
    for (const command of ["mv", "link"]) await rm(path.join(f.path.split(":")[0]!, command))
    expect((await f.invoke(["--repair-chrome-host"])).exitCode).toBe(0)
    expect(await Bun.file(manifest).json()).toMatchObject({ name: interactionChromeHostManifest, path: path.join(f.install, interactionChromeHostExecutable) })
  })

  test("repair requires the release receipt and a verified owned executable, never an install or --check", async () => {
    const f = await desktopFixture("0.2.2")
    expect((await f.invoke(["--cli-only"])).exitCode).toBe(0)
    const chrome = path.join(f.home, "Library/Application Support/Google/Chrome")
    await mkdir(chrome, { recursive: true })
    await rm(path.join(f.fixture, "requests"))
    const repair = ["--repair-chrome-host"]
    for (const arg of ["--check", "--cli-only", "--replace-bun"]) expect((await f.invoke([...repair, arg])).exitCode).toBe(1)
    expect((await f.invoke(repair, f.pins)).exitCode).toBe(1)
    const host = path.join(f.install, interactionChromeHostExecutable)
    await chmod(host, 0o600)
    expect((await f.invoke(repair)).exitCode).toBe(1)
    await writeExecutable(host, "#!/bin/sh\nexit 99\n")
    expect((await f.invoke(repair)).exitCode).toBe(1)
    await rm(host)
    await symlink(path.join(f.fixture, interactionChromeHostExecutable), host)
    expect((await f.invoke(repair)).exitCode).toBe(1)
    await rm(host)
    await writeExecutable(host, chromeHostExecutable)
    await writeFile(path.join(f.install, "ycoding-runtime"), "changed")
    expect((await f.invoke(repair)).exitCode).toBe(1)
    expect(await readdir(chrome)).toEqual([])
    expect(await releaseRequests(f)).toEqual([])
  })

  test("pinned CLI commits despite browser registration failure and never edits the profile", async () => {
    const f = await desktopFixture()
    await Bun.write(path.join(f.home, "Library/Application Support/Google/Chrome/NativeMessagingHosts"), "blocked")
    const result = await f.invoke(["--cli-only"], f.pins)
    expect(result.exitCode, result.stderr).toBe(0)
    expect(result.stderr).toContain("Warning")
    expect(await readFile(path.join(f.install, "ycoding-runtime"), "utf8")).toBe(runtimeScript(f.version))
    expect(await readFile(path.join(f.home, ".zshrc"), "utf8")).toBe("# existing profile\n")
    expect(await readdir(f.home)).not.toContain("Applications")
    await failFirstMove(f, ".ycoding-native-release")
    const retry = await f.invoke(["--cli-only"], f.pins)
    expect(retry.exitCode).not.toBe(0)
    expect(retry.stderr).toContain("Failed to install the native release receipt")
    expect(await readFile(path.join(f.install, "ycoding-runtime"), "utf8")).toBe(runtimeScript(f.version))
  })

  test.each(["before", "after"])("pinned CLI handles TERM %s commit without misreporting the result", async (phase) => {
    const f = await desktopFixture()
    const first = await f.invoke(["--cli-only"], f.pins)
    expect(first.exitCode, first.stderr).toBe(0)
    const update = await desktopFixture("0.1.3")
    await mkdir(path.join(f.home, "Library/Application Support/Google/Chrome"), { recursive: true })
    await writeExecutable(path.join(update.path.split(":")[0]!, "mv"), `#!/bin/sh
set -eu
/bin/mv "$@"
case "$3" in
  ${phase === "before" ? "*/.ycoding-runtime-backup.*" : "*/com.ycoding.extension.json"}) kill -TERM "$PPID" ;;
esac
`)
    const result = await runInstaller({ ...update, home: f.home }, update.pins, ["--cli-only"], path.join(update.fixture, "install.sh"))
    expect(result.exitCode, result.stderr).toBe(phase === "before" ? 1 : 0)
    const version = phase === "before" ? f.version : update.version
    expect(await readFile(path.join(f.install, "ycoding-runtime"), "utf8")).toBe(runtimeScript(version))
    expect(await readFile(path.join(f.install, ".ycoding-native-release"), "utf8")).toContain(`${version} `)
    if (phase === "before") {
      expect((await readdir(f.install)).filter((name) => name.startsWith("."))).toEqual([".ycoding-native-release"])
    } else {
      expect(await Bun.file(path.join(f.install, ".ycoding-rollback-manifest")).exists()).toBe(true)
      const cleaned = await runInstaller({ ...update, home: f.home }, {}, ["--cleanup-rollback"], path.join(update.fixture, "install.sh"))
      expect(cleaned.exitCode, cleaned.stderr).toBe(0)
      expect((await readdir(f.install)).filter((name) => name.startsWith("."))).toEqual([".ycoding-native-release"])
    }
  })
})

describe("interrupted and older installs", () => {
  const prior = "#!/bin/sh\nexit 21\n"
  const killAfterMoves = async (f: { path: string }) =>
    writeExecutable(path.join(f.path.split(":")[0]!, "mv"), `#!/bin/sh
/bin/mv "$@" || exit
[ -n "\${KILL_AFTER:-}" ] || exit 0
count=$(/bin/cat "$FIXTURE/\${MOVES_FILE:-moves}" 2>/dev/null || echo 0)
count=$((count + 1))
echo "$count" > "$FIXTURE/\${MOVES_FILE:-moves}"
[ "$count" != "$KILL_AFTER" ] || kill -9 "$PPID"
exit 0
`)
  const installedAs = async (install: string, version: string, content = prior) => {
    await mkdir(install, { recursive: true })
    await writeExecutable(path.join(install, "ycoding"), content)
    await writeExecutable(path.join(install, "ycoding-runtime"), content)
    await writeFile(path.join(install, ".ycoding-native-release"), `${version} ${digest(content)} ${digest(content)}\n`)
  }
  const killedAfter = async (moves: number, older: boolean, args: string[] = []) => {
    const f = await desktopFixture()
    if (older) {
      const first = await f.invoke(args)
      expect(first.exitCode, first.stderr).toBe(0)
      await installedAs(f.install, "0.1.1")
    }
    await killAfterMoves(f)
    const cut = await f.invoke(args, { KILL_AFTER: String(moves) })
    return { f, killed: cut.exitCode !== 0 }
  }
  const expectInstalled = async (f: Awaited<ReturnType<typeof desktopFixture>>, note: string) => {
    expect(await readFile(path.join(f.install, "ycoding"), "utf8"), note).toBe(nativeExecutable)
    expect(await readFile(path.join(f.install, "ycoding-runtime"), "utf8"), note).toBe(runtimeScript("0.1.2"))
    expect(await readFile(path.join(f.install, ".ycoding-native-release"), "utf8"), note).toBe(`0.1.2 ${digest(nativeExecutable)} ${digest(runtimeScript("0.1.2"))}\n`)
    expect((await readdir(f.install)).filter((name) => name.startsWith(".ycoding-native-receipt.")), note).toEqual([])
    expect(await Bun.file(path.join(f.desktop, "Contents/Info.plist")).exists(), note).toBe(true)
  }

  for (const older of [false, true]) {
    test(`${older ? "an update" : "a first install"} killed after any of its moves is finished by the same command`, async () => {
      let points = 0
      for (let moves = 1; moves < 30; moves++) {
        const { f, killed } = await killedAfter(moves, older)
        if (!killed) break
        const complete = `0.1.2 ${digest(nativeExecutable)} ${digest(runtimeScript("0.1.2"))}\n`
        const receipt = Bun.file(path.join(f.install, ".ycoding-native-release"))
        if (older && !((await receipt.exists()) && (await receipt.text()) === complete)) {
          const check = await f.invoke(["--check"])
          expect(check.stdout, `killed after move ${moves}: ${check.stderr}`).toBe("0.1.1 0.1.2\n")
          await f.invoke(["--cli-only"], { KILL_AFTER: String((moves % 5) + 1), MOVES_FILE: "second" })
        }
        const again = await f.invoke([])
        expect(again.exitCode, `killed after move ${moves}: ${again.stderr}`).toBe(0)
        await expectInstalled(f, `killed after move ${moves}`)
        points++
      }
      expect(points).toBeGreaterThanOrEqual(older ? 9 : 5)
    }, 600_000)
  }

  test("on Linux an update killed after any of its moves is finished by the same command", async () => {
    let points = 0
    for (let moves = 1; moves < 30; moves++) {
      const f = await setup({ system: "Linux", machine: "x86_64", version: "0.4.7" })
      const files = { "ycoding-native": nativeExecutable, "ycoding-runtime": runtimeScript("0.4.7"), "ycoding-chrome-host": "#!/bin/sh\nexit 1\n" }
      for (const [name, content] of Object.entries(files)) await writeExecutable(path.join(f.fixture, name), content)
      await writeInteractionLinuxArchive(f, Object.keys(files))
      const install = path.join(f.home, ".ycoding/bin")
      const first = await runInstaller(f)
      expect(first.exitCode, first.stderr).toBe(0)
      await installedAs(install, "0.4.6")
      await killAfterMoves(f)
      const cut = await runInstaller(f, { KILL_AFTER: String(moves) })
      if (cut.exitCode === 0) break
      const again = await runInstaller(f)
      expect(again.exitCode, `killed after move ${moves}: ${again.stderr}`).toBe(0)
      expect(await readFile(path.join(install, "ycoding-runtime"), "utf8")).toBe(runtimeScript("0.4.7"))
      points++
    }
    expect(points).toBeGreaterThanOrEqual(5)
  }, 600_000)

  test("after a kill, an executable or runtime that no release wrote is still refused and kept", async () => {
    for (const name of ["ycoding", "ycoding-runtime"]) {
      for (let moves = 1; moves < 30; moves++) {
        const { f, killed } = await killedAfter(moves, true, ["--cli-only"])
        if (!killed) break
        const file = path.join(f.install, name)
        if (!(await Bun.file(file).exists())) continue
        await writeExecutable(file, "someone else\n")
        const again = await f.invoke(["--cli-only"])
        expect(again.exitCode, `${name} changed after move ${moves}`).not.toBe(0)
        expect(await readFile(file, "utf8")).toBe("someone else\n")
      }
    }
  }, 600_000)

  test("a pinned install killed after any of its moves is finished with the runtime pin alone", async () => {
    let points = 0
    for (let moves = 1; moves < 30; moves++) {
      const f = await desktopFixture()
      const first = await f.invoke(["--cli-only"], f.pins)
      expect(first.exitCode, first.stderr).toBe(0)
      await installedAs(f.install, "0.1.1")
      await killAfterMoves(f)
      const cut = await f.invoke(["--cli-only"], { ...f.pins, KILL_AFTER: String(moves) })
      if (cut.exitCode === 0) break
      const again = await f.invoke(["--cli-only"], { YCODING_EXPECTED_RUNTIME_SHA256: f.pins.YCODING_EXPECTED_RUNTIME_SHA256 })
      expect(again.exitCode, `killed after move ${moves}: ${again.stderr}`).toBe(0)
      expect(await readFile(path.join(f.install, "ycoding"), "utf8")).toBe(nativeExecutable)
      expect(await readFile(path.join(f.install, "ycoding-runtime"), "utf8")).toBe(runtimeScript("0.1.2"))
      points++
    }
    expect(points).toBeGreaterThanOrEqual(5)
  }, 600_000)

  test.each(["0.4.6", "0.4.7"])("the public launcher survives every swap to %s and a retry keeps the original", async (target) => {
    const previous = target === "0.4.6" ? "0.4.7" : "0.4.6"
    for (const move of [5, 6, 11, 12, 13, 14, 15]) {
      const f = await desktopFixture(target)
      const original = await desktopFixture(previous)
      const first = await runInstaller({ ...original, home: f.home }, {}, [], path.join(original.fixture, "install.sh"))
      expect(first.exitCode, first.stderr).toBe(0)
      await installedAs(f.install, previous)
      await killAfterMoves(f)
      const cut = await f.invoke([], { KILL_AFTER: String(move) })
      expect(cut.exitCode, `move ${move}`).not.toBe(0)
      expect(await readFile(path.join(f.fixture, "moves"), "utf8")).toBe(`${move}\n`)
      const launcher = path.join(f.install, "ycoding")
      const installed = await readFile(launcher, "utf8")
      const switched = target === "0.4.6" ? move >= 14 : move >= 6
      expect(installed, `move ${move}`).toBe(switched ? nativeExecutable : prior)
      if (target === "0.4.6" && switched) {
        expect(await readFile(path.join(f.install, ".ycoding-native-release"), "utf8")).toBe(`${target} ${digest(nativeExecutable)} ${digest(runtimeScript(target))}\n`)
        expect(await readFile(path.join(f.desktop, "Contents/Resources/backend/ycoding-runtime"), "utf8")).toBe(runtimeScript(target))
      }
      const retry = await f.invoke([])
      expect(retry.exitCode, `move ${move}: ${retry.stderr}`).toBe(0)
      expect(await readFile(launcher, "utf8")).toBe(nativeExecutable)
      expect(await readFile(path.join(f.install, "ycoding-runtime"), "utf8")).toBe(runtimeScript(target))
      const saved = (await readdir(f.install)).filter((name) => name.startsWith(".ycoding-backup."))
      expect(await Promise.all(saved.map((name) => readFile(path.join(f.install, name), "utf8")))).toContain(prior)
    }
  }, 600_000)

  test("the last rollback swap needs the named target, the staged launcher and both intact release pairs", async () => {
    const f = await desktopFixture("0.4.6")
    expect((await f.invoke([])).exitCode).toBe(0)
    await installedAs(f.install, "0.4.7")
    await killAfterMoves(f)
    expect((await f.invoke([], { KILL_AFTER: "13" })).exitCode).not.toBe(0)
    const requests = await releaseRequests(f)
    const before = (await readdir(f.install)).sort()
    const files = before.filter((name) => /^\.ycoding(?:-runtime-backup|-native-receipt-backup)?\.[a-zA-Z0-9]{6}$/.test(name))
    expect(files).toHaveLength(3)
    const check = await f.invoke(["--check"])
    expect(check.stdout, check.stderr).toBe("0.4.7 0.4.6\n")
    expect((await f.invoke(["--check"], { YCODING_VERSION: "0.4.5" })).stdout).toBe("- 0.4.5\n")
    for (const name of [...files, ".ycoding-native-release", "ycoding-runtime", "ycoding"]) {
      const file = path.join(f.install, name)
      const content = await readFile(file)
      await writeFile(file, "not a release\n")
      const refused = await f.invoke([])
      expect(refused.exitCode, name).not.toBe(0)
      expect(await readFile(file, "utf8")).toBe("not a release\n")
      await writeFile(file, content)
    }
    const launcher = path.join(f.install, files.find((name) => name.startsWith(".ycoding."))!)
    const linked = path.join(f.fixture, "linked-launcher")
    await copyFile(launcher, linked)
    await rm(launcher)
    await symlink(linked, launcher)
    expect((await f.invoke([])).exitCode).not.toBe(0)
    expect((await lstat(launcher)).isSymbolicLink()).toBe(true)
    expect((await readdir(f.install)).sort()).toEqual(before)
    expect(await releaseRequests(f)).toEqual(requests)
  }, 60_000)

  test("0.4.7 goes back to 0.4.6 when it is named, also after that command was killed", async () => {
    for (let moves = 0; moves < 30; moves++) {
      const f = await desktopFixture("0.4.6")
      await installedAs(f.install, "0.4.7")
      await killAfterMoves(f)
      const first = await f.invoke(["--cli-only"], { KILL_AFTER: String(moves || "") })
      const done = first.exitCode === 0 ? first : await f.invoke(["--cli-only"])
      expect(done.exitCode, `killed after move ${moves}: ${done.stderr}`).toBe(0)
      expect(await readFile(path.join(f.install, "ycoding-runtime"), "utf8")).toBe(runtimeScript("0.4.6"))
      if (moves > 0 && first.exitCode === 0) break
    }
  }, 600_000)

  const alphas = ["0.4.3-alpha.2", "0.4.3-alpha.3", "0.4.3-alpha.4"]
  test.each(alphas.flatMap((installed, index) =>
    ["0.4.2", "0.4.3-alpha.1", ...alphas.slice(0, index), "0.4.3", "0.4.4", "0.4.5", "0.4.6"].map((version) => ({ installed, version })),
  ))("an alpha store cannot be rolled back: %p", async (item) => {
    const fixture = await setup(item.installed === "0.4.3-alpha.4" ? { version: item.version } : { system: "Linux", machine: "x86_64", version: item.version })
    const install = path.join(fixture.home, ".ycoding/bin")
    await installedAs(install, item.installed)
    const result = await runInstaller(fixture)
    expect(result.exitCode).not.toBe(0)
    expect(result.stderr).toContain(`ycoding ${item.installed} cannot go back to ${item.version}`)
    expect(await releaseRequests(fixture)).toEqual([])
    expect(await readFile(path.join(install, "ycoding"), "utf8")).toBe(prior)
    expect(await readFile(path.join(install, "ycoding-runtime"), "utf8")).toBe(prior)
  })

  test("a Mac-only alpha.4 cannot replace a managed Linux alpha.3 or fetch its release files", async () => {
    const fixture = await setup({ system: "Linux", machine: "x86_64", version: "0.4.3-alpha.4" })
    const install = path.join(fixture.home, ".ycoding/bin")
    await installedAs(install, "0.4.3-alpha.3")
    const before = await readFile(path.join(install, ".ycoding-native-release"), "utf8")
    const result = await runInstaller(fixture)
    expect(result.exitCode).toBe(1)
    expect(result.stderr).toContain("YCoding 0.4.3-alpha.4 has no Linux build")
    expect(await releaseRequests(fixture)).toEqual([])
    expect(await readFile(path.join(install, ".ycoding-native-release"), "utf8")).toBe(before)
    expect(await readFile(path.join(install, "ycoding"), "utf8")).toBe(prior)
    expect(await readFile(path.join(install, "ycoding-runtime"), "utf8")).toBe(prior)
  })

  const linuxAlpha = async (version: string) => {
    const f = await setup({ system: "Linux", machine: "x86_64", version })
    const files = { "ycoding-native": nativeExecutable, "ycoding-runtime": runtimeScript(version), "ycoding-chrome-host": chromeHostExecutable }
    for (const [name, content] of Object.entries(files)) await writeExecutable(path.join(f.fixture, name), content)
    await writeInteractionLinuxArchive(f, Object.keys(files))
    return f
  }

  const retired = ["0.4.3", "0.4.4", "0.4.5", "0.4.6", "0.4.3-alpha.1", ...alphas]
  const stable = "0.5.0"
  const updateFixture = "0.5.1"
  const stableBase = "https://github.com/Althenia/ycoding/releases/download/v0.5.0"
  const stableAssets = [`${stableBase}/ycoding-0.5.0-checksums.txt`, `${stableBase}/ycoding-0.5.0-darwin-arm64.tar.gz`, `${stableBase}/YCoding-Desktop-v0.5.0-darwin-arm64.zip`]
  const protectedFiles = async (home: string) => {
    const files = [".ycoding/data/core.redb", ".ycoding/data/core.redb.pre-upgrade-v14-backup", ".ycoding/config/ycoding.json", ".ycoding/bin/.ycoding-backup.Keep01", "Applications/kept/previous"]
    for (const file of files) await Bun.write(path.join(home, file), `original ${file}`)
    return async () => {
      for (const file of files) expect(await readFile(path.join(home, file), "utf8")).toBe(`original ${file}`)
    }
  }

  const macAlpha = "0.5.0-alpha.1"

  test.each(["0.4.3-alpha.3", "0.4.6"])("0.5.0-alpha.1 upgrades the Mac pair from %s only when named", async (installed) => {
    const f = await desktopFixture(macAlpha)
    await installedAs(f.install, installed)
    const kept = await protectedFiles(f.home)
    await writeFile(path.join(f.fixture, "releases"), JSON.stringify([
      { tag_name: `v${macAlpha}`, draft: false, prerelease: true },
      { tag_name: "v0.4.6", draft: false, prerelease: false },
    ]))
    const check = await f.invoke(["--check"], { YCODING_VERSION: "" })
    expect(check.stdout, check.stderr).toBe(`${installed} 0.4.6\n`)
    const result = await f.invoke([])
    expect(result.exitCode, result.stderr).toBe(0)
    const base = `https://github.com/Althenia/ycoding/releases/download/v${macAlpha}`
    expect(await releaseRequests(f)).toEqual([releaseListURL, `${base}/ycoding-${macAlpha}-checksums.txt`, `${base}/${f.asset}`, `${base}/${f.zip}`])
    expect(await readFile(path.join(f.install, ".ycoding-native-release"), "utf8")).toBe(`${macAlpha} ${digest(nativeExecutable)} ${digest(runtimeScript(macAlpha))}\n`)
    expect(await readFile(path.join(f.desktop, "Contents/Resources/backend/ycoding-runtime"), "utf8")).toBe(runtimeScript(macAlpha))
    await kept()
  })

  test.each(["0.4.2", "0.4.6", "0.4.7", "0.5.0-alpha.0"])("0.5.0-alpha.1 protects active and interrupted installs from %s", async (version) => {
    const f = await desktopFixture(version)
    await installedAs(f.install, macAlpha)
    const kept = await protectedFiles(f.home)
    const receipt = path.join(f.install, ".ycoding-native-release")
    const original = await readFile(receipt, "utf8")
    for (const source of ["active", "staged", "backup"]) {
      if (source !== "active") {
        const old = `0.4.6 ${digest(prior)} ${digest(prior)}\n`
        await writeFile(path.join(f.install, ".ycoding-native-receipt.New123"), source === "staged" ? original : old)
        await writeFile(path.join(f.install, ".ycoding-native-receipt-backup.Old123"), source === "backup" ? original : old)
        if (source === "staged") await rm(receipt)
      }
      const before = (await readdir(f.install)).sort()
      const result = await f.invoke(["--cli-only"])
      expect(result.exitCode, source).toBe(1)
      expect(result.stderr).toContain(`ycoding ${macAlpha} cannot go back to ${version}; keep version ${macAlpha} or newer`)
      expect(await releaseRequests(f)).toEqual([])
      expect((await readdir(f.install)).sort()).toEqual(before)
      expect(await readFile(path.join(f.install, "ycoding-runtime"), "utf8")).toBe(prior)
      await kept()
    }
  })

  test("0.5.0-alpha.1 Desktop protects its store even when the terminal receipt is older", async () => {
    const f = await desktopFixture(macAlpha)
    expect((await f.run()).exitCode).toBe(0)
    await installedAs(f.install, "0.4.6")
    const kept = await protectedFiles(f.home)
    const before = await releaseRequests(f)
    for (const args of [[], ["--cli-only"]]) {
      const result = await f.invoke(args, { YCODING_VERSION: "0.4.6" })
      expect(result.exitCode).toBe(1)
      expect(result.stderr).toContain(`ycoding ${macAlpha} cannot go back to 0.4.6`)
      expect(await releaseRequests(f)).toEqual(before)
      expect(await readFile(path.join(f.desktop, "Contents/Resources/backend/ycoding-runtime"), "utf8")).toBe(runtimeScript(macAlpha))
      expect(await readFile(path.join(f.install, "ycoding-runtime"), "utf8")).toBe(prior)
      await kept()
    }
  })

  const previousBuilds = [macAlpha, "0.5.0-alpha.2", "0.5.0-alpha.3", "0.5.0-alpha.4", "0.5.0-alpha.5", "0.5.0-alpha.6", "0.5.0-alpha.7", "0.5.0-alpha.8", "0.5.0-alpha.9", "0.5.0-beta.1"]
  const previewPairs = previousBuilds.slice(1).flatMap((preview, index) =>
    previousBuilds.slice(0, index + 2).map((previous) => ({ previous, preview })),
  )

  test.each(["0.5.0-alpha.5", "0.5.0-alpha.6", "0.5.0-alpha.7", "0.5.0-alpha.8", "0.5.0-alpha.9", "0.5.0-beta.1"].flatMap((version) =>
    ["Linux", "Darwin"].map((system) => ({ version, system })),
  ))("Mac-only preview %p refuses a fresh x64 install before any request or change", async (item) => {
    const f = await setup({ system: item.system, machine: "x86_64", version: item.version })
    const result = await runInstaller(f)
    expect(await releaseRequests(f)).toEqual([])
    expect(await Bun.file(path.join(f.fixture, "curl-called")).exists()).toBe(false)
    expect(result.exitCode).toBe(1)
    expect(result.stderr).toContain(`YCoding ${item.version} is available only for Apple Silicon`)
    expect(await readdir(f.home)).toEqual([".zshrc"])
    expect(await readFile(path.join(f.home, ".zshrc"), "utf8")).toBe("# existing profile\n")
  })

  test.each(previewPairs.flatMap((pair) => ["Linux", "Darwin"].map((system) => ({ ...pair, system }))))("Mac-only preview refuses %p without a download", async (item) => {
    const f = await setup({ system: item.system, machine: "x86_64", version: item.preview })
    const install = path.join(f.home, ".ycoding/bin")
    await installedAs(install, item.previous)
    const kept = await protectedFiles(f.home)
    const before = (await readdir(f.home, { recursive: true })).sort()
    const result = await runInstaller(f)
    expect(await releaseRequests(f)).toEqual([])
    expect(await Bun.file(path.join(f.fixture, "curl-called")).exists()).toBe(false)
    expect(result.exitCode).toBe(1)
    expect(result.stderr).toContain(`YCoding ${item.preview} is available only for Apple Silicon`)
    expect((await readdir(f.home, { recursive: true })).sort()).toEqual(before)
    expect(await readFile(path.join(f.home, ".zshrc"), "utf8")).toBe("# existing profile\n")
    expect(await readFile(path.join(install, ".ycoding-native-release"), "utf8")).toBe(`${item.previous} ${digest(prior)} ${digest(prior)}\n`)
    expect(await readFile(path.join(install, "ycoding"), "utf8")).toBe(prior)
    expect(await readFile(path.join(install, "ycoding-runtime"), "utf8")).toBe(prior)
    await kept()
  })

  test.each(previewPairs)("Mac-only preview replaces %p only when named and keeps the matching data", async (item) => {
    const previous = item.previous
    const preview = item.preview
    const f = await desktopFixture(preview)
    const localRuntime = runtimeScript(previous).replace("exit 14", "exit 15")
    expect(localRuntime).not.toBe(runtimeScript(preview))
    const seed = await desktopFixture(previous, "", localRuntime)
    const first = await runInstaller({ ...seed, home: f.home }, {}, [], path.join(seed.fixture, "install.sh"))
    expect(first.exitCode, first.stderr).toBe(0)
    const kept = await protectedFiles(f.home)
    await writeFile(path.join(f.fixture, "releases"), JSON.stringify([
      { tag_name: `v${preview}`, draft: false, prerelease: true },
      { tag_name: "v0.4.6", draft: false, prerelease: false },
    ]))
    const check = await f.invoke(["--check"], { YCODING_VERSION: "" })
    expect(check.stdout, check.stderr).toBe(`${previous} 0.4.6\n`)
    expect(await readFile(path.join(f.install, "ycoding-runtime"), "utf8")).toBe(localRuntime)
    expect(await readFile(path.join(f.desktop, "Contents/Resources/backend/ycoding-runtime"), "utf8")).toBe(localRuntime)
    const result = await f.invoke([])
    expect(result.exitCode, result.stderr).toBe(0)
    const base = `https://github.com/Althenia/ycoding/releases/download/v${preview}`
    expect(await releaseRequests(f)).toEqual([releaseListURL, `${base}/ycoding-${preview}-checksums.txt`, `${base}/${f.asset}`, `${base}/${f.zip}`])
    expect(await readFile(path.join(f.install, ".ycoding-native-release"), "utf8")).toBe(`${preview} ${digest(nativeExecutable)} ${digest(runtimeScript(preview))}\n`)
    expect(await readFile(path.join(f.install, "ycoding-runtime"), "utf8")).toBe(runtimeScript(preview))
    expect(await readFile(path.join(f.desktop, "Contents/Resources/backend/ycoding-runtime"), "utf8")).toBe(runtimeScript(preview))
    await kept()
  })

  test.each(previousBuilds.slice(4).flatMap((version) =>
    ["fresh", ...previousBuilds.slice(0, previousBuilds.indexOf(version) + 1)].map((previous) => ({ version, previous })),
  ))("Mac-only preview %p installs only the named Mac CLI and runtime with --cli-only", async (item) => {
    const version = item.version
    const previous = item.previous
    const f = await desktopFixture(version)
    if (previous !== "fresh") await installedAs(f.install, previous)
    const kept = previous === "fresh" ? undefined : await protectedFiles(f.home)
    const result = await f.invoke(["--cli-only"])
    expect(result.exitCode, result.stderr).toBe(0)
    const base = `https://github.com/Althenia/ycoding/releases/download/v${version}`
    expect(await releaseRequests(f)).toEqual([`${base}/ycoding-${version}-checksums.txt`, `${base}/ycoding-${version}-darwin-arm64.tar.gz`])
    expect(await readFile(path.join(f.install, ".ycoding-native-release"), "utf8")).toBe(`${version} ${digest(nativeExecutable)} ${digest(runtimeScript(version))}\n`)
    expect(await readFile(path.join(f.install, "ycoding"), "utf8")).toBe(nativeExecutable)
    expect(await readFile(path.join(f.install, "ycoding-runtime"), "utf8")).toBe(runtimeScript(version))
    if (previous === "fresh") expect(await readdir(f.home)).not.toContain("Applications")
    if (kept) {
      expect(await readdir(path.dirname(f.desktop))).toEqual(["kept"])
      await kept()
    }
  })

  test.each(["Linux", "Darwin"])("0.5.0-alpha.1 refuses %s x64 before requesting assets", async (system) => {
    const f = await setup({ system, machine: "x86_64", version: macAlpha })
    const install = path.join(f.home, ".ycoding/bin")
    await installedAs(install, "0.4.3-alpha.3")
    const result = await runInstaller(f)
    expect(result.exitCode).toBe(1)
    expect(result.stderr).toContain(`YCoding ${macAlpha} is available only for Apple Silicon`)
    expect(await releaseRequests(f)).toEqual([])
    expect(await readFile(path.join(install, "ycoding-runtime"), "utf8")).toBe(prior)
  })

  test.each([
    ...["0.4.2", ...retired, ...previousBuilds].filter((version) => version !== "0.4.3-alpha.2").map((installed) => ({ installed, linux: false })),
    ...["0.4.3-alpha.2", "0.4.3-alpha.3"].map((installed) => ({ installed, linux: true })),
  ])("a verified install %p selects the stable v0.5.0 pair and keeps the prior binaries and data", async (item) => {
    const installed = item.installed
    const linux = item.linux
    const f = linux ? await linuxAlpha(stable) : await desktopFixture(stable)
    const install = path.join(f.home, ".ycoding/bin")
    await installedAs(install, installed)
    const kept = await protectedFiles(f.home)
    const script = linux ? installer : path.join(f.fixture, "install.sh")
    await writeFile(path.join(f.fixture, "releases"), JSON.stringify([
      { tag_name: "v0.5.1", draft: true, prerelease: false },
      { tag_name: "v0.5.0", draft: false, prerelease: false },
      { tag_name: "v0.5.2", draft: false, prerelease: true },
      { tag_name: "0.5.3", draft: false, prerelease: false },
      { tag_name: "v0.4.6", draft: true, prerelease: true },
      { tag_name: "v0.4.2", draft: false, prerelease: false },
    ]))
    const check = await runInstaller(f, { YCODING_VERSION: "" }, ["--check"], script)
    expect(check.exitCode, check.stderr).toBe(0)
    expect(check.stdout).toBe(`${installed} 0.5.0\n`)
    expect(await releaseRequests(f)).toEqual([releaseListURL])
    const result = await runInstaller(f, { YCODING_VERSION: "" }, [], script)
    expect(result.exitCode, result.stderr).toBe(0)
    const assets = linux ? [stableAssets[0]!, `${stableBase}/ycoding-0.5.0-linux-x64.tar.gz`] : stableAssets
    expect(await releaseRequests(f)).toEqual([releaseListURL, releaseListURL, ...assets])
    expect(await readFile(path.join(install, ".ycoding-native-release"), "utf8")).toBe(`0.5.0 ${digest(nativeExecutable)} ${digest(runtimeScript(stable))}\n`)
    expect(await readFile(path.join(install, "ycoding"), "utf8")).toBe(nativeExecutable)
    expect(await readFile(path.join(install, "ycoding-runtime"), "utf8")).toBe(runtimeScript(stable))
    if (!linux) expect(await readFile(path.join(f.home, "Applications/YCoding Desktop.app/Contents/Resources/backend/ycoding-runtime"), "utf8")).toBe(runtimeScript(stable))
    for (const prefix of [".ycoding-backup.", ".ycoding-runtime-backup."]) {
      const backups = (await readdir(install)).filter((name) => name.startsWith(prefix) && !name.endsWith(".Keep01"))
      expect(backups).toHaveLength(1)
      expect(await readFile(path.join(install, backups[0]!), "utf8")).toBe(prior)
    }
    await kept()
  })

  test.each(["0.4.2", ...retired, "0.4.6+local", "0.4.7", ...previousBuilds, "0.5.0-rc.1"])("a stable store refuses %s before requesting any assets, even after an interruption", async (version) => {
    const f = await setup({ version })
    const install = path.join(f.home, ".ycoding/bin")
    await installedAs(install, stable)
    const kept = await protectedFiles(f.home)
    const receipt = path.join(install, ".ycoding-native-release")
    const original = await readFile(receipt, "utf8")
    for (const interrupted of [false, true]) {
      if (interrupted) {
        await writeFile(path.join(install, ".ycoding-native-receipt.New123"), original)
        await writeFile(path.join(install, ".ycoding-native-receipt-backup.Old123"), `0.4.6 ${digest(prior)} ${digest(prior)}\n`)
        await rm(receipt)
      }
      const before = (await readdir(install)).sort()
      const result = await runInstaller(f)
      expect(result.exitCode, result.stderr).toBe(1)
      expect(result.stderr).toBe(`ycoding installer: ycoding 0.5.0 cannot go back to ${version}; keep version 0.5.0 or newer to protect the installed data.\n`)
      expect(await releaseRequests(f)).toEqual([])
      expect((await readdir(install)).sort()).toEqual(before)
      expect(await readFile(path.join(install, "ycoding"), "utf8")).toBe(prior)
      expect(await readFile(path.join(install, "ycoding-runtime"), "utf8")).toBe(prior)
      await kept()
    }
  })

  test.each([[stable, updateFixture], [updateFixture, stable], [stable, stable]] as const)("a combined %s to %s install resumes at all 15 move boundaries", async (from, to) => {
    const seed = await desktopFixture(from)
    for (let move = 1; move <= 15; move++) {
      const f = await desktopFixture(to)
      const first = await runInstaller({ ...seed, home: f.home }, {}, [], path.join(seed.fixture, "install.sh"))
      expect(first.exitCode, first.stderr).toBe(0)
      if (from !== to) await installedAs(f.install, from)
      const kept = await protectedFiles(f.home)
      await killAfterMoves(f)
      const cut = await f.invoke([], { KILL_AFTER: String(move) })
      expect(cut.exitCode, `move ${move}: ${cut.stderr}`).not.toBe(0)
      expect(await readFile(path.join(f.fixture, "moves"), "utf8")).toBe(`${move}\n`)
      const same = from === to
      const check = await f.invoke(["--check"], { YCODING_PROGRESS: "1" })
      expect(check.exitCode, check.stderr).toBe(0)
      const current = move < 14 ? from : to
      expect(check.stdout, `move ${move}`).toBe(`${same && move < 14 ? "YCODING_RESUME\n" : ""}${current} ${to}\n`)
      const before = (await readdir(f.install)).filter((name) => name.includes("-backup.") && !name.includes("-app-") && !name.includes("-extension-"))
      const snapshots = await Promise.all(before.map((name) => readFile(path.join(f.install, name))))
      const retry = await f.invoke([])
      expect(retry.exitCode, `move ${move}: ${retry.stderr}`).toBe(0)
      expect(await readFile(path.join(f.install, ".ycoding-native-release"), "utf8")).toBe(`${to} ${digest(nativeExecutable)} ${digest(runtimeScript(to))}\n`)
      expect(await readFile(path.join(f.install, "ycoding"), "utf8")).toBe(nativeExecutable)
      expect(await readFile(path.join(f.install, "ycoding-runtime"), "utf8")).toBe(runtimeScript(to))
      expect(await readFile(path.join(f.desktop, "Contents/Resources/backend/ycoding-runtime"), "utf8")).toBe(runtimeScript(to))
      expect(await Promise.all(before.map((name) => readFile(path.join(f.install, name))))).toEqual(snapshots)
      expect((await readdir(f.install)).filter((name) => name.startsWith(".ycoding-native-receipt."))).toEqual([])
      expect((await f.invoke(["--check"], { YCODING_PROGRESS: "1" })).stdout).toBe(`${to} ${to}\n`)
      await kept()
    }
  }, 600_000)

  test("a lost launcher is restored from a verified interrupted upgrade without deleting its original copies", async () => {
    const f = await desktopFixture(stable)
    await installedAs(f.install, "0.4.6")
    const kept = await protectedFiles(f.home)
    await killAfterMoves(f)
    const cut = await f.invoke([], { KILL_AFTER: "3" })
    expect(cut.exitCode).not.toBe(0)
    expect(await readFile(path.join(f.fixture, "moves"), "utf8")).toBe("3\n")
    const saved = path.join(f.install, ".ycoding-backup.Old123")
    await copyFile(path.join(f.install, "ycoding"), saved)
    await rm(path.join(f.install, "ycoding"))
    const repaired = await f.invoke([])
    expect(repaired.exitCode, repaired.stderr).toBe(0)
    expect(await readFile(saved, "utf8")).toBe(prior)
    expect(await readFile(path.join(f.install, "ycoding"), "utf8")).toBe(nativeExecutable)
    expect(await readFile(path.join(f.install, "ycoding-runtime"), "utf8")).toBe(runtimeScript(stable))
    expect(await readFile(path.join(f.desktop, "Contents/Resources/backend/ycoding-runtime"), "utf8")).toBe(runtimeScript(stable))
    await kept()
  })

  test("a linked, malformed or unrelated staged receipt cannot turn a healthy installation into a repair", async () => {
    const f = await desktopFixture(stable)
    const installed = await f.invoke([])
    expect(installed.exitCode, installed.stderr).toBe(0)
    const receipt = path.join(f.install, ".ycoding-native-release")
    const record = await readFile(receipt, "utf8")
    await symlink(receipt, path.join(f.install, ".ycoding-native-receipt.Lnk123"))
    await writeFile(path.join(f.install, ".ycoding-native-receipt.Bad123"), `${record}extra`)
    await writeFile(path.join(f.install, ".ycoding-native-receipt.Other1"), `0.5.0 ${digest(prior)} ${digest(prior)}\n`)
    const before = (await readdir(f.install)).sort()
    const check = await f.invoke(["--check"], { YCODING_PROGRESS: "1" })
    expect(check.exitCode, check.stderr).toBe(0)
    expect(check.stdout).toBe("0.5.0 0.5.0\n")
    expect((await readdir(f.install)).sort()).toEqual(before)
    expect(await releaseRequests(f)).toEqual(stableAssets)
  })

  test.each(["HUP", "INT", "TERM"])("%s restores the original release and its backups before commit", async (signal) => {
    const f = await desktopFixture(stable)
    const seed = await desktopFixture("0.4.6")
    const first = await runInstaller({ ...seed, home: f.home }, {}, [], path.join(seed.fixture, "install.sh"))
    expect(first.exitCode, first.stderr).toBe(0)
    const kept = await protectedFiles(f.home)
    await writeExecutable(path.join(f.path.split(":")[0]!, "mv"), `#!/bin/sh
set -eu
/bin/mv "$@"
if [ "$3" = "$HOME/.ycoding/bin/.ycoding-native-release" ] && [ ! -e "$FIXTURE/signal" ]; then
  printf '%s' '${signal}' > "$FIXTURE/signal"
  kill -${signal} "$PPID"
fi
`)
    const result = await f.invoke([], { YCODING_PROGRESS: "1" })
    expect(await readFile(path.join(f.fixture, "signal"), "utf8")).toBe(signal)
    expect(result.exitCode, result.stderr).toBe(1)
    expect(result.stdout.split("\n").filter((line) => line === "YCODING_ROLLED_BACK")).toEqual(["YCODING_ROLLED_BACK"])
    expect(await readFile(path.join(f.install, ".ycoding-native-release"), "utf8")).toBe(`0.4.6 ${digest(nativeExecutable)} ${digest(runtimeScript("0.4.6"))}\n`)
    expect(await readFile(path.join(f.desktop, "Contents/Resources/backend/ycoding-runtime"), "utf8")).toBe(runtimeScript("0.4.6"))
    expect(await readFile(path.join(f.install, "ycoding-runtime"), "utf8")).toBe(runtimeScript("0.4.6"))
    await kept()
    const retry = await f.invoke([])
    expect(retry.exitCode, retry.stderr).toBe(0)
    expect(await readFile(path.join(f.install, "ycoding-runtime"), "utf8")).toBe(runtimeScript(stable))
    await kept()
  }, 60_000)

  test.each([["Darwin", "0.4.3-alpha.4", "0.4.8"], ["Linux", "0.4.3-alpha.3", "0.4.8"], ["Darwin", stable, updateFixture], ["Linux", stable, updateFixture]] as const)("on %s only an explicit unpinned selection returns to %s from private %s", async (system, version, newer) => {
    const f = system === "Linux" ? await linuxAlpha(version) : await desktopFixture(version)
    const install = path.join(f.home, ".ycoding/bin")
    await installedAs(install, newer)
    const script = system === "Linux" ? installer : path.join(f.fixture, "install.sh")
    const pinned = await runInstaller(f, { YCODING_EXPECTED_RUNTIME_SHA256: digest(runtimeScript(version)) }, ["--cli-only"], script)
    expect(pinned.exitCode).toBe(1)
    expect(pinned.stderr).toContain(`Refusing to downgrade verified ycoding ${newer} to ${version}`)
    expect(await releaseRequests(f)).toEqual([])
    expect(await Bun.file(path.join(install, "ycoding-runtime")).text()).toBe(prior)
    const result = await runInstaller(f, {}, [], script)
    expect(result.exitCode, result.stderr).toBe(0)
    expect(await Bun.file(path.join(install, ".ycoding-native-release")).text()).toBe(`${version} ${digest(nativeExecutable)} ${digest(runtimeScript(version))}\n`)
    expect(await Bun.file(path.join(install, "ycoding-runtime")).text()).toBe(runtimeScript(version))
    if (system === "Darwin") expect(await Bun.file(path.join(f.home, "Applications/YCoding Desktop.app/Contents/Resources/backend/ycoding-runtime")).text()).toBe(runtimeScript(version))
  })

  test("the versioned Linux alpha.3 installer resumes an interrupted alpha.2 upgrade without permitting a return", async () => {
    const version = "0.4.3-alpha.3"
    const f = await linuxAlpha(version)
    const install = path.join(f.home, ".ycoding/bin")
    await installedAs(install, "0.4.3-alpha.2")
    const store = path.join(f.home, ".ycoding/data/core.redb")
    await Bun.write(store, "retained data")
    await killAfterMoves(f)
    const cut = await runInstaller(f, { KILL_AFTER: "4" })
    expect(cut.exitCode).not.toBe(0)
    const moves = Bun.file(path.join(f.fixture, "moves"))
    expect(await moves.exists(), cut.stderr).toBe(true)
    expect(await moves.text()).toBe("4\n")
    const requests = await releaseRequests(f)
    expect(requests).toHaveLength(2)
    const refused = await runInstaller(f, { YCODING_VERSION: "0.4.3-alpha.2" })
    expect(refused.stderr).toContain(`ycoding ${version} cannot go back to 0.4.3-alpha.2`)
    expect(refused.exitCode).toBe(1)
    expect(await releaseRequests(f)).toEqual(requests)
    const retry = await runInstaller(f)
    expect(retry.exitCode, retry.stderr).toBe(0)
    expect(await releaseRequests(f)).toEqual([...requests, ...requests])
    expect(await Bun.file(path.join(install, ".ycoding-native-release")).text()).toBe(`${version} ${digest(nativeExecutable)} ${digest(runtimeScript(version))}\n`)
    expect(await Bun.file(path.join(install, "ycoding")).text()).toBe(nativeExecutable)
    expect(await Bun.file(path.join(install, "ycoding-runtime")).text()).toBe(runtimeScript(version))
    expect(await Bun.file(store).text()).toBe("retained data")
  })

  test("a failed alpha.4 Desktop replacement returns to the installed alpha.3 pair before commit", async () => {
    const prior = await desktopFixture("0.4.3-alpha.3")
    const first = await prior.run()
    expect(first.exitCode, first.stderr).toBe(0)
    const update = await desktopFixture("0.4.3-alpha.4")
    const receipt = Bun.file(path.join(prior.install, ".ycoding-native-release"))
    const original = await receipt.text()
    await failFirstMove(update, ".ycoding-native-release")
    const attempt = () => runInstaller({ ...update, home: prior.home }, {}, [], path.join(update.fixture, "install.sh"))
    const failed = await attempt()
    expect(failed.exitCode).toBe(1)
    expect(failed.stderr).toContain("Failed to install the native release receipt")
    expect(await receipt.text()).toBe(original)
    expect(await Bun.file(path.join(prior.desktop, "Contents/Resources/backend/ycoding-runtime")).text()).toBe(runtimeScript(prior.version))
    expect(await Bun.file(path.join(prior.install, "ycoding-runtime")).text()).toBe(runtimeScript(prior.version))
    const retry = await attempt()
    expect(retry.exitCode, retry.stderr).toBe(0)
    expect(await receipt.text()).toBe(`${update.version} ${digest(nativeExecutable)} ${digest(runtimeScript(update.version))}\n`)
    expect(await Bun.file(path.join(prior.desktop, "Contents/Resources/backend/ycoding-runtime")).text()).toBe(runtimeScript(update.version))
  })

  test.each([5, 6, 7, 8, 9, 10, 11, 12, 13])("an interrupted alpha update at move %d guards its store but can finish", async (move) => {
    const f = await desktopFixture("0.4.7")
    const first = await f.invoke([])
    expect(first.exitCode, first.stderr).toBe(0)
    await installedAs(f.install, "0.4.3-alpha.3")
    await killAfterMoves(f)
    const cut = await f.invoke([], { KILL_AFTER: String(move) })
    expect(cut.exitCode).not.toBe(0)
    const requests = await releaseRequests(f)
    const before = (await readdir(f.install)).sort()
    const denied = await f.invoke([], { YCODING_VERSION: "0.4.6" })
    expect(denied.stderr).toContain("ycoding 0.4.3-alpha.3 cannot go back to 0.4.6")
    expect(denied.exitCode).toBe(1)
    expect(await releaseRequests(f)).toEqual(requests)
    expect((await readdir(f.install)).sort()).toEqual(before)
    const retry = await f.invoke([])
    expect(retry.exitCode, retry.stderr).toBe(0)
    expect(await readFile(path.join(f.install, "ycoding-runtime"), "utf8")).toBe(runtimeScript("0.4.7"))
    expect(await Bun.file(path.join(f.desktop, "Contents/Info.plist")).exists()).toBe(true)
  }, 60_000)

  test.each(["0.4.2", "0.4.6"])("an interrupted alpha reinstall refuses %s despite a higher backup", async (target) => {
    const f = await desktopFixture(target)
    await mkdir(f.install, { recursive: true })
    const receipt = (version: string) => `${version} ${digest(prior)} ${digest(prior)}\n`
    const staged = path.join(f.install, ".ycoding-native-receipt.New123")
    await writeFile(staged, receipt("0.4.3-alpha.3"))
    await writeFile(path.join(f.install, ".ycoding-native-receipt-backup.Old123"), receipt("0.4.6"))
    await writeExecutable(path.join(f.install, "ycoding-runtime"), prior)
    const denied = await f.invoke([])
    expect(denied.exitCode, denied.stdout + denied.stderr).toBe(1)
    expect(denied.stderr).toContain(`ycoding 0.4.3-alpha.3 cannot go back to ${target}`)
    expect(await releaseRequests(f)).toEqual([])
    expect(await readFile(staged, "utf8")).toBe(receipt("0.4.3-alpha.3"))
    expect(await readFile(path.join(f.install, "ycoding-runtime"), "utf8")).toBe(prior)
  })

  test("legacy migration cannot hide the alpha owner of an interrupted install", async () => {
    const f = await setup({ version: "0.4.6" })
    await installedAs(path.join(f.home, ".local/bin"), "0.4.6")
    const install = path.join(f.home, ".ycoding/bin")
    await mkdir(install, { recursive: true })
    const alpha = `0.4.3-alpha.3 ${digest(prior)} ${digest(prior)}\n`
    await writeFile(path.join(install, ".ycoding-native-receipt-backup.Old123"), alpha)
    await writeFile(path.join(install, ".ycoding-native-receipt.New123"), `0.4.7 ${digest(nativeExecutable)} ${digest(runtimeExecutable)}\n`)
    const denied = await runInstaller(f)
    expect(denied.stderr).toContain("ycoding 0.4.3-alpha.3 cannot go back to 0.4.6")
    expect(await releaseRequests(f)).toEqual([])
    expect(await readFile(path.join(install, ".ycoding-native-receipt-backup.Old123"), "utf8")).toBe(alpha)
  })

  test("a committed 0.4.7 with an unrelated alpha backup can still roll back to 0.4.6", async () => {
    const f = await desktopFixture("0.4.6")
    await installedAs(f.install, "0.4.7")
    const backup = path.join(f.install, ".ycoding-native-receipt-backup.Old123")
    const receipt = `0.4.3-alpha.3 ${digest(prior)} ${digest(prior)}\n`
    await writeFile(backup, receipt)
    const result = await f.invoke(["--cli-only"])
    expect(result.exitCode, result.stderr).toBe(0)
    expect(await readFile(backup, "utf8")).toBe(receipt)
    expect(await readFile(path.join(f.install, "ycoding-runtime"), "utf8")).toBe(runtimeScript("0.4.6"))
  })

  test("an older release is refused when it is not named or the data cannot go back to it", async () => {
    const cases = [
      { installed: "0.4.7", selected: "0.4.6", named: false },
      { installed: "0.4.7", selected: "0.4.5", named: true },
      { installed: "0.4.7", selected: "0.4.3-alpha.4", named: true },
      { installed: "0.4.6", selected: "0.4.2", named: false },
    ]
    for (const item of cases) {
      const f = await desktopFixture(item.selected)
      await installedAs(f.install, item.installed)
      const result = await f.invoke(["--cli-only"], item.named ? {} : { YCODING_VERSION: "" })
      expect(result.exitCode, JSON.stringify(item)).not.toBe(0)
      expect(result.stderr, JSON.stringify(item)).toContain(item.installed)
      expect(await readFile(path.join(f.install, "ycoding"), "utf8")).toBe(prior)
    }
  }, 60_000)
})

describe("native release installer", () => {
  test("alpha.4 is opt-in, never the implicit stable version", async () => {
    const fixture = await setup()
    await writeFile(path.join(fixture.fixture, "releases"), JSON.stringify([
      { tag_name: "v0.4.3-alpha.4", draft: false, prerelease: true },
      { tag_name: "v0.4.2", draft: false, prerelease: false },
    ]))
    const result = await runInstaller(fixture, { YCODING_VERSION: "" }, ["--check"])
    expect(result.stdout, result.stderr).toBe("- 0.4.2\n")
    expect(await releaseRequests(fixture)).toEqual([releaseListURL])
  })

  test("selects and verifies 0.1.0 as the first native release", async () => {
    const f = await desktopFixture("0.1.0")
    const result = await runInstaller(f, { YCODING_VERSION: "" }, [], path.join(f.fixture, "install.sh"))
    expect(result.exitCode, result.stderr).toBe(0)
    expect(await readFile(path.join(f.fixture, "signatures"), "utf8")).toContain("app.ycoding.chrome-host")
    const check = await runInstaller(f, { YCODING_VERSION: "" }, ["--check"])
    expect(check.stdout).toBe("0.1.0 0.1.0\n")
  })

  test("0.14 installer installs an adjacent runtime, binds both digests, and removes the managed runtime on downgrade", async () => {
    const f = await splitInstallFixture()
    const install = path.join(f.home, ".ycoding/bin")
    const result = await f.run()
    expect(result.exitCode, result.stderr).toBe(0)
    expect(await readFile(path.join(install, "ycoding"), "utf8")).toBe(nativeExecutable)
    expect(await readFile(path.join(install, "ycoding-runtime"), "utf8")).toBe(runtimeExecutable)
    expect((await Bun.file(path.join(install, "ycoding-runtime")).stat()).mode & 0o777).toBe(0o755)
    expect(await readFile(path.join(install, ".ycoding-native-release"), "utf8")).toBe(splitReceipt)
    expect(await Bun.file(path.join(install, "ycoding-native")).exists()).toBe(false)
    expect(await readFile(path.join(f.fixture, "signatures"), "utf8")).toBe("app.ycoding.cli\napp.ycoding.runtime\napp.ycoding.interaction\n")

    await writeExecutable(path.join(install, "ycoding-runtime"), "#!/bin/sh\nexit 99\n")
    const mismatching = await f.run()
    expect(mismatching.exitCode).not.toBe(0)
    expect(mismatching.stderr).toContain("ycoding-runtime does not match a verified release receipt")
    expect(await readFile(path.join(install, ".ycoding-native-release"), "utf8")).toBe(splitReceipt)
    await writeExecutable(path.join(install, "ycoding-runtime"), runtimeExecutable)
    const downgrade = await nativeInstallFixture()
    const older = await runInstaller({ ...downgrade, home: f.home })
    expect(older.exitCode, older.stderr).toBe(0)
    expect(await Bun.file(path.join(install, "ycoding-runtime")).exists()).toBe(false)
    expect(await readFile(path.join(install, ".ycoding-native-release"), "utf8")).toBe(nativeReceipt)
  })

  macTest("0.15 installer installs the Chrome native host and registers its manifest for an existing browser", async () => {
    const f = await splitInstallFixture("valid", "0.15.0")
    const install = path.join(f.home, ".ycoding/bin")
    const chrome = path.join(f.home, "Library/Application Support/Google/Chrome")
    await mkdir(path.join(chrome, "Default"), { recursive: true })
    const result = await f.run()
    expect(result.exitCode, result.stderr).toBe(0)
    expect(await readFile(path.join(install, interactionChromeHostExecutable), "utf8")).toBe(chromeHostExecutable)
    expect((await Bun.file(path.join(install, interactionChromeHostExecutable)).stat()).mode & 0o777).toBe(0o755)
    expect(await readFile(path.join(f.fixture, "signatures"), "utf8")).toContain("app.ycoding.chrome-host")
    expect(JSON.parse(await readFile(path.join(chrome, "NativeMessagingHosts", `${interactionChromeHostManifest}.json`), "utf8"))).toEqual({
      name: interactionChromeHostManifest,
      description: interactionChromeHostManifestDescription,
      path: path.join(install, interactionChromeHostExecutable),
      type: "stdio",
      allowed_origins: interactionChromeHostOrigins,
    })
    expect(await Bun.file(path.join(f.home, "Library/Application Support/Chromium")).exists()).toBe(false)
  })

  test("0.15 installer rejects an archive without the Chrome native host", async () => {
    const f = await splitInstallFixture("missing host", "0.15.0")
    const result = await f.run()
    expect(result.exitCode).not.toBe(0)
    expect(result.stderr).toContain("missing required entries")
    expect(await readdir(f.home)).toEqual([".zshrc"])
  })

  test.each([
    ["missing", "missing required entries"], ["duplicate", "unsafe or duplicate"], ["linked", "invalid entry types"], ["unsafe", "unsafe or duplicate"],
    ["empty", "regular ycoding-runtime executable"], ["nonexecutable", "invalid ycoding-runtime executable mode"], ["writable", "invalid ycoding-runtime executable mode"],
    ["wrong signature", "ycoding-runtime signature verification failed"], ["wrong version", "ycoding-runtime version does not match"],
  ])("0.14 installer rejects %s runtime before touching the install directory", async (kind, error) => {
    const f = await splitInstallFixture(kind)
    const result = await f.run()
    expect(result.exitCode).not.toBe(0)
    expect(result.stderr).toContain(error)
    expect(await readdir(f.home)).toEqual([".zshrc"])
  })

  test("installs the Interaction helper with its login agent and refuses any other launch agent", async () => {
    const f = await desktopFixture("0.3.4", "login agent")
    const result = await f.run()
    expect(result.exitCode, result.stderr).toBe(0)
    expect(await readFile(path.join(f.home, ".ycoding/bin/YCoding Interaction.app/Contents/Library/LaunchAgents/app.ycoding.interaction.agent.plist"), "utf8")).toBe("login agent")
    const stray = await desktopFixture("0.3.4", "stray agent")
    const refused = await stray.run()
    expect(refused.exitCode).not.toBe(0)
    expect(refused.stderr).toContain("unexpected entries")
    expect(await readdir(stray.home)).toEqual([".zshrc"])
  })

  test("0.14 installer restores the prior TUI, runtime, receipt and payload when receipt replacement fails", async () => {
    const f = await splitInstallFixture()
    const install = path.join(f.home, ".ycoding/bin")
    const first = await f.run()
    expect(first.exitCode, first.stderr).toBe(0)
    const previous = "#!/bin/sh\nexit 21\n"
    const priorReceipt = `0.14.0 ${digest(previous)} ${digest(previous)}\n`
    await writeExecutable(path.join(install, "ycoding"), previous)
    await writeExecutable(path.join(install, "ycoding-runtime"), previous)
    await writeFile(path.join(install, ".ycoding-native-release"), priorReceipt)
    const extension = path.join(install, "ycoding-chrome-extension/manifest.json")
    const seal = path.join(install, "YCoding Interaction.app/Contents/_CodeSignature/CodeResources")
    await writeFile(extension, "prior extension")
    await writeFile(seal, "prior seal")
    await failFirstMove(f, ".ycoding-native-release")
    const rejected = await f.run()
    expect(rejected.exitCode).not.toBe(0)
    expect(rejected.stderr).toContain("Failed to install the native release receipt")
    expect(await readFile(path.join(install, "ycoding"), "utf8")).toBe(previous)
    expect(await readFile(path.join(install, "ycoding-runtime"), "utf8")).toBe(previous)
    expect(await readFile(path.join(install, ".ycoding-native-release"), "utf8")).toBe(priorReceipt)
    expect(await readFile(extension, "utf8")).toBe("prior extension")
    expect(await readFile(seal, "utf8")).toBe("prior seal")
    expect((await readdir(install)).sort()).toEqual([".ycoding-native-release", "YCoding Interaction.app", "ycoding", "ycoding-chrome-extension", "ycoding-runtime"])
  })

  test("Gate 4: rejects Rust 0.13.0 on Linux or Intel macOS before requesting release assets", async () => {
    for (const system of ["Linux", "Darwin"]) {
      const fixture = await setup({ system, machine: "x86_64", version: "0.13.0" })
      const result = await runInstaller(fixture, { YCODING_VERSION: "" })
      expect(result.exitCode).not.toBe(0)
      expect(result.stderr).toContain("Apple Silicon")
      expect(await releaseRequests(fixture)).toEqual([releaseListURL])
      expect(await Bun.file(path.join(fixture.home, ".ycoding/bin/ycoding")).exists()).toBe(false)
    }
  })

  test("installs the native archive member as ycoding and records its verified digest on a fresh home", async () => {
    const fixture = await nativeInstallFixture()
    const result = await runInstaller(fixture, { YCODING_VERSION: "" })
    expect(result.exitCode, result.stderr).toBe(0)
    const install = path.join(fixture.home, ".ycoding/bin")
    expect(await Bun.file(path.join(install, "ycoding")).text()).toBe(nativeExecutable)
    expect(await Bun.file(path.join(install, "ycoding-native")).exists()).toBe(false)
    expect(await Bun.file(path.join(install, ".ycoding-native-release")).text()).toBe(nativeReceipt)
    expect(await releaseRequests(fixture)).toEqual([
      releaseListURL,
      "https://github.com/Althenia/ycoding/releases/download/v0.13.1/ycoding-0.13.1-checksums.txt",
      "https://github.com/Althenia/ycoding/releases/download/v0.13.1/ycoding-0.13.1-linux-x64.tar.gz",
    ])
  })

  test("selects the newest stable Rust release despite GitHub Latest pointing to the Bun bridge", async () => {
    const fixture = await setup({ system: "Linux", machine: "x86_64", version: "0.13.10" })
    await writeFile(path.join(fixture.fixture, "releases"), JSON.stringify([
      { tag_name: "v0.99.0", draft: true, prerelease: false },
      { tag_name: "v0.14.0", draft: false, prerelease: true },
      { tag_name: "not-a-release", draft: false, prerelease: false },
      { tag_name: "v0.12.6", draft: false, prerelease: false },
      { tag_name: "v0.13.10", draft: false, prerelease: false, body: 'Text: {"tag_name":"v9.0.0"} \n \\' },
      { tag_name: "v0.13.9", draft: false, prerelease: false },
      { tag_name: "v0.9.99", draft: false, prerelease: false },
      { tag_name: "v0.12.101", draft: false, prerelease: false },
      { tag_name: "v0.14.0-rc.1", draft: false, prerelease: false },
    ], null, 2))
    const result = await runInstaller(fixture, { YCODING_VERSION: "" })
    expect(result.exitCode).not.toBe(0)
    expect(result.stderr).toContain("YCoding 0.13.10 is available only for Apple Silicon")
    expect(await releaseRequests(fixture)).toEqual([releaseListURL])
  })

  test("selects Rust 0.13.0 when there is no newer stable Rust release and checks the platform before the download", async () => {
    const fixture = await setup({ system: "Linux", machine: "x86_64", version: "0.13.0" })
    await writeFile(path.join(fixture.fixture, "releases"), JSON.stringify([
      { tag_name: "v0.12.6", draft: false, prerelease: false },
      { tag_name: "v0.13.0", draft: false, prerelease: false },
      { tag_name: "v0.13.1", draft: true, prerelease: false },
      { tag_name: "v0.14.0", draft: false, prerelease: true },
    ]))
    const result = await runInstaller(fixture, { YCODING_VERSION: "" })
    expect(result.exitCode).not.toBe(0)
    expect(result.stderr).toContain("YCoding 0.13.0 is available only for Apple Silicon")
    expect(await releaseRequests(fixture)).toEqual([releaseListURL])
  })

  test("never falls back to Bun when there is no stable Rust release", async () => {
    const fixture = await nativeInstallFixture()
    await writeFile(path.join(fixture.fixture, "releases"), JSON.stringify([
      { tag_name: "v0.12.99", draft: false, prerelease: false },
      { tag_name: "v0.13.1", draft: true, prerelease: false },
      { tag_name: "v0.14.0", draft: false, prerelease: true },
    ]))
    const result = await runInstaller(fixture, { YCODING_VERSION: "" })
    expect(result.exitCode).not.toBe(0)
    expect(result.stderr).toContain("no stable Rust release found")
    expect(await releaseRequests(fixture)).toEqual([releaseListURL])
    expect(await Bun.file(path.join(fixture.home, ".ycoding/bin/ycoding")).exists()).toBe(false)
  })

  test("rejects invalid, ambiguous, oversized or empty release lists before asset downloads", async () => {
    for (const body of [
      '{"tag_name":"v0.13.0","draft":false,"prerelease":false}',
      '[{"tag_name":"v0.13.0","draft":false,"prerelease":false},]',
      '[{"tag_name":"v0.13.0","draft":false,"draft":true,"prerelease":false}]',
      '[{"tag_name":"v0.13.0","draft":"false","prerelease":false}]',
      '[{"tag_name":"v0.13.0","draft":false,"prerelease":false}] trailing',
      '[{"tag_name":"v0.13.1","draft":false,"prerelease":false,"nested":[1,]}]',
      '[{"tag_name":"v0.13.1","draft":false,"prerelease":false},{"tag_name":"v0.13.1+duplicate","draft":false,"prerelease":false}]',
      " ".repeat(2 * 1024 * 1024 + 1),
      "[]",
    ]) {
      const fixture = await nativeInstallFixture()
      await writeFile(path.join(fixture.fixture, "releases"), body)
      const result = await runInstaller(fixture, { YCODING_VERSION: "" })
      expect(result.exitCode).not.toBe(0)
      expect(result.stderr).toMatch(/release list/i)
      expect(await releaseRequests(fixture)).toEqual([releaseListURL])
      expect(await Bun.file(path.join(fixture.home, ".ycoding/bin/ycoding")).exists()).toBe(false)
    }
  })

  test("refuses an unrecognized binary without executing it or requesting release assets", async () => {
    const fixture = await nativeInstallFixture()
    const install = path.join(fixture.home, ".ycoding/bin")
    const existing = '#!/bin/sh\ntouch "$FIXTURE/probed"\nprintf "ycoding v0.13.0\\n"\n'
    await mkdir(install, { recursive: true })
    await writeExecutable(path.join(install, "ycoding"), existing)
    const result = await runInstaller(fixture)
    expect(result.exitCode).not.toBe(0)
    expect(result.stderr).toContain("keep your existing installation")
    expect(result.stderr).toContain("--replace-bun")
    expect(await Bun.file(path.join(fixture.fixture, "probed")).exists()).toBe(false)
    expect(await releaseRequests(fixture)).toEqual([])
    expect(await Bun.file(path.join(install, "ycoding")).text()).toBe(existing)
    expect(await readdir(install)).toEqual(["ycoding"])
  })

  test("refuses a legacy SQLite store before archive requests even without an installed binary", async () => {
    const fixture = await nativeInstallFixture()
    const xdgData = path.join(fixture.home, "custom-data")
    const data = path.join(xdgData, "ycoding")
    await mkdir(data, { recursive: true })
    await writeFile(path.join(data, "ycoding.db"), "Bun store")
    const result = await runInstaller(fixture, { XDG_DATA_HOME: xdgData, YCODING_VERSION: "" })
    expect(result.exitCode).not.toBe(0)
    expect(result.stderr).toContain("keep your existing installation")
    expect(await releaseRequests(fixture)).toEqual([releaseListURL])
    expect(await Bun.file(path.join(data, "ycoding.db")).text()).toBe("Bun store")
    expect((await readdir(fixture.home)).sort()).toEqual([".zshrc", "custom-data"])
  })

  test("allows retained Bun data only when a native store is also present", async () => {
    const fixture = await nativeInstallFixture()
    const data = path.join(fixture.home, ".ycoding/data")
    await mkdir(data, { recursive: true })
    const entries = ["ycoding.db", "ycoding.db-wal", "ycoding.db-shm", "core.redb"]
    for (const name of entries) await writeFile(path.join(data, name), `${name} bytes`)
    const result = await runInstaller(fixture)
    expect(result.exitCode, result.stderr).toBe(0)
    for (const name of entries) expect(await Bun.file(path.join(data, name)).text()).toBe(`${name} bytes`)
  })

  test("recognizes a matching native receipt without running the existing executable", async () => {
    const fixture = await nativeInstallFixture()
    const install = path.join(fixture.home, ".ycoding/bin")
    const executable = '#!/bin/sh\ntouch "$FIXTURE/probed"\nexit 99\n'
    await mkdir(install, { recursive: true })
    await writeExecutable(path.join(install, "ycoding"), executable)
    const receipt = path.join(install, ".ycoding-native-release")
    await writeFile(receipt, nativeReceipt)
    const stale = await runInstaller(fixture)
    expect(stale.exitCode).not.toBe(0)
    expect(await releaseRequests(fixture)).toEqual([])
    const matching = `0.13.0 ${new Bun.CryptoHasher("sha256").update(executable).digest("hex")}\n`
    await writeFile(path.join(fixture.home, "linked-receipt"), matching)
    await rm(receipt)
    await symlink(path.join(fixture.home, "linked-receipt"), receipt)
    const linked = await runInstaller(fixture)
    expect(linked.exitCode).not.toBe(0)
    expect(await releaseRequests(fixture)).toEqual([])
    await rm(receipt)
    await writeFile(receipt, matching)
    const result = await runInstaller(fixture)
    expect(result.exitCode, result.stderr).toBe(0)
    expect(await Bun.file(path.join(fixture.fixture, "probed")).exists()).toBe(false)
    expect(await Bun.file(receipt).text()).toBe(nativeReceipt)
  })

  for (const source of ["flag", "environment"] as const) {
    test(`replaces a Bun executable only with the explicit ${source} and preserves all database files`, async () => {
      const fixture = await nativeInstallFixture()
      const install = path.join(fixture.home, ".ycoding/bin")
      const data = path.join(fixture.home, ".ycoding/data")
      const entries = ["ycoding.db", "ycoding.db-wal", "ycoding.db-shm", "ycoding.db-journal", "core.redb"]
      await mkdir(install, { recursive: true })
      await mkdir(data, { recursive: true })
      await writeExecutable(path.join(install, "ycoding"), "#!/bin/sh\nexit 99\n")
      for (const name of entries) await writeFile(path.join(data, name), `${name} bytes`)
      if (source === "flag") await rm(path.join(data, "core.redb"))
      const result = source === "flag" ? await runInstaller(fixture, {}, ["--replace-bun"]) : await runInstaller(fixture, { YCODING_REPLACE_BUN: "1" })
      expect(result.exitCode, result.stderr).toBe(0)
      expect(await Bun.file(path.join(install, "ycoding")).text()).toBe(nativeExecutable)
      expect(await Bun.file(path.join(install, ".ycoding-native-release")).text()).toBe(nativeReceipt)
      for (const name of entries.filter((name) => source !== "flag" || name !== "core.redb"))
        expect(await Bun.file(path.join(data, name)).text()).toBe(`${name} bytes`)
      if (source === "flag") expect(await Bun.file(path.join(data, "core.redb")).exists()).toBe(false)
    })
  }

  test("rejects an archive with the old Unix member or both names under the native version", async () => {
    for (const entries of [["ycoding"], ["ycoding-native", "ycoding"]]) {
      const fixture = await nativeInstallFixture(entries)
      const result = await runInstaller(fixture)
      expect(result.exitCode).not.toBe(0)
      expect(result.stderr).toContain("unexpected entries")
      expect(await Bun.file(path.join(fixture.home, ".ycoding/bin/ycoding")).exists()).toBe(false)
    }
  })

  test("rolls back executable and receipt together when a native install or a Bun pin fails", async () => {
    const fixture = await nativeInstallFixture()
    const install = path.join(fixture.home, ".ycoding/bin")
    const oldNative = "#!/bin/sh\nexit 20\n"
    const previousReceipt = `0.13.1 ${new Bun.CryptoHasher("sha256").update(oldNative).digest("hex")}\n`
    await mkdir(install, { recursive: true })
    await writeExecutable(path.join(install, "ycoding"), oldNative)
    const receipt = path.join(install, ".ycoding-native-release")
    await writeFile(receipt, previousReceipt)
    await failFirstMove(fixture, ".ycoding-native-release")
    const nativeFailure = await runInstaller(fixture)
    expect(nativeFailure.exitCode).not.toBe(0)
    expect(nativeFailure.stderr).toContain("Failed to install the native release receipt")
    expect(await Bun.file(path.join(install, "ycoding")).text()).toBe(oldNative)
    expect(await Bun.file(receipt).text()).toBe(previousReceipt)

    const old = { ...await setup({ system: "Linux", machine: "x86_64", version: "0.12.1" }), home: fixture.home }
    await writeInteractionLinuxArchive(old, ["ycoding"])
    await failFirstMove(old, "ycoding")
    const bunFailure = await runInstaller(old)
    expect(bunFailure.exitCode).not.toBe(0)
    expect(await Bun.file(path.join(install, "ycoding")).text()).toBe(oldNative)
    expect(await Bun.file(receipt).text()).toBe(previousReceipt)

    const bun = await runInstaller(old)
    expect(bun.exitCode, bun.stderr).toBe(0)
    expect(await Bun.file(path.join(install, "ycoding")).text()).toBe(`#!/bin/sh\necho ycoding ${fixtureVersion}\n`)
    expect(await Bun.file(receipt).exists()).toBe(false)
  })
})

describe("curl installer", () => {
  test("installs the verified release in ~/.ycoding/bin and adds zsh PATH once", async () => {
    const fixture = await setup()
    const first = await runInstaller(fixture)

    expect(first.exitCode).toBe(0)
    expect(await readFile(path.join(fixture.home, ".ycoding/bin/ycoding"), "utf8")).toBe(
      `#!/bin/sh\necho ycoding ${fixtureVersion}\n`,
    )
    expect((await Bun.file(path.join(fixture.home, ".ycoding/bin/ycoding")).stat()).mode & 0o111).not.toBe(0)
    expect(await readFile(path.join(fixture.home, ".ycoding/bin/ycoding-computer-helper"), "utf8")).toBe(
      "#!/bin/sh\nexit 0\n",
    )
    expect(
      (await Bun.file(path.join(fixture.home, ".ycoding/bin/ycoding-computer-helper")).stat()).mode & 0o111,
    ).not.toBe(0)
    expect(await readFile(path.join(fixture.home, ".zshrc"), "utf8")).toBe(
      '# existing profile\nexport PATH="$HOME/.ycoding/bin:$PATH"\n',
    )
    expect(first.stdout).toContain(`Installed ycoding ${fixtureVersion}`)
    expect(first.stdout).toContain("Restart your shell")

    const second = await runInstaller(fixture)
    expect(second.exitCode).toBe(0)
    expect((await readFile(path.join(fixture.home, ".zshrc"), "utf8")).match(/\.ycoding\/bin/g)?.length).toBe(1)
  })

  test("does not mutate a profile when ~/.ycoding/bin is already on PATH", async () => {
    const fixture = await setup()
    const result = await runInstaller(fixture, { PATH: `${path.join(fixture.home, ".ycoding/bin")}:${fixture.path}` })

    expect(result.exitCode).toBe(0)
    expect(await readFile(path.join(fixture.home, ".zshrc"), "utf8")).toBe("# existing profile\n")
  })

  test("recognizes an equivalent $HOME profile PATH entry", async () => {
    const equivalent = await setup()
    await writeFile(path.join(equivalent.home, ".zshrc"), 'export PATH="$PATH:$HOME/.ycoding/bin"\n')
    const equivalentResult = await runInstaller(equivalent)
    expect(equivalentResult.exitCode).toBe(0)
    expect(await readFile(path.join(equivalent.home, ".zshrc"), "utf8")).toBe('export PATH="$PATH:$HOME/.ycoding/bin"\n')
  })

  test("recognizes an equivalent absolute profile PATH entry", async () => {
    const absolute = await setup()
    await writeFile(path.join(absolute.home, ".zshrc"), `export PATH="${absolute.home}/.ycoding/bin:$PATH"\n`)
    const absoluteResult = await runInstaller(absolute)
    expect(absoluteResult.exitCode).toBe(0)
    expect(await readFile(path.join(absolute.home, ".zshrc"), "utf8")).toBe(
      `export PATH="${absolute.home}/.ycoding/bin:$PATH"\n`,
    )
  })

  test("does not confuse an unrelated .ycoding/bin mention with a PATH entry", async () => {
    const fixture = await setup()
    await writeFile(path.join(fixture.home, ".zshrc"), "alias local-bin='echo $HOME/.ycoding/bin'\n")
    const result = await runInstaller(fixture)

    expect(result.exitCode).toBe(0)
    expect(await readFile(path.join(fixture.home, ".zshrc"), "utf8")).toBe(
      "alias local-bin='echo $HOME/.ycoding/bin'\nexport PATH=\"$HOME/.ycoding/bin:$PATH\"\n",
    )
  })

  test("respects zsh ZDOTDIR", async () => {
    const zdotdir = await setup()
    const profiles = path.join(zdotdir.home, "zsh")
    await mkdir(profiles)
    const zdotdirResult = await runInstaller(zdotdir, { ZDOTDIR: profiles })
    expect(zdotdirResult.exitCode).toBe(0)
    expect(await readFile(path.join(profiles, ".zshrc"), "utf8")).toBe('export PATH="$HOME/.ycoding/bin:$PATH"\n')
    expect(await readFile(path.join(zdotdir.home, ".zshrc"), "utf8")).toBe("# existing profile\n")
  })

  test("prints a manual fallback for unsupported shells without creating a profile", async () => {
    const fixture = await setup()
    const result = await runInstaller(fixture, { SHELL: "/usr/local/bin/fish" })

    expect(result.exitCode).toBe(0)
    expect(result.stdout).toContain("Add $HOME/.ycoding/bin to PATH in your fish shell configuration")
    expect(await readFile(path.join(fixture.home, ".zshrc"), "utf8")).toBe("# existing profile\n")

    const unset = await setup()
    const unsetResult = await runInstaller(unset, { SHELL: "" })
    expect(unsetResult.exitCode).toBe(0)
    expect(unsetResult.stdout).toContain("Add $HOME/.ycoding/bin to PATH in your shell configuration")
  })

  test("keeps the installed binary when checksum verification fails and cleans temporary files", async () => {
    const fixture = await setup()
    await mkdir(path.join(fixture.home, ".ycoding/bin"), { recursive: true })
    await writeFile(path.join(fixture.home, ".ycoding/bin/ycoding"), "old binary\n")
    await writeFile(path.join(fixture.fixture, "checksums"), `${"0".repeat(64)}  ${fixture.asset}\n`)

    const result = await runInstaller(fixture)

    expect(result.exitCode).not.toBe(0)
    expect(result.stderr).toContain("Checksum verification failed")
    expect(await readFile(path.join(fixture.home, ".ycoding/bin/ycoding"), "utf8")).toBe("old binary\n")
    expect(await Array.fromAsync(new Bun.Glob("ycoding-install.*").scan(fixture.tmp))).toEqual([])
  })

  test("restores the installed macOS pair when the final executable replacement fails", async () => {
    const fixture = await setup()
    const install = path.join(fixture.home, ".ycoding/bin")
    await mkdir(install, { recursive: true })
    await writeFile(path.join(install, "ycoding"), "old ycoding\n")
    await writeFile(path.join(install, "ycoding-computer-helper"), "old helper\n")
    await writeExecutable(
      path.join(fixture.path.split(":")[0]!, "mv"),
      `#!/bin/sh
destination=
for argument do destination=$argument; done
if [ "$destination" = "$HOME/.ycoding/bin/ycoding" ] && [ ! -e "$FIXTURE/mv-failed" ]; then
  touch "$FIXTURE/mv-failed"
  exit 70
fi
exec /bin/mv "$@"
`,
    )

    const result = await runInstaller(fixture)

    expect(result.exitCode).not.toBe(0)
    expect(result.stderr).toContain("Failed to install ycoding")
    expect(await readFile(path.join(install, "ycoding"), "utf8")).toBe("old ycoding\n")
    expect(await readFile(path.join(install, "ycoding-computer-helper"), "utf8")).toBe("old helper\n")
    expect(await Array.fromAsync(new Bun.Glob(".ycoding*").scan(install))).toEqual([])
  })

  macTest("installs the signed app bundle alongside the executable pair from v0.7.1", async () => {
    const fixture = await setup({ version: "0.7.1" })
    await appArchive(fixture)
    const result = await runInstaller(fixture)
    expect(result.exitCode).toBe(0)
    expect(Bun.spawnSync(["/usr/bin/codesign", "--verify", "--deep", "--strict", path.join(fixture.home, ".ycoding/bin/ycoding-computer-helper.app")]).exitCode).toBe(0)
    expect(await readFile(path.join(fixture.home, ".ycoding/bin/ycoding-computer-helper.app/Contents/Resources/YCoding.icns"), "utf8")).toBe("fixture icon\n")
    expect(await readFile(path.join(fixture.home, ".ycoding/bin/ycoding-computer-helper.app/Contents/Info.plist"), "utf8")).toContain("<key>CFBundleDisplayName</key><string>YCoding Computer Use</string>")
    expect(await readFile(path.join(fixture.home, ".ycoding/bin/ycoding-computer-helper"), "utf8")).toBe("#!/bin/sh\nexit 0\n")
  })

  macTest("rejects a signed app without its icon before replacing the installed pair", async () => {
    const fixture = await setup({ version: "0.7.1" })
    await appArchive(fixture, false, false)
    const install = path.join(fixture.home, ".ycoding/bin")
    await mkdir(install, { recursive: true })
    await writeFile(path.join(install, "ycoding"), "old executable\n")
    await writeFile(path.join(install, "ycoding-computer-helper"), "old helper\n")
    const result = await runInstaller(fixture)
    expect(result.exitCode).not.toBe(0)
    expect(result.stderr).toContain("missing required entries")
    expect(result.stderr).toContain("YCoding.icns")
    expect(await readFile(path.join(install, "ycoding"), "utf8")).toBe("old executable\n")
    expect(await Bun.file(path.join(install, "ycoding-computer-helper.app")).exists()).toBe(false)
  })

  macTest("installs releases after v0.7.1 with only YCoding Computer Use.app and removes superseded helpers", async () => {
    const fixture = await setup({ version: "0.7.2" })
    await appArchive(fixture, false, true, true)
    const install = path.join(fixture.home, ".ycoding/bin")
    const legacy = path.join(install, "ycoding-computer-helper.app/Contents")
    await mkdir(legacy, { recursive: true })
    await writeFile(path.join(legacy, "Info.plist"), "old app\n")
    await writeFile(path.join(install, "ycoding-computer-helper"), "old helper\n")
    const result = await runInstaller(fixture)
    expect(result.exitCode, result.stderr).toBe(0)
    expect(Bun.spawnSync(["/usr/bin/codesign", "--verify", "--deep", "--strict", path.join(install, "YCoding Computer Use.app")]).exitCode).toBe(0)
    expect(await readFile(path.join(install, "YCoding Computer Use.app/Contents/Info.plist"), "utf8")).toContain("<key>CFBundleIdentifier</key><string>app.ycoding.computer-use</string>")
    expect(await Bun.file(path.join(install, "ycoding-computer-use")).exists()).toBe(false)
    expect(await Bun.file(path.join(install, "ycoding-computer-helper")).exists()).toBe(false)
    expect(await readFile(path.join(install, "ycoding-chrome-extension/manifest.json"), "utf8")).toBe("fixture manifest.json\n")
    expect(await Bun.file(path.join(legacy, "Info.plist")).exists()).toBe(false)
    expect(await Bun.file(path.join(install, ".ycoding-rollback-manifest")).exists()).toBe(true)
    const cleaned = await runInstaller(fixture, {}, ["--cleanup-rollback"])
    expect(cleaned.exitCode, cleaned.stderr).toBe(0)
    expect(await Array.fromAsync(new Bun.Glob(".ycoding*").scan({ cwd: install, dot: true, onlyFiles: false }))).toEqual([])
  })

  pinnedTest("installs a fresh 0.12.0 Interaction release after verifying its pinned signatures", async () => {
    const fixture = await setup({ version: "0.12.0" })
    await interactionArchive(fixture, pinnedSigner)
    const install = path.join(fixture.home, ".ycoding/bin")
    const result = await runInstaller(fixture)
    expect(result.exitCode, result.stderr).toBe(0)
    await expectInteractionInstall(fixture, install)
  })

  pinnedTest("moves a Computer Use installation to 0.12.0 and retires the Computer Use app", async () => {
    const fixture = await setup({ version: "0.12.0" })
    await interactionArchive(fixture, pinnedSigner)
    const install = path.join(fixture.home, ".ycoding/bin")
    await computerUseInstall(install)
    const result = await runInstaller(fixture)
    expect(result.exitCode, result.stderr).toBe(0)
    expect(await Bun.file(path.join(install, ".ycoding-rollback-manifest")).exists()).toBe(true)
    const cleaned = await runInstaller(fixture, {}, ["--cleanup-rollback"])
    expect(cleaned.exitCode, cleaned.stderr).toBe(0)
    await expectInteractionInstall(fixture, install)
  })

  pinnedTest("moves a higher-versioned v0.12.4 Interaction installation to 0.12.0", async () => {
    const fixture = await setup({ version: "0.12.0" })
    await interactionArchive(fixture, pinnedSigner)
    const install = path.join(fixture.home, ".ycoding/bin")
    await mkdir(path.join(install, "YCoding Interaction.app/Contents"), { recursive: true })
    await writeFile(path.join(install, "YCoding Interaction.app/Contents/Info.plist"), "v0.12.4 app\n")
    await mkdir(path.join(install, "ycoding-chrome-extension"))
    for (const file of ["manifest.json", "popup.css", "popup.html", "popup.js", "service-worker.js"]) await writeFile(path.join(install, "ycoding-chrome-extension", file), "v0.12.4\n")
    await writeExecutable(path.join(install, "ycoding"), "#!/bin/sh\necho ycoding v0.12.4\n")
    const result = await runInstaller(fixture)
    expect(result.exitCode, result.stderr).toBe(0)
    expect(await Bun.file(path.join(install, ".ycoding-rollback-manifest")).exists()).toBe(true)
    const cleaned = await runInstaller(fixture, {}, ["--cleanup-rollback"])
    expect(cleaned.exitCode, cleaned.stderr).toBe(0)
    await expectInteractionInstall(fixture, install)
  })

  macTest("keeps a Computer Use installation when the 0.12.0 executable lacks the pinned signature", async () => {
    const fixture = await setup({ version: "0.12.0" })
    await interactionArchive(fixture, "-")
    const install = path.join(fixture.home, ".ycoding/bin")
    await computerUseInstall(install)
    const result = await runInstaller(fixture)
    expect(result.exitCode).not.toBe(0)
    expect(result.stderr).toContain("YCoding executable signature verification failed")
    expect((await readdir(install)).sort()).toEqual(["YCoding Computer Use.app", "ycoding", "ycoding-chrome-extension"])
    expect(await readFile(path.join(install, "YCoding Computer Use.app/Contents/Info.plist"), "utf8")).toBe("old app\n")
    expect(await readFile(path.join(install, "ycoding-chrome-extension/protocol.js"), "utf8")).toBe("old protocol\n")
    expect(await readFile(path.join(install, "ycoding"), "utf8")).toBe("#!/bin/sh\necho ycoding v0.12.3\n")
  })

  test("installs the Chrome extension beside a Linux executable from releases after v0.7.1", async () => {
    const fixture = await setup({ system: "Linux", machine: "x86_64", version: "0.7.2" })
    await linuxExtensionArchive(fixture)
    const install = path.join(fixture.home, ".ycoding/bin")
    await mkdir(path.join(install, "ycoding-chrome-extension"), { recursive: true })
    await writeFile(path.join(install, "ycoding-chrome-extension/stale.js"), "old\n")
    const result = await runInstaller(fixture)
    expect(result.exitCode, result.stderr).toBe(0)
    expect(await readFile(path.join(install, "ycoding-chrome-extension/manifest.json"), "utf8")).toBe("fixture manifest.json\n")
    expect(await Bun.file(path.join(install, "ycoding-chrome-extension/stale.js")).exists()).toBe(false)
    expect(await Bun.file(path.join(install, ".ycoding-rollback-manifest")).exists()).toBe(true)
    const cleaned = await runInstaller(fixture, {}, ["--cleanup-rollback"])
    expect(cleaned.exitCode, cleaned.stderr).toBe(0)
    expect(await Array.fromAsync(new Bun.Glob(".ycoding*").scan({ cwd: install, dot: true, onlyFiles: false }))).toEqual([])
  })

  test.each(["0.7.14", "0.7.15"])("installs a v%s release that carries LICENSE and NOTICE without copying them into the install directory", async (version) => {
    const fixture = await setup({ system: "Linux", machine: "x86_64", version })
    await linuxExtensionArchive(fixture, ["LICENSE", "NOTICE"])
    const install = path.join(fixture.home, ".ycoding/bin")
    const result = await runInstaller(fixture)
    expect(result.exitCode, result.stderr).toBe(0)
    expect((await readdir(install)).sort()).toEqual(["ycoding", "ycoding-chrome-extension"])
  })

  test("installs a release archive without LICENSE and NOTICE", async () => {
    const fixture = await setup({ system: "Linux", machine: "x86_64", version: "0.7.16" })
    await linuxExtensionArchive(fixture)
    const install = path.join(fixture.home, ".ycoding/bin")
    const result = await runInstaller(fixture)
    expect(result.exitCode, result.stderr).toBe(0)
    expect((await readdir(install)).sort()).toEqual(["ycoding", "ycoding-chrome-extension"])
  })

  test("skips unknown archive files and directories without extracting or installing them", async () => {
    const fixture = await setup({ system: "Linux", machine: "x86_64", version: "0.7.2" })
    await linuxExtensionArchive(fixture, ["LICENSE"])
    await writeFile(path.join(fixture.fixture, "extra"), "extra\n")
    await mkdir(path.join(fixture.fixture, "nested/deep"), { recursive: true })
    await writeFile(path.join(fixture.fixture, "nested/deep/file"), "nested\n")
    await writeFile(path.join(fixture.fixture, "ycoding-chrome-extension/unlisted.js"), "unlisted\n")
    const tar = Bun.spawnSync(["tar", "-C", fixture.fixture, "-czf", path.join(fixture.fixture, fixture.asset), "ycoding", "ycoding-chrome-extension", "LICENSE", "extra", "nested"], { env: { ...process.env, COPYFILE_DISABLE: "1" } })
    expect(tar.exitCode).toBe(0)
    await writeChecksum(fixture.fixture, fixture.asset)
    const install = path.join(fixture.home, ".ycoding/bin")
    const result = await runInstaller(fixture)
    expect(result.exitCode, result.stderr).toBe(0)
    expect((await readdir(install)).sort()).toEqual(["ycoding", "ycoding-chrome-extension"])
    expect((await readdir(path.join(install, "ycoding-chrome-extension"))).sort()).toEqual(["icons", ...legacyExtensionFiles.filter((file) => !file.includes("/"))].sort())
  })

  test.each([
    ["symbolic link", "invalid entry types", tarEntry("link", { type: "2", link: "ycoding" })],
    ["hard link", "invalid entry types", tarEntry("link", { type: "1", link: "ycoding" })],
    ["named pipe", "invalid entry types", tarEntry("pipe", { type: "6" })],
    ["absolute path", "unsafe or duplicate entry names", tarEntry("/tmp/ycoding-escape", { content: "x\n" })],
    ["parent directory", "unsafe or duplicate entry names", tarEntry("../ycoding-escape", { content: "x\n" })],
    ["nested parent directory", "unsafe or duplicate entry names", tarEntry("nested/../ycoding-escape", { content: "x\n" })],
    ["current directory prefix", "unsafe or duplicate entry names", tarEntry("./extra", { content: "x\n" })],
    ["control character", "unsafe or duplicate entry names", tarEntry("bad\u0007name", { content: "x\n" })],
    ["backslash", "unsafe or duplicate entry names", tarEntry("nested\\extra", { content: "x\n" })],
    ["duplicate entry", "unsafe or duplicate entry names", tarEntry("ycoding", { content: "replacement\n" })],
  ])("rejects an unknown %s entry before installing anything", async (_, message, entry) => {
    const fixture = await setup({ system: "Linux", machine: "x86_64", version: "0.7.0" })
    await craftedArchive(fixture, [tarEntry("ycoding", { content: "new executable\n" }), entry])
    const result = await runInstaller(fixture)
    expect(result.exitCode).not.toBe(0)
    expect(result.stderr).toContain(message)
    expect(await Bun.file(path.join(fixture.home, ".ycoding/bin/ycoding")).exists()).toBe(false)
    expect(await Bun.file(path.join(fixture.home, ".ycoding/bin/ycoding-escape")).exists()).toBe(false)
  })

  test("rejects an archive with more entries than the limit before installing anything", async () => {
    const fixture = await setup({ system: "Linux", machine: "x86_64", version: "0.7.0" })
    await craftedArchive(fixture, [tarEntry("ycoding", { content: "new executable\n" }), ...Array.from({ length: 1025 }, (_, index) => tarEntry(`extra-${index}`, { content: "x" }))])
    const result = await runInstaller(fixture)
    expect(result.exitCode).not.toBe(0)
    expect(result.stderr).toContain("too many entries")
    expect(await Bun.file(path.join(fixture.home, ".ycoding/bin/ycoding")).exists()).toBe(false)
  })

  test("rejects an entry that declares more than the archive size limit before installing anything", async () => {
    const fixture = await setup({ system: "Linux", machine: "x86_64", version: "0.7.0" })
    await craftedArchive(fixture, [tarEntry("ycoding", { content: "new executable\n" }), tarEntry("extra", { size: 600 * 1024 * 1024 })])
    const result = await runInstaller(fixture)
    expect(result.exitCode).not.toBe(0)
    expect(await Bun.file(path.join(fixture.home, ".ycoding/bin/ycoding")).exists()).toBe(false)
  })

  test("restores the installed Chrome extension when final executable replacement fails", async () => {
    const fixture = await setup({ system: "Linux", machine: "x86_64", version: "0.7.2" })
    await linuxExtensionArchive(fixture)
    const install = path.join(fixture.home, ".ycoding/bin")
    await mkdir(path.join(install, "ycoding-chrome-extension"), { recursive: true })
    await writeFile(path.join(install, "ycoding-chrome-extension/manifest.json"), "old manifest\n")
    await writeFile(path.join(install, "ycoding"), "old executable\n")
    await writeExecutable(path.join(fixture.path.split(":")[0]!, "mv"), `#!/bin/sh\ndestination=\nfor argument do destination=$argument; done\nif [ "$destination" = "$HOME/.ycoding/bin/ycoding" ] && [ ! -e "$FIXTURE/mv-failed" ]; then touch "$FIXTURE/mv-failed"; exit 70; fi\nexec /bin/mv "$@"\n`)
    const result = await runInstaller(fixture)
    expect(result.exitCode).not.toBe(0)
    expect(await readFile(path.join(install, "ycoding-chrome-extension/manifest.json"), "utf8")).toBe("old manifest\n")
    expect(await readFile(path.join(install, "ycoding"), "utf8")).toBe("old executable\n")
    expect(await Array.fromAsync(new Bun.Glob(".ycoding*").scan({ cwd: install, dot: true, onlyFiles: false }))).toEqual([])
  })

  macTest("skips a bare computer-use executable in a later release", async () => {
    const fixture = await setup({ version: "0.7.2" })
    await appArchive(fixture, false, true, true)
    await copyFile(path.join(fixture.fixture, "ycoding-computer-helper"), path.join(fixture.fixture, "ycoding-computer-use"))
    const tar = Bun.spawnSync(["tar", "-C", fixture.fixture, "-czf", path.join(fixture.fixture, fixture.asset), "ycoding", "ycoding-computer-use", "ycoding-chrome-extension", "YCoding Computer Use.app"], { env: { ...process.env, COPYFILE_DISABLE: "1" } })
    expect(tar.exitCode).toBe(0)
    await writeChecksum(fixture.fixture, fixture.asset)
    const result = await runInstaller(fixture)
    expect(result.exitCode, result.stderr).toBe(0)
    expect((await readdir(path.join(fixture.home, ".ycoding/bin"))).sort()).toEqual(["YCoding Computer Use.app", "ycoding", "ycoding-chrome-extension"])
  })

  macTest("rejects v0.7.1 helper names in a later release", async () => {
    const fixture = await setup({ version: "0.7.2" })
    await appArchive(fixture)
    const result = await runInstaller(fixture)
    expect(result.exitCode).not.toBe(0)
    expect(result.stderr).toContain("missing required entries")
  })

  macTest.each(["0.7.14", "0.7.15"])("installs the published macOS %s layout with LICENSE and NOTICE and installs neither", async (version) => {
    const fixture = await setup({ version })
    await appArchive(fixture, false, true, true, ["LICENSE", "NOTICE"])
    const result = await runInstaller(fixture)
    expect(result.exitCode, result.stderr).toBe(0)
    expect((await readdir(path.join(fixture.home, ".ycoding/bin"))).sort()).toEqual(["YCoding Computer Use.app", "ycoding", "ycoding-chrome-extension"])
  })

  macTest("restores superseded helpers when a renamed release fails its final replacement", async () => {
    const fixture = await setup({ version: "0.7.2" })
    await appArchive(fixture, false, true, true)
    const install = path.join(fixture.home, ".ycoding/bin")
    const legacy = path.join(install, "ycoding-computer-helper.app/Contents")
    await mkdir(legacy, { recursive: true })
    await writeFile(path.join(legacy, "Info.plist"), "old app\n")
    await writeFile(path.join(install, "ycoding"), "old executable\n")
    await writeFile(path.join(install, "ycoding-computer-helper"), "old helper\n")
    await writeExecutable(path.join(fixture.path.split(":")[0]!, "mv"), `#!/bin/sh\ndestination=\nfor argument do destination=$argument; done\nif [ "$destination" = "$HOME/.ycoding/bin/ycoding" ] && [ ! -e "$FIXTURE/mv-failed" ]; then touch "$FIXTURE/mv-failed"; exit 70; fi\nexec /bin/mv "$@"\n`)
    const result = await runInstaller(fixture)
    expect(result.exitCode).not.toBe(0)
    expect(await readFile(path.join(legacy, "Info.plist"), "utf8")).toBe("old app\n")
    expect(await readFile(path.join(install, "ycoding-computer-helper"), "utf8")).toBe("old helper\n")
    expect(await Bun.file(path.join(install, "ycoding-computer-use")).exists()).toBe(false)
    expect(await Bun.file(path.join(install, "YCoding Computer Use.app/Contents/Info.plist")).exists()).toBe(false)
    expect(await readFile(path.join(install, "ycoding"), "utf8")).toBe("old executable\n")
    expect(await Array.fromAsync(new Bun.Glob(".ycoding*").scan({ cwd: install, dot: true, onlyFiles: false }))).toEqual([])
  })

  test("keeps the published pair format for a prerelease below v0.7.1", async () => {
    const fixture = await setup({ version: "0.7.1-beta.1" })
    const result = await runInstaller(fixture)
    expect(result.exitCode, result.stderr).toBe(0)
    expect(await Bun.file(path.join(fixture.home, ".ycoding/bin/ycoding-computer-helper.app/Contents/Info.plist")).exists()).toBe(false)
  })

  test("rejects missing app and app symlinks without modifying installed files", async () => {
    const fixture = await setup({ version: "0.7.1" })
    const install = path.join(fixture.home, ".ycoding/bin")
    await mkdir(install, { recursive: true })
    await writeFile(path.join(install, "ycoding"), "old executable\n")
    expect((await runInstaller(fixture)).stderr).toContain("missing required entries")
    await appArchive(fixture, true)
    const result = await runInstaller(fixture)
    expect(result.exitCode).not.toBe(0)
    expect(await readFile(path.join(install, "ycoding"), "utf8")).toBe("old executable\n")
    expect(await Bun.file(path.join(install, "ycoding-computer-helper.app/Contents/Info.plist")).exists()).toBe(false)
  })

  macTest("restores an existing app bundle when final executable replacement fails", async () => {
    const fixture = await setup({ version: "0.7.1" })
    await appArchive(fixture)
    const install = path.join(fixture.home, ".ycoding/bin")
    const oldApp = path.join(install, "ycoding-computer-helper.app/Contents")
    await mkdir(oldApp, { recursive: true })
    await writeFile(path.join(oldApp, "Info.plist"), "old app\n")
    await writeFile(path.join(install, "ycoding"), "old executable\n")
    await writeFile(path.join(install, "ycoding-computer-helper"), "old helper\n")
    await writeExecutable(path.join(fixture.path.split(":")[0]!, "mv"), `#!/bin/sh\ndestination=\nfor argument do destination=$argument; done\nif [ "$destination" = "$HOME/.ycoding/bin/ycoding" ] && [ ! -e "$FIXTURE/mv-failed" ]; then touch "$FIXTURE/mv-failed"; exit 70; fi\nexec /bin/mv "$@"\n`)
    const result = await runInstaller(fixture)
    expect(result.exitCode).not.toBe(0)
    expect(await readFile(path.join(oldApp, "Info.plist"), "utf8")).toBe("old app\n")
    expect(await readFile(path.join(install, "ycoding"), "utf8")).toBe("old executable\n")
    expect(await Array.fromAsync(new Bun.Glob(".ycoding*").scan(install))).toEqual([])
  })

  macTest("removes a newly added app bundle when final executable replacement fails", async () => {
    const fixture = await setup({ version: "0.7.1" })
    await appArchive(fixture)
    const install = path.join(fixture.home, ".ycoding/bin")
    await mkdir(install, { recursive: true })
    await writeFile(path.join(install, "ycoding"), "old executable\n")
    await writeFile(path.join(install, "ycoding-computer-helper"), "old helper\n")
    await writeExecutable(path.join(fixture.path.split(":")[0]!, "mv"), `#!/bin/sh\ndestination=\nfor argument do destination=$argument; done\nif [ "$destination" = "$HOME/.ycoding/bin/ycoding" ] && [ ! -e "$FIXTURE/mv-failed" ]; then touch "$FIXTURE/mv-failed"; exit 70; fi\nexec /bin/mv "$@"\n`)
    const result = await runInstaller(fixture)
    expect(result.exitCode).not.toBe(0)
    expect(await readFile(path.join(install, "ycoding"), "utf8")).toBe("old executable\n")
    expect(await readFile(path.join(install, "ycoding-computer-helper"), "utf8")).toBe("old helper\n")
    expect(await Bun.file(path.join(install, "ycoding-computer-helper.app/Contents/Info.plist")).exists()).toBe(false)
    expect(await Array.fromAsync(new Bun.Glob(".ycoding*").scan(install))).toEqual([])
  })

  test("retains an old helper backup with recovery guidance when rollback also fails", async () => {
    const fixture = await setup()
    const install = path.join(fixture.home, ".ycoding/bin")
    await mkdir(install, { recursive: true })
    await writeFile(path.join(install, "ycoding"), "old ycoding\n")
    await writeFile(path.join(install, "ycoding-computer-helper"), "old helper\n")
    await writeExecutable(
      path.join(fixture.path.split(":")[0]!, "mv"),
      `#!/bin/sh
source=
destination=
for argument do
  case "$argument" in
    -*) ;;
    *) source=$destination; destination=$argument ;;
  esac
done
if [ "$destination" = "$HOME/.ycoding/bin/ycoding" ] && [ ! -e "$FIXTURE/mv-failed" ]; then
  touch "$FIXTURE/mv-failed"
  exit 70
fi
case "$source:$destination" in
  */.ycoding-computer-helper-backup.*:"$HOME/.ycoding/bin/ycoding-computer-helper") exit 71 ;;
esac
exec /bin/mv "$@"
`,
    )

    const result = await runInstaller(fixture)

    expect(result.exitCode).not.toBe(0)
    expect(await readFile(path.join(install, "ycoding"), "utf8")).toBe("old ycoding\n")
    expect(await Bun.file(path.join(install, "ycoding-computer-helper")).exists()).toBe(false)
    const backups = await Array.fromAsync(new Bun.Glob(".ycoding-computer-helper-backup.*").scan(install))
    expect(backups).toHaveLength(1)
    expect(await readFile(path.join(install, backups[0]!), "utf8")).toBe("old helper\n")
    expect(result.stderr).toContain(`Computer helper backup retained at ${path.join(install, backups[0]!)}`)
    expect(result.stderr).toContain(`Move that backup to ${path.join(install, "ycoding-computer-helper")}`)
  })

  test("rejects a macOS archive without the direct computer helper", async () => {
    const fixture = await setup()
    const tar = Bun.spawnSync([
      "tar",
      "-C",
      fixture.fixture,
      "-czf",
      path.join(fixture.fixture, fixture.asset),
      "ycoding",
    ])
    expect(tar.exitCode).toBe(0)
    await writeChecksum(fixture.fixture, fixture.asset)

    const result = await runInstaller(fixture)

    expect(result.exitCode).not.toBe(0)
    expect(result.stderr).toContain("missing required entries: ycoding-computer-helper")
    expect(await Bun.file(path.join(fixture.home, ".ycoding/bin/ycoding")).exists()).toBe(false)
    expect(await Bun.file(path.join(fixture.home, ".ycoding/bin/ycoding-computer-helper")).exists()).toBe(false)
  })

  test("installs a Linux archive without a macOS helper", async () => {
    const fixture = await setup({ system: "Linux", machine: "x86_64" })
    const result = await runInstaller(fixture)

    expect(result.exitCode, result.stderr).toBe(0)
    expect(await Bun.file(path.join(fixture.home, ".ycoding/bin/ycoding")).exists()).toBe(true)
    expect(await Bun.file(path.join(fixture.home, ".ycoding/bin/ycoding-computer-helper")).exists()).toBe(false)
  })

  test("rejects invalid versions and unsupported platforms before downloading", async () => {
    const invalid = await setup()
    const invalidResult = await runInstaller(invalid, { YCODING_VERSION: "../../bad" })
    expect(invalidResult.exitCode).not.toBe(0)
    expect(invalidResult.stderr).toContain("Invalid YCoding version")
    expect(await Bun.file(path.join(invalid.fixture, "curl-called")).exists()).toBe(false)

    const unsupported = await setup({ system: "Linux", machine: "aarch64" })
    const unsupportedResult = await runInstaller(unsupported)
    expect(unsupportedResult.exitCode).not.toBe(0)
    expect(unsupportedResult.stderr).toContain("Unsupported platform: linux-arm64")
    expect(await Bun.file(path.join(unsupported.fixture, "curl-called")).exists()).toBe(false)
  })

  test("rejects the removed --office flag instead of installing a desktop app", async () => {
    const fixture = await setup()
    const result = await runInstaller(fixture, {}, ["--office"])

    expect(result.exitCode).not.toBe(0)
    expect(result.stderr).toContain("Unknown argument: --office")
    expect(await Bun.file(path.join(fixture.fixture, "curl-called")).exists()).toBe(false)
    expect(await Bun.file(path.join(fixture.home, ".ycoding/bin/ycoding")).exists()).toBe(false)
  })

  test("migrates only verified legacy installations after a successful install", async () => {
    for (const outcome of ["success", "checksum", "unverified"] as const) {
      const f = await splitInstallFixture()
      const legacy = path.join(f.home, ".local/bin")
      const install = path.join(f.home, ".ycoding/bin")
      await mkdir(legacy, { recursive: true })
      await writeExecutable(path.join(legacy, "ycoding"), nativeExecutable)
      await writeExecutable(path.join(legacy, "ycoding-runtime"), runtimeExecutable)
      await writeFile(path.join(legacy, ".ycoding-native-release"), outcome === "unverified" ? "invalid\n" : splitReceipt)
      await writeFile(path.join(legacy, "unrelated"), "keep\n")
      for (const file of ["ycoding-chrome-host", "ycoding-computer-helper"]) await writeFile(path.join(legacy, file), "old\n")
      for (const dir of ["ycoding-computer-helper.app", "YCoding Computer Use.app", "YCoding Interaction.app", "ycoding-chrome-extension"]) await mkdir(path.join(legacy, dir))
      const before = (await readdir(legacy)).sort()
      const check = await runInstaller(f, { YCODING_VERSION: "0.14.0" }, ["--check"])
      expect(check.exitCode, check.stderr).toBe(0)
      expect(check.stdout).toBe(outcome === "unverified" ? "- 0.14.0\n" : "0.14.0 0.14.0\n")
      if (outcome === "checksum") await writeFile(path.join(f.fixture, "checksums"), `${"0".repeat(64)}  ${f.asset}\n`)
      const result = await f.run()
      if (outcome === "checksum") {
        expect(result.exitCode).not.toBe(0)
        expect((await readdir(legacy)).sort()).toEqual(before)
        expect(await readFile(path.join(legacy, "ycoding"), "utf8")).toBe(nativeExecutable)
      } else {
        expect(result.exitCode, result.stderr).toBe(0)
        expect(await Bun.file(path.join(install, "ycoding")).exists()).toBe(true)
        expect((await readdir(legacy)).sort()).toEqual(outcome === "success" ? ["unrelated"] : before)
      }
      expect(await readFile(path.join(legacy, "unrelated"), "utf8")).toBe("keep\n")
    }
  })

  macTest("a failing legacy cleanup is a warning: the install commits, registers the Chrome host and exits 0", async () => {
    const f = await splitInstallFixture("valid", "0.15.0")
    const legacy = path.join(f.home, ".local/bin")
    const chrome = path.join(f.home, "Library/Application Support/Google/Chrome")
    await mkdir(path.join(chrome, "Default"), { recursive: true })
    await mkdir(legacy, { recursive: true })
    await writeExecutable(path.join(legacy, "ycoding"), nativeExecutable)
    await writeExecutable(path.join(legacy, "ycoding-runtime"), runtimeExecutable)
    await writeFile(path.join(legacy, ".ycoding-native-release"), splitReceipt)
    await chmod(legacy, 0o555)
    try {
      const result = await f.run()
      expect(result.exitCode, result.stderr).toBe(0)
      expect(result.stderr).toContain("failed to remove legacy artifact")
      expect(result.stdout).not.toContain("was removed")
      expect(await Bun.file(path.join(f.home, ".ycoding/bin/ycoding")).exists()).toBe(true)
      expect(await Bun.file(path.join(chrome, "NativeMessagingHosts", `${interactionChromeHostManifest}.json`)).exists()).toBe(true)
    } finally {
      await chmod(legacy, 0o755)
    }
  })

  test("removes a verified duplicate legacy installation when the new directory is already verified", async () => {
    const f = await splitInstallFixture()
    const legacy = path.join(f.home, ".local/bin")
    expect((await f.run()).exitCode).toBe(0)
    await mkdir(legacy, { recursive: true })
    await writeExecutable(path.join(legacy, "ycoding"), nativeExecutable)
    await writeExecutable(path.join(legacy, "ycoding-runtime"), runtimeExecutable)
    await writeFile(path.join(legacy, ".ycoding-native-release"), splitReceipt)
    await writeFile(path.join(legacy, "unrelated"), "keep\n")
    const result = await f.run()
    expect(result.exitCode, result.stderr).toBe(0)
    expect(await readdir(legacy)).toEqual(["unrelated"])
    expect(await Bun.file(path.join(f.home, ".ycoding/bin/ycoding")).exists()).toBe(true)
    expect(result.stdout).toContain(`The previous ${legacy}/ycoding was removed`)
    expect(result.stdout).toContain("hash -r")
  })

  test("warns when an unremoved legacy executable shadows the installed one on PATH", async () => {
    const f = await splitInstallFixture()
    const legacy = path.join(f.home, ".local/bin")
    const install = path.join(f.home, ".ycoding/bin")
    await mkdir(legacy, { recursive: true })
    await symlink("/bin/sh", path.join(legacy, "ycoding"))
    const result = await runInstaller(f, { PATH: `${legacy}:${install}:${f.path}` }, [], path.join(f.fixture, "install.sh"))
    expect(result.exitCode, result.stderr).toBe(0)
    expect(result.stderr).toContain(`${legacy}/ycoding shadows ${install}/ycoding on PATH`)
    expect((await lstat(path.join(legacy, "ycoding"))).isSymbolicLink()).toBe(true)
  })

  macTest("a downgrade below the Chrome host layout removes the manifest that points at the installed host", async () => {
    const chromeHost = await splitInstallFixture("valid", "0.15.0")
    const chrome = path.join(chromeHost.home, "Library/Application Support/Google/Chrome")
    const manifest = path.join(chrome, "NativeMessagingHosts", `${interactionChromeHostManifest}.json`)
    await mkdir(path.join(chrome, "Default"), { recursive: true })
    expect((await chromeHost.run()).exitCode).toBe(0)
    expect(await Bun.file(manifest).exists()).toBe(true)
    const older = await splitInstallFixture("valid", "0.14.0")
    const result = await runInstaller({ ...older, home: chromeHost.home }, { YCODING_VERSION: "0.14.0" }, [], path.join(older.fixture, "install.sh"))
    expect(result.exitCode, result.stderr).toBe(0)
    expect(await Bun.file(manifest).exists()).toBe(false)
  })

  test("--check prints the verified installed version and the selected release without downloading or installing", async () => {
    const fresh = await nativeInstallFixture()
    const none = await runInstaller(fresh, { YCODING_VERSION: "" }, ["--check"])
    expect(none.exitCode, none.stderr).toBe(0)
    expect(none.stdout).toBe("- 0.13.1\n")
    expect(await releaseRequests(fresh)).toEqual([releaseListURL])
    expect(await readdir(fresh.home)).toEqual([".zshrc"])

    const f = await splitInstallFixture()
    const install = path.join(f.home, ".ycoding/bin")
    expect((await f.run()).exitCode).toBe(0)
    const listing = (await readdir(install)).sort()
    await writeFile(path.join(f.fixture, "requests"), "")
    const pinned = await runInstaller(f, { YCODING_VERSION: "0.13.1" }, ["--check"])
    expect(pinned.exitCode, pinned.stderr).toBe(0)
    expect(pinned.stdout).toBe("0.14.0 0.13.1\n")
    expect(await Bun.file(path.join(f.fixture, "requests")).text()).toBe("")
    expect((await readdir(install)).sort()).toEqual(listing)
    expect(await readFile(path.join(install, ".ycoding-native-release"), "utf8")).toBe(splitReceipt)

    await writeExecutable(path.join(install, "ycoding"), "#!/bin/sh\nexit 0\n")
    const tampered = await runInstaller(f, { YCODING_VERSION: "0.14.0" }, ["--check"])
    expect(tampered.exitCode, tampered.stderr).toBe(0)
    expect(tampered.stdout).toBe("- 0.14.0\n")
  })

  test("rejects an unsupported argument instead of installing less than asked", async () => {
    const fixture = await setup()
    const result = await runInstaller(fixture, {}, ["--ofice"])

    expect(result.exitCode).not.toBe(0)
    expect(result.stderr).toContain("Unknown argument: --ofice")
    expect(await Bun.file(path.join(fixture.fixture, "curl-called")).exists()).toBe(false)
  })

  test("--defer-rollback-cleanup keeps manifest-owned rollback backups until --cleanup-rollback verifies the active install", async () => {
    const first = await splitInstallFixture("valid", "0.14.0")
    expect((await first.run()).exitCode, "initial install").toBe(0)
    const install = path.join(first.home, ".ycoding/bin")
    const userBackup = path.join(install, "ycoding.user-backup")
    await writeFile(userBackup, "user-owned-backup\n")

    const next = await splitInstallFixture("valid", "0.15.0")
    const upgraded = await runInstaller(
      { ...next, home: first.home },
      { YCODING_VERSION: "0.15.0" },
      ["--cli-only", "--defer-rollback-cleanup"],
      path.join(next.fixture, "install.sh"),
    )
    expect(upgraded.exitCode, upgraded.stderr).toBe(0)

    const manifestPath = path.join(install, ".ycoding-rollback-manifest")
    expect(await Bun.file(manifestPath).exists()).toBe(true)
    const manifest = await readFile(manifestPath, "utf8")
    expect(manifest).toContain("schema=1")
    expect(manifest).toContain("owner=ycoding-installer")
    expect(manifest).toContain("state=committed")
    expect(manifest).toContain("target_version=0.15.0")

    const entries = manifest
      .split("\n")
      .filter((line) => line.startsWith("entry="))
      .map((line) => line.slice("entry=".length))
    expect(entries.length).toBeGreaterThanOrEqual(3)
    for (const entry of entries) {
      expect(await lstat(entry).then(() => true, () => false), `retained rollback ${entry}`).toBe(true)
    }

    // Cleanup removes ONLY manifest-owned rollback entries and clears manifest, preserving user backups.
    const cleanup = await runInstaller(
      { ...next, home: first.home },
      { YCODING_CLEANUP_REPORT: "1" },
      ["--cleanup-rollback"],
      path.join(next.fixture, "install.sh"),
    )
    expect(cleanup.exitCode, cleanup.stderr).toBe(0)
    expect(cleanup.stdout).toContain("reclaimed_bytes=")
    for (const entry of entries) {
      expect(await lstat(entry).then(() => true, () => false), `cleaned rollback ${entry}`).toBe(false)
    }
    expect(await Bun.file(manifestPath).exists()).toBe(false)
    expect(await readFile(userBackup, "utf8")).toBe("user-owned-backup\n")

    // Idempotent repeat cleanup succeeds cleanly with nothing left.
    const repeat = await runInstaller(
      { ...next, home: first.home },
      {},
      ["--cleanup-rollback"],
      path.join(next.fixture, "install.sh"),
    )
    expect(repeat.exitCode, repeat.stderr).toBe(0)
  })

  test("--cleanup-rollback refuses removal on version mismatch, symlinks, non-owned paths, and retries after permission denial", async () => {
    const first = await splitInstallFixture("valid", "0.14.0")
    expect((await first.run()).exitCode).toBe(0)
    const install = path.join(first.home, ".ycoding/bin")
    const userBackup = path.join(install, "ycoding.user-backup")
    await writeFile(userBackup, "keep-user-file\n")

    const next = await splitInstallFixture("valid", "0.15.0")
    const upgraded = await runInstaller(
      { ...next, home: first.home },
      { YCODING_VERSION: "0.15.0" },
      ["--cli-only", "--defer-rollback-cleanup"],
      path.join(next.fixture, "install.sh"),
    )
    expect(upgraded.exitCode, upgraded.stderr).toBe(0)

    const manifestPath = path.join(install, ".ycoding-rollback-manifest")
    const originalManifest = await readFile(manifestPath, "utf8")
    const entries = originalManifest
      .split("\n")
      .filter((line) => line.startsWith("entry="))
      .map((line) => line.slice("entry=".length))
    expect(entries.length).toBeGreaterThanOrEqual(2)

    // 1) Refuses if active installation no longer matches manifest target_version (e.g. rolled back or tampered).
    const activeReceipt = await readFile(path.join(install, ".ycoding-native-release"), "utf8")
    await writeFile(path.join(install, ".ycoding-native-release"), activeReceipt.replace("0.15.0", "0.14.0"))
    const mismatch = await runInstaller(
      { ...next, home: first.home },
      {},
      ["--cleanup-rollback"],
      path.join(next.fixture, "install.sh"),
    )
    expect(mismatch.exitCode).not.toBe(0)
    for (const entry of entries) {
      expect(await lstat(entry).then(() => true, () => false)).toBe(true)
    }
    await writeFile(path.join(install, ".ycoding-native-release"), activeReceipt)

    // 2) Refuses a non-allowlisted user file injected into manifest, and refuses symlinked backup entries.
    const linked = path.join(install, ".ycoding-backup.symlinktest")
    await symlink(userBackup, linked)
    await writeFile(manifestPath, `${originalManifest}entry=${userBackup}\nentry=${linked}\n`)

    // 3) Permission denial on install_dir leaves manifest intact so retry after chmod succeeds.
    await chmod(install, 0o555)
    try {
      const denied = await runInstaller(
        { ...next, home: first.home },
        {},
        ["--cleanup-rollback"],
        path.join(next.fixture, "install.sh"),
      )
      expect(denied.exitCode).not.toBe(0)
      expect(await Bun.file(manifestPath).exists()).toBe(true)
      for (const entry of entries) {
        expect(await lstat(entry).then(() => true, () => false)).toBe(true)
      }
    } finally {
      await chmod(install, 0o755)
    }

    const retried = await runInstaller(
      { ...next, home: first.home },
      {},
      ["--cleanup-rollback"],
      path.join(next.fixture, "install.sh"),
    )
    expect(retried.exitCode, retried.stderr).toBe(0)
    for (const entry of entries) {
      expect(await lstat(entry).then(() => true, () => false)).toBe(false)
    }
    expect(await readFile(userBackup, "utf8")).toBe("keep-user-file\n")
    expect((await lstat(linked)).isSymbolicLink()).toBe(true)
  })

  test("--cleanup-rollback retains same-name replaced backup files and directories and rejects tampered glob or empty-digest manifests", async () => {
    const first = await splitInstallFixture("valid", "0.14.0")
    expect((await first.run()).exitCode).toBe(0)
    const install = path.join(first.home, ".ycoding/bin")
    const userBackup = path.join(install, "ycoding.user-backup")
    await writeFile(userBackup, "user-owned-backup\n")

    const next = await splitInstallFixture("valid", "0.15.0")
    const upgraded = await runInstaller(
      { ...next, home: first.home },
      { YCODING_VERSION: "0.15.0" },
      ["--cli-only", "--defer-rollback-cleanup"],
      path.join(next.fixture, "install.sh"),
    )
    expect(upgraded.exitCode, upgraded.stderr).toBe(0)

    const manifestPath = path.join(install, ".ycoding-rollback-manifest")
    const manifest = await readFile(manifestPath, "utf8")
    const entries = manifest
      .split("\n")
      .filter((line) => line.startsWith("entry="))
      .map((line) => line.slice("entry=".length))
    const replacedFile = entries.find((entry) => path.basename(entry).startsWith(".ycoding-backup."))!
    const replacedDir = entries.find((entry) => path.basename(entry).startsWith(".ycoding-chrome-extension-backup."))!
    const genuineEntries = entries.filter((entry) => entry !== replacedFile && entry !== replacedDir)
    expect(replacedFile).toBeTruthy()
    expect(replacedDir).toBeTruthy()
    expect(genuineEntries.length).toBeGreaterThanOrEqual(1)

    // Replace one rollback file and one rollback directory with new user-owned content at the exact same paths.
    await rm(replacedFile)
    await writeFile(replacedFile, "user-replaced-same-name-file\n")
    await rm(replacedDir, { recursive: true })
    await mkdir(replacedDir)
    await writeFile(path.join(replacedDir, "user-note.txt"), "user-replaced-same-name-dir\n")

    // Empty target_cli_sha256 in a tampered manifest must fail closed instead of bypassing receipt verification.
    const emptyDigestManifest = manifest.replace(/^target_cli_sha256=.*/m, "target_cli_sha256=")
    await writeFile(manifestPath, emptyDigestManifest)
    const emptyDigest = await runInstaller(
      { ...next, home: first.home },
      {},
      ["--cleanup-rollback"],
      path.join(next.fixture, "install.sh"),
    )
    expect(emptyDigest.exitCode).not.toBe(0)
    for (const entry of genuineEntries) {
      expect(await lstat(entry).then(() => true, () => false)).toBe(true)
    }

    // Glob wildcard injected into manifest must never expand to delete sibling backups.
    const siblingWildcard = path.join(install, ".ycoding-backup.userkeep")
    await writeFile(siblingWildcard, "must-never-expand\n")
    await writeFile(manifestPath, `${manifest}entry=${path.join(install, ".ycoding-backup.*")}\n`)

    const cleanup = await runInstaller(
      { ...next, home: first.home },
      { YCODING_CLEANUP_REPORT: "1" },
      ["--cleanup-rollback"],
      path.join(next.fixture, "install.sh"),
    )
    expect(cleanup.exitCode, cleanup.stderr).toBe(0)
    expect(cleanup.stdout).toContain("skipped_untrusted=")
    for (const entry of genuineEntries) {
      expect(await lstat(entry).then(() => true, () => false), `genuine entry ${entry}`).toBe(false)
    }
    expect(await readFile(replacedFile, "utf8")).toBe("user-replaced-same-name-file\n")
    expect(await readFile(path.join(replacedDir, "user-note.txt"), "utf8")).toBe("user-replaced-same-name-dir\n")
    expect(await readFile(siblingWildcard, "utf8")).toBe("must-never-expand\n")
    expect(await readFile(userBackup, "utf8")).toBe("user-owned-backup\n")
  })

  test("deferred Desktop rollback survives post-commit TERM and requires verified Desktop identity before cleanup", async () => {
    const first = await desktopFixture("0.1.2")
    expect((await first.run()).exitCode, "initial desktop install").toBe(0)
    const next = await desktopFixture("0.1.3")
    await mkdir(path.join(first.home, "Library/Application Support/Google/Chrome"), { recursive: true })
    await writeExecutable(
      path.join(next.path.split(":")[0]!, "mv"),
      `#!/bin/sh
set -eu
/bin/mv "$@"
case "$3" in
  */com.ycoding.extension.json) kill -TERM "$PPID" ;;
esac
`,
    )
    const upgraded = await runInstaller(
      { ...next, home: first.home },
      { YCODING_VERSION: "0.1.3" },
      ["--defer-rollback-cleanup"],
      path.join(next.fixture, "install.sh"),
    )
    expect(upgraded.exitCode, upgraded.stderr).toBe(0)

    const manifestPath = path.join(first.install, ".ycoding-rollback-manifest")
    const manifest = await readFile(manifestPath, "utf8")
    const desktopRollback = manifest
      .split("\n")
      .filter((line) => line.startsWith("entry="))
      .map((line) => line.slice("entry=".length))
      .find((entry) => entry.includes("/.ycoding-desktop."))!
    expect(desktopRollback).toBeTruthy()
    expect(await lstat(path.join(desktopRollback, "previous")).then(() => true, () => false)).toBe(true)

    // Tampering Desktop version must block --cleanup-rollback and preserve the Desktop rollback bundle.
    const desktopPlist = path.join(first.desktop, "Contents/Info.plist")
    const originalPlist = await readFile(desktopPlist, "utf8")
    await writeFile(desktopPlist, originalPlist.replace("0.1.3", "0.1.2"))
    const mismatchedDesktop = await runInstaller(
      { ...next, home: first.home },
      {},
      ["--cleanup-rollback"],
      path.join(next.fixture, "install.sh"),
    )
    expect(mismatchedDesktop.exitCode).not.toBe(0)
    expect(await lstat(path.join(desktopRollback, "previous")).then(() => true, () => false)).toBe(true)
    await writeFile(desktopPlist, originalPlist)

    const cleaned = await runInstaller(
      { ...next, home: first.home },
      {},
      ["--cleanup-rollback"],
      path.join(next.fixture, "install.sh"),
    )
    expect(cleaned.exitCode, cleaned.stderr).toBe(0)
    expect(await lstat(desktopRollback).then(() => true, () => false)).toBe(false)
    expect(await Bun.file(manifestPath).exists()).toBe(false)
  })

  test("default install defers rollback cleanup until --cleanup-rollback and carries prior CLI rollbacks across sequential upgrades", async () => {
    const first = await splitInstallFixture("valid", "0.14.0")
    expect((await first.run()).exitCode, "initial install").toBe(0)
    const install = path.join(first.home, ".ycoding/bin")
    const userBackup = path.join(install, "ycoding.user-backup")
    await writeFile(userBackup, "user-backup-preserved\n")

    const second = await splitInstallFixture("valid", "0.15.0")
    const upgradedOnce = await runInstaller(
      { ...second, home: first.home },
      { YCODING_VERSION: "0.15.0" },
      ["--cli-only"],
      path.join(second.fixture, "install.sh"),
    )
    expect(upgradedOnce.exitCode, upgradedOnce.stderr).toBe(0)

    const manifestPath = path.join(install, ".ycoding-rollback-manifest")
    expect(await Bun.file(manifestPath).exists()).toBe(true)
    const firstManifest = await readFile(manifestPath, "utf8")
    const firstEntries = firstManifest
      .split("\n")
      .filter((line) => line.startsWith("entry="))
      .map((line) => line.slice("entry=".length))
    expect(firstEntries.length).toBeGreaterThanOrEqual(3)
    for (const entry of firstEntries) {
      expect(await lstat(entry).then(() => true, () => false), `first deferred rollback ${entry}`).toBe(true)
    }

    const third = await splitInstallFixture("valid", "0.16.0")
    const upgradedTwice = await runInstaller(
      { ...third, home: first.home },
      { YCODING_VERSION: "0.16.0" },
      ["--cli-only"],
      path.join(third.fixture, "install.sh"),
    )
    expect(upgradedTwice.exitCode, upgradedTwice.stderr).toBe(0)
    const secondManifest = await readFile(manifestPath, "utf8")
    const secondEntries = secondManifest
      .split("\n")
      .filter((line) => line.startsWith("entry="))
      .map((line) => line.slice("entry=".length))
    for (const entry of firstEntries) {
      expect(secondEntries).toContain(entry)
    }

    const cleaned = await runInstaller(
      { ...third, home: first.home },
      {},
      ["--cleanup-rollback"],
      path.join(third.fixture, "install.sh"),
    )
    expect(cleaned.exitCode, cleaned.stderr).toBe(0)
    for (const entry of secondEntries) {
      expect(await lstat(entry).then(() => true, () => false), `cleaned rollback ${entry}`).toBe(false)
    }
    expect(await Bun.file(manifestPath).exists()).toBe(false)
    expect(await readFile(userBackup, "utf8")).toBe("user-backup-preserved\n")
  })

  test("concurrent --cleanup-rollback invocations serialize cleanly, recover stale locks, and refuse symlinked locks", async () => {
    const first = await splitInstallFixture("valid", "0.14.0")
    expect((await first.run()).exitCode).toBe(0)
    const install = path.join(first.home, ".ycoding/bin")
    const userBackup = path.join(install, "ycoding.user-backup")
    await writeFile(userBackup, "keep-across-overlap\n")

    const next = await splitInstallFixture("valid", "0.15.0")
    const upgraded = await runInstaller(
      { ...next, home: first.home },
      { YCODING_VERSION: "0.15.0" },
      ["--cli-only"],
      path.join(next.fixture, "install.sh"),
    )
    expect(upgraded.exitCode, upgraded.stderr).toBe(0)
    const manifestPath = path.join(install, ".ycoding-rollback-manifest")
    const entries = (await readFile(manifestPath, "utf8"))
      .split("\n")
      .filter((line) => line.startsWith("entry="))
      .map((line) => line.slice("entry=".length))
    expect(entries.length).toBeGreaterThanOrEqual(3)

    const lockPath = path.join(install, ".ycoding-rollback-lock")
    const userDir = path.join(first.home, "user-lock-target")
    await mkdir(userDir)
    await writeFile(path.join(userDir, "important"), "do-not-delete\n")
    await symlink(userDir, lockPath)
    const symlinkRejected = await runInstaller(
      { ...next, home: first.home },
      {},
      ["--cleanup-rollback"],
      path.join(next.fixture, "install.sh"),
    )
    expect(symlinkRejected.exitCode).not.toBe(0)
    expect((await lstat(lockPath)).isSymbolicLink()).toBe(true)
    expect(await readFile(path.join(userDir, "important"), "utf8")).toBe("do-not-delete\n")
    await rm(lockPath)

    // Plant a stale lock holding a dead PID; concurrent overlapping cleanups must reclaim and succeed.
    await mkdir(lockPath)
    await writeFile(path.join(lockPath, "pid"), "999999\n")

    const scriptContent = await readFile(path.join(next.fixture, "install.sh"), "utf8")
    const runStrict = async () => {
      const proc = Bun.spawn(["/bin/sh", "-c", scriptContent, "install.sh", "--cleanup-rollback"], {
        env: { HOME: first.home, PATH: "/usr/bin:/bin:/usr/sbin:/sbin" },
        stdout: "pipe",
        stderr: "pipe",
      })
      const [stdout, stderr, exitCode] = await Promise.all([
        new Response(proc.stdout).text(),
        new Response(proc.stderr).text(),
        proc.exited,
      ])
      return { stdout, stderr, exitCode }
    }

    const results = await Promise.all([runStrict(), runStrict(), runStrict(), runStrict()])
    for (const result of results) {
      expect(result.exitCode, result.stderr).toBe(0)
    }
    for (const entry of entries) {
      expect(await lstat(entry).then(() => true, () => false), `cleaned entry ${entry}`).toBe(false)
    }
    expect(await Bun.file(manifestPath).exists()).toBe(false)
    expect(await lstat(lockPath).then(() => true, () => false)).toBe(false)
    expect(await readFile(userBackup, "utf8")).toBe("keep-across-overlap\n")
  })
})

async function setup(platform: { system?: string; machine?: string; version?: string; libc?: string; cpu?: string } = {}) {
  const system = platform.system ?? "Darwin"
  const machine = platform.machine ?? "arm64"
  const version = platform.version ?? fixtureVersion
  const root = await mkdtemp(path.join(os.tmpdir(), "ycoding-installer-test-"))
  temporary.push(root)
  const home = path.join(root, "home")
  const fixture = path.join(root, "fixture")
  const bin = path.join(root, "bin")
  const tmp = path.join(root, "tmp")
  await Promise.all([mkdir(home), mkdir(fixture), mkdir(bin), mkdir(tmp)])
  await writeFile(path.join(home, ".zshrc"), "# existing profile\n")
  await writeFile(path.join(fixture, "ycoding"), `#!/bin/sh\necho ycoding ${fixtureVersion}\n`)
  await writeFile(path.join(fixture, "ycoding-computer-helper"), "#!/bin/sh\nexit 0\n")
  await chmod(path.join(fixture, "ycoding"), 0o755)
  await chmod(path.join(fixture, "ycoding-computer-helper"), 0o755)
  const target = `${system === "Darwin" ? "darwin" : "linux"}-${["arm64", "aarch64"].includes(machine) ? "arm64" : "x64"}`
  const asset = `ycoding-${version}-${target}.tar.gz`
  const archive = path.join(fixture, asset)
  const entries = system === "Darwin" ? ["ycoding", "ycoding-computer-helper"] : ["ycoding"]
  const tar = Bun.spawnSync(["tar", "-C", fixture, "-czf", archive, ...entries])
  expect(tar.exitCode).toBe(0)
  await writeChecksum(fixture, asset)
  await writeFile(path.join(fixture, "releases"), JSON.stringify([{ tag_name: `v${version}`, draft: false, prerelease: false }]))
  await writeExecutable(
    path.join(bin, "uname"),
    `#!/bin/sh\ncase "$1" in\n  -s) printf '%s\\n' '${system}' ;;\n  -m) printf '%s\\n' '${machine}' ;;\n  *) exit 1 ;;\nesac\n`,
  )
  const flags = platform.cpu ?? "fpu sse2 avx avx2"
  await writeExecutable(
    path.join(bin, "cat"),
    `#!/bin/sh\n[ "$1" = /proc/cpuinfo ] && { printf '%s\\n' '${flags === "translated" ? "Features : fp asimd" : `processor : 0\nflags : ${flags}`}'; exit 0; }\nexec /bin/cat "$@"\n`,
  )
  const libc = platform.libc ?? "glibc 2.39"
  await writeExecutable(
    path.join(bin, "getconf"),
    libc === "musl"
      ? `#!/bin/sh\nprintf 'getconf: GNU_LIBC_VERSION: unknown variable\\n' >&2\nexit 1\n`
      : `#!/bin/sh\n[ "$1" = GNU_LIBC_VERSION ] || exit 1\nprintf '%s\\n' '${libc}'\n`,
  )
  await writeExecutable(
    path.join(bin, "curl"),
    `#!/bin/sh
set -eu
touch "$FIXTURE/curl-called"
output=
url=
proto=false
proto_redir=false
while [ "$#" -gt 0 ]; do
  case "$1" in
    -o) output=$2; shift 2 ;;
    -w) shift 2 ;;
    --proto) [ "$2" = '=https' ] || exit 43; proto=true; shift 2 ;;
    --proto-redir) [ "$2" = '=https' ] || exit 44; proto_redir=true; shift 2 ;;
    --max-filesize) shift 2 ;;
    -*) shift ;;
    *) url=$1; shift ;;
  esac
done
[ "$proto" = true ] && [ "$proto_redir" = true ] || exit 45
printf '%s\n' "$url" >> "$FIXTURE/requests"
case "$url" in
  'https://api.github.com/repos/Althenia/ycoding/releases?per_page=20')
    cp "$FIXTURE/releases" "$output"
    printf 200 ;;
  https://github.com/Althenia/ycoding/releases/latest)
    printf '%s' 'https://github.com/Althenia/ycoding/releases/tag/v0.12.1' ;;
  https://github.com/Althenia/ycoding/releases/download/v${version}/ycoding-${version}-checksums.txt)
    cp "$FIXTURE/checksums" "$output" ;;
  https://github.com/Althenia/ycoding/releases/download/v${version}/${asset})
    cp "$FIXTURE/${asset}" "$output" ;;
  https://github.com/Althenia/ycoding/releases/download/v${version}/YCoding-Desktop-v${version}-darwin-arm64.zip)
    cp "$FIXTURE/YCoding-Desktop-v${version}-darwin-arm64.zip" "$output" ;;
  *)
    printf 'unexpected URL: %s\\n' "$url" >&2
    exit 42 ;;
esac
`,
  )
  return { home, fixture, tmp, asset, version, path: `${bin}:/usr/bin:/bin` }
}

async function runInstaller(
  fixture: Awaited<ReturnType<typeof setup>>,
  environment: Record<string, string> = {},
  args: string[] = [],
  script = installer,
) {
  const command = args.includes("--cli-only") ? ["/bin/sh", "-c", await readFile(script, "utf8"), "install.sh"] : ["/bin/sh", script]
  const child = Bun.spawn([...command, ...args], {
    env: {
      HOME: fixture.home,
      SHELL: "/bin/zsh",
      PATH: fixture.path,
      TMPDIR: fixture.tmp,
      FIXTURE: fixture.fixture,
      YCODING_VERSION: fixture.version,
      ...environment,
    },
    stdout: "pipe",
    stderr: "pipe",
  })
  const [exitCode, stdout, stderr] = await Promise.all([
    child.exited,
    new Response(child.stdout).text(),
    new Response(child.stderr).text(),
  ])
  return { exitCode, stdout, stderr }
}

async function writeExecutable(file: string, content: string) {
  await writeFile(file, content)
  await chmod(file, 0o755)
}

const nativeExecutable = "#!/bin/sh\nexit 13\n"
const nativeReceipt = `0.13.1 ${new Bun.CryptoHasher("sha256").update(nativeExecutable).digest("hex")}\n`
const runtimeScript = (version: string) => `#!/bin/sh
[ "$#" -eq 1 ] && [ "$1" = --version ] || exit 14
printf 'ycoding-runtime %s\\n' "\${YCODING_VERSION:-${version}}"
# synthetic runtime signature
`
const runtimeExecutable = runtimeScript("0.14.0")
const digest = (value: string) => new Bun.CryptoHasher("sha256").update(value).digest("hex")
const splitReceipt = `0.14.0 ${digest(nativeExecutable)} ${digest(runtimeExecutable)}\n`
const chromeHostExecutable = "#!/bin/sh\nexit 17\n"

async function splitInstallFixture(kind = "valid", version = "0.14.0", runtimeBytes = runtimeScript(version)) {
  const f = await setup({ version })
  const app = "YCoding Interaction.app"
  const contents = path.join(f.fixture, app, "Contents")
  await Bun.write(path.join(contents, "Info.plist"), "<key>CFBundleIdentifier</key><string>app.ycoding.interaction</string><key>CFBundleDisplayName</key><string>YCoding Interaction</string><key>CFBundleIconFile</key><string>YCoding.icns</string>")
  await Bun.write(path.join(contents, "MacOS/ycoding-interaction"), "synthetic helper")
  await chmod(path.join(contents, "MacOS/ycoding-interaction"), 0o755)
  await Bun.write(path.join(contents, "Resources/YCoding.icns"), "synthetic icon")
  await Bun.write(path.join(contents, "_CodeSignature/CodeResources"), "synthetic seal")
  if (kind === "login agent" || kind === "stray agent") await Bun.write(path.join(contents, "Library/LaunchAgents/app.ycoding.interaction.agent.plist"), "login agent")
  if (kind === "stray agent") await Bun.write(path.join(contents, "Library/LaunchAgents/other.plist"), "unexpected")
  for (const file of interactionExtensionFiles) await Bun.write(path.join(f.fixture, "ycoding-chrome-extension", file), "synthetic extension")
  await writeExecutable(path.join(f.fixture, "ycoding-native"), nativeExecutable)
  const runtime = path.join(f.fixture, "ycoding-runtime")
  if (kind === "linked") await symlink("ycoding-native", runtime)
  else await writeExecutable(runtime, kind === "empty" ? "" : kind === "wrong signature" ? nativeExecutable : kind === "wrong version" ? runtimeScript("0.1.0") : runtimeBytes)
  if (kind === "nonexecutable") await chmod(runtime, 0o644)
  if (kind === "writable") await chmod(runtime, 0o777)
  const host = path.join(f.fixture, interactionChromeHostExecutable)
  if (kind !== "missing host") await writeExecutable(host, chromeHostExecutable)
  const entries = kind === "missing" ? [] : kind === "duplicate" ? ["ycoding-runtime", "ycoding-runtime"] : kind === "unsafe" ? ["./ycoding-runtime"]
    : kind === "missing host" ? ["ycoding-runtime"] : ["ycoding-runtime", ...(usesChromeHostLayout(version) ? [interactionChromeHostExecutable] : [])]
  expect(Bun.spawnSync(["tar", "-czf", f.asset, "ycoding-native", ...entries, app, "ycoding-chrome-extension"], { cwd: f.fixture, env: { COPYFILE_DISABLE: "1", PATH: f.path } }).exitCode).toBe(0)
  await writeChecksum(f.fixture, f.asset)
  const script = path.join(f.fixture, "install.sh")
  await writeFile(script, (await readFile(installer, "utf8")).replaceAll("/usr/bin/codesign", "fixture-codesign"))
  await writeExecutable(path.join(f.path.split(":")[0]!, "fixture-codesign"), `#!/bin/sh
set -eu
case "$1 $2" in '--verify --strict'|'--verify --deep') ;; *) exit 21 ;; esac
if [ "$2" = --deep ]; then shift; fi
[ "$2" = --strict ] && [ "$3" = -R ]
case "\${5##*/}" in
  ycoding-native|ycoding) id=app.ycoding.cli ;;
  ycoding-runtime) id=app.ycoding.runtime; [ "$(tail -n 1 "$5")" = '# synthetic runtime signature' ] ;;
  ycoding-chrome-host) id=app.ycoding.chrome-host; [ "$(cat "$5")" = "$(cat "$FIXTURE/ycoding-chrome-host")" ] ;;
  'YCoding Interaction.app') id=app.ycoding.interaction ;;
  'YCoding Desktop.app') id=app.ycoding.desktop; [ "$(cat "$5/Contents/_CodeSignature/CodeResources")" = 'desktop seal' ] ;;
  *) exit 22 ;;
esac
[ "$4" = "=identifier \\"$id\\" and certificate leaf = H\\"${pinnedSigner}\\"" ]
printf '%s\\n' "$id" >> "$FIXTURE/signatures"
`)
  return { ...f, run: () => runInstaller(f, { YCODING_VERSION: version }, [], script) }
}

async function desktopFixture(version = "0.1.2", fault = "", runtimeBytes = runtimeScript(version)) {
  const f = await splitInstallFixture(fault.endsWith(" agent") ? fault : "valid", version, runtimeBytes)
  const script = path.join(f.fixture, "install.sh")
  if (process.platform !== "darwin") {
    await writeFile(script, (await readFile(script, "utf8")).replaceAll("/usr/bin/plutil", "fixture-plutil"))
    await writeExecutable(path.join(f.path.split(":")[0]!, "fixture-plutil"), `#!/usr/bin/python3
import json, plistlib, sys
assert sys.argv[1] == '-extract' and sys.argv[3] == 'raw' and sys.argv[-3:-1] == ['-o', '-']
with open(sys.argv[-1], 'rb') as file:
    value = plistlib.load(file) if file.name.endswith('.plist') else json.load(file)
for key in sys.argv[2].split('.'):
    value = value[int(key)] if isinstance(value, list) else value[key]
if sys.argv[4] == '-expect':
    assert isinstance(value, {'array': list, 'string': str}[sys.argv[5]])
print(len(value) if isinstance(value, list) else value)
`)
  }
  const name = "YCoding Desktop.app"
  const contents = path.join(f.fixture, name, "Contents")
  const core = version.split(/[+-]/)[0]!
  const plist = `<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>app.ycoding.desktop</string>
<key>CFBundleExecutable</key><string>ycoding-desktop</string>
<key>CFBundleIconFile</key><string>AppIcon.icns</string>
<key>CFBundleShortVersionString</key><string>${core}</string>
<key>CFBundleVersion</key><string>${core}</string>
<key>YCodingReleaseVersion</key><string>${fault === "wrong version" ? "0.1.1" : version}</string>
</dict></plist>`
  await Bun.write(path.join(contents, "Info.plist"), plist)
  const launcher = path.join(contents, "MacOS/ycoding-desktop")
  await Bun.write(launcher, "desktop launcher")
  if (fault !== "bad mode") await chmod(launcher, 0o755)
  const runtime = runtimeBytes + (fault === "other runtime" ? "# synthetic runtime signature\n" : "")
  const backend = path.join(contents, "Resources/backend/ycoding-runtime")
  await Bun.write(backend, runtime)
  await chmod(backend, 0o755)
  const hash = fault === "wrong manifest" ? "0".repeat(64) : digest(runtime)
  await Bun.write(path.join(contents, "Resources/backend-manifest.json"), JSON.stringify({ version, files: { "backend/ycoding-runtime": hash } }))
  const icon = path.join(contents, "Resources/AppIcon.icns")
  if (fault === "link") await symlink("../Info.plist", icon)
  if (fault !== "link" && fault !== "missing") await Bun.write(icon, "icon")
  if (fault === "extra") await Bun.write(path.join(contents, "Resources/extra"), "unexpected")
  if (fault === "speech library" || fault === "stray framework") await Bun.write(path.join(contents, "Frameworks/libycoding_speech.dylib"), "speech library")
  if (fault === "stray framework") await Bun.write(path.join(contents, "Frameworks/libother.dylib"), "unexpected")
  if (fault === "empty speech library") await Bun.write(path.join(contents, "Frameworks/libycoding_speech.dylib"), "")
  await Bun.write(path.join(contents, "_CodeSignature/CodeResources"), fault === "wrong signature" ? "unsigned" : "desktop seal")
  const zip = `YCoding-Desktop-v${version}-darwin-arm64.zip`
  expect(Bun.spawnSync(["zip", "-qry", zip, name], { cwd: f.fixture }).exitCode).toBe(0)
  const checksum = async (file: string) => new Bun.CryptoHasher("sha256").update(await Bun.file(path.join(f.fixture, file)).bytes()).digest("hex")
  const cliDigest = await checksum(f.asset)
  const zipDigest = await checksum(zip)
  const line = `${fault === "bad checksum" ? "0".repeat(64) : zipDigest}  ${zip}\n`
  await writeFile(path.join(f.fixture, "checksums"), `${cliDigest}  ${f.asset}\n${line.repeat(fault === "missing checksum" ? 0 : fault === "duplicate checksum" ? 2 : 1)}`)
  const pins = { YCODING_EXPECTED_CLI_SHA256: cliDigest, YCODING_EXPECTED_RUNTIME_SHA256: digest(runtimeBytes) }
  const invoke = (args: string[], env: Record<string, string> = {}) => runInstaller(f, env, args, script)
  return { ...f, pins, invoke, zip, install: path.join(f.home, ".ycoding/bin"), desktop: path.join(f.home, "Applications", name) }
}

async function nativeInstallFixture(entries = ["ycoding-native"], version = "0.13.1") {
  const fixture = await setup({ system: "Linux", machine: "x86_64", version })
  await writeExecutable(path.join(fixture.fixture, "ycoding-native"), nativeExecutable)
  await writeInteractionLinuxArchive(fixture, entries)
  return fixture
}

async function writeInteractionLinuxArchive(fixture: Awaited<ReturnType<typeof setup>>, entries: string[]) {
  const extension = "ycoding-chrome-extension"
  await mkdir(path.join(fixture.fixture, extension, "icons"), { recursive: true })
  for (const file of interactionExtensionFiles) await writeFile(path.join(fixture.fixture, extension, file), "fixture\n")
  const tar = Bun.spawnSync(["tar", "-C", fixture.fixture, "-czf", path.join(fixture.fixture, fixture.asset), ...entries, extension], { env: { ...process.env, COPYFILE_DISABLE: "1" } })
  expect(tar.exitCode).toBe(0)
  await writeChecksum(fixture.fixture, fixture.asset)
}

async function releaseRequests(fixture: Awaited<ReturnType<typeof setup>>) {
  const file = Bun.file(path.join(fixture.fixture, "requests"))
  return (await file.exists()) ? (await file.text()).trimEnd().split("\n") : []
}

async function failFirstMove(fixture: Awaited<ReturnType<typeof setup>>, name: string) {
  await writeExecutable(path.join(fixture.path.split(":")[0]!, "mv"), `#!/bin/sh
destination=
for argument do destination=$argument; done
if [ "$destination" = "$HOME/${path.normalize(`.ycoding/bin/${name}`)}" ] && [ ! -e "$FIXTURE/mv-failed" ]; then
  touch "$FIXTURE/mv-failed"; exit 70
fi
exec /bin/mv "$@"
`)
}

async function writeChecksum(fixture: string, asset: string) {
  const digest = new Bun.CryptoHasher("sha256")
    .update(await Bun.file(path.join(fixture, asset)).arrayBuffer())
    .digest("hex")
  await writeFile(path.join(fixture, "checksums"), `${digest}  ${asset}\n`)
}

async function appArchive(fixture: Awaited<ReturnType<typeof setup>>, linked = false, icon = true, renamed = false, files: string[] = []) {
  const name = renamed ? "YCoding Computer Use.app" : "ycoding-computer-helper.app"
  const helper = renamed ? "ycoding-computer-use" : "ycoding-computer-helper"
  const bundleID = renamed ? "app.ycoding.computer-use" : "app.ycoding.computer-helper"
  const contents = path.join(fixture.fixture, name, "Contents")
  await mkdir(path.join(contents, "MacOS"), { recursive: true })
  await mkdir(path.join(contents, "_CodeSignature"))
  if (icon) await mkdir(path.join(contents, "Resources"))
  await writeFile(path.join(contents, "Info.plist"), `<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>CFBundleExecutable</key><string>${helper}</string><key>CFBundleIdentifier</key><string>${bundleID}</string><key>CFBundleDisplayName</key><string>YCoding Computer Use</string><key>CFBundleIconFile</key><string>YCoding.icns</string><key>CFBundlePackageType</key><string>APPL</string><key>CFBundleVersion</key><string>1</string></dict></plist>`)
  if (icon) await writeFile(path.join(contents, "Resources/YCoding.icns"), "fixture icon\n")
  if (linked) await symlink(`../../../${helper}`, path.join(contents, `MacOS/${helper}`))
  else {
    await copyFile("/usr/bin/true", path.join(contents, `MacOS/${helper}`))
    await chmod(path.join(contents, `MacOS/${helper}`), 0o755)
    const sign = Bun.spawnSync(["/usr/bin/codesign", "--force", "--sign", "-", path.join(fixture.fixture, name)])
    expect(sign.exitCode).toBe(0)
  }
  if (linked) await writeFile(path.join(contents, "_CodeSignature/CodeResources"), "signature\n")
  for (const file of files) await writeFile(path.join(fixture.fixture, file), `fixture ${file}\n`)
  const tar = Bun.spawnSync(["tar", "-C", fixture.fixture, "-czf", path.join(fixture.fixture, fixture.asset), "ycoding", ...(renamed ? [] : [helper]), name, ...(renamed ? [await writeExtension(fixture.fixture)] : []), ...files], { env: { ...process.env, COPYFILE_DISABLE: "1" } })
  expect(tar.exitCode).toBe(0)
  await writeChecksum(fixture.fixture, fixture.asset)
}

async function writeExtension(directory: string) {
  const extension = path.join(directory, "ycoding-chrome-extension")
  await mkdir(path.join(extension, "icons"), { recursive: true })
  for (const file of legacyExtensionFiles) await writeFile(path.join(extension, file), `fixture ${file}\n`)
  return "ycoding-chrome-extension"
}

async function linuxExtensionArchive(fixture: Awaited<ReturnType<typeof setup>>, files: string[] = []) {
  const extension = await writeExtension(fixture.fixture)
  for (const file of files) await writeFile(path.join(fixture.fixture, file), `fixture ${file}\n`)
  const tar = Bun.spawnSync(["tar", "-C", fixture.fixture, "-czf", path.join(fixture.fixture, fixture.asset), "ycoding", extension, ...files], { env: { ...process.env, COPYFILE_DISABLE: "1" } })
  expect(tar.exitCode).toBe(0)
  await writeChecksum(fixture.fixture, fixture.asset)
}

async function craftedArchive(fixture: Awaited<ReturnType<typeof setup>>, parts: Uint8Array[]) {
  await writeFile(path.join(fixture.fixture, fixture.asset), Bun.gzipSync(Buffer.concat([...parts, new Uint8Array(1024)])))
  await writeChecksum(fixture.fixture, fixture.asset)
}

function tarEntry(name: string, options: { type?: string; content?: string; link?: string; size?: number } = {}) {
  const text = new TextEncoder()
  const content = text.encode(options.content ?? "")
  const header = new Uint8Array(512)
  const field = (value: string, offset: number) => header.set(text.encode(value), offset)
  field(name, 0)
  field("0000644\0", 100)
  field("0000000\0", 108)
  field("0000000\0", 116)
  field(`${(options.size ?? content.length).toString(8).padStart(11, "0")}\0`, 124)
  field("00000000000\0", 136)
  field("        ", 148)
  field(options.type ?? "0", 156)
  field(options.link ?? "", 157)
  field("ustar\x0000", 257)
  field(`${header.reduce((sum, byte) => sum + byte, 0).toString(8).padStart(6, "0")}\0 `, 148)
  const data = new Uint8Array(Math.ceil(content.length / 512) * 512)
  data.set(content)
  return Buffer.concat([header, data])
}


async function interactionArchive(fixture: Awaited<ReturnType<typeof setup>>, signer: string) {
  const executable = path.join(fixture.fixture, "ycoding")
  await rm(executable)
  await copyFile("/usr/bin/true", executable)
  await chmod(executable, 0o755)
  expect(Bun.spawnSync(["/usr/bin/codesign", "--force", "--sign", signer, "--identifier", "app.ycoding.cli", executable]).exitCode).toBe(0)
  const app = path.join(fixture.fixture, "YCoding Interaction.app")
  const contents = path.join(app, "Contents")
  await mkdir(path.join(contents, "MacOS"), { recursive: true })
  await mkdir(path.join(contents, "Resources"))
  await writeFile(path.join(contents, "Info.plist"), `<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>CFBundleExecutable</key><string>ycoding-interaction</string><key>CFBundleIdentifier</key><string>app.ycoding.interaction</string><key>CFBundleDisplayName</key><string>YCoding Interaction</string><key>CFBundleIconFile</key><string>YCoding.icns</string><key>CFBundlePackageType</key><string>APPL</string><key>CFBundleVersion</key><string>1</string></dict></plist>`)
  await writeFile(path.join(contents, "Resources/YCoding.icns"), "fixture icon\n")
  await copyFile("/usr/bin/true", path.join(contents, "MacOS/ycoding-interaction"))
  await chmod(path.join(contents, "MacOS/ycoding-interaction"), 0o755)
  expect(Bun.spawnSync(["/usr/bin/codesign", "--force", "--sign", signer, app]).exitCode).toBe(0)
  const extension = path.join(fixture.fixture, "ycoding-chrome-extension")
  await mkdir(path.join(extension, "icons"), { recursive: true })
  for (const file of interactionExtensionFiles) await writeFile(path.join(extension, file), `fixture ${file}\n`)
  const tar = Bun.spawnSync(["tar", "-C", fixture.fixture, "-czf", path.join(fixture.fixture, fixture.asset), "ycoding", "YCoding Interaction.app", "ycoding-chrome-extension"], { env: { ...process.env, COPYFILE_DISABLE: "1" } })
  expect(tar.exitCode).toBe(0)
  await writeChecksum(fixture.fixture, fixture.asset)
}

async function computerUseInstall(install: string) {
  await mkdir(path.join(install, "YCoding Computer Use.app/Contents"), { recursive: true })
  await writeFile(path.join(install, "YCoding Computer Use.app/Contents/Info.plist"), "old app\n")
  await mkdir(path.join(install, "ycoding-chrome-extension/icons"), { recursive: true })
  await writeFile(path.join(install, "ycoding-chrome-extension/protocol.js"), "old protocol\n")
  await writeExecutable(path.join(install, "ycoding"), "#!/bin/sh\necho ycoding v0.12.3\n")
}

async function expectInteractionInstall(fixture: Awaited<ReturnType<typeof setup>>, install: string) {
  expect((await readdir(install)).sort()).toEqual(["YCoding Interaction.app", "ycoding", "ycoding-chrome-extension"])
  expect(Buffer.compare(await readFile(path.join(install, "ycoding")), await readFile(path.join(fixture.fixture, "ycoding")))).toBe(0)
  expect(Bun.spawnSync(["/usr/bin/codesign", "--verify", "--strict", "-R", `=identifier "app.ycoding.cli" and certificate leaf = H"${pinnedSigner}"`, path.join(install, "ycoding")]).exitCode).toBe(0)
  expect(Bun.spawnSync(["/usr/bin/codesign", "--verify", "--deep", "--strict", "-R", `=identifier "app.ycoding.interaction" and certificate leaf = H"${pinnedSigner}"`, path.join(install, "YCoding Interaction.app")]).exitCode).toBe(0)
  expect((await readdir(path.join(install, "ycoding-chrome-extension"), { recursive: true })).filter((file) => file !== "icons").sort()).toEqual([...interactionExtensionFiles].sort())
  expect(await readFile(path.join(install, "ycoding-chrome-extension/manifest.json"), "utf8")).toBe("fixture manifest.json\n")
}

describe.skipIf(process.platform !== "darwin")("a pinned macOS reinstall", () => {
  test.each([
    ["Chrome host", "ycoding-chrome-host", "Cannot replace an unverified Chrome host"],
    ["Interaction app", "YCoding Interaction.app/foreign", "Cannot replace an unverified Interaction app"],
  ])("refuses a foreign %s", async (_, planted, message) => {
    const fixture = await splitInstallFixture()
    const script = path.join(fixture.fixture, "install.sh")
    const checker = path.join(fixture.path.split(":")[0]!, "fixture-codesign")
    await writeFile(checker, (await readFile(checker, "utf8")).replace("'YCoding Interaction.app') id=app.ycoding.interaction ;;", `'YCoding Interaction.app') id=app.ycoding.interaction; [ ! -e "$5/foreign" ] ;;`))
    const digest = new Bun.CryptoHasher("sha256").update(await Bun.file(path.join(fixture.fixture, fixture.asset)).arrayBuffer()).digest("hex")
    const pinned = () => runInstaller(fixture, { YCODING_VERSION: "0.14.0", YCODING_EXPECTED_CLI_SHA256: digest }, [], script)
    expect((await fixture.run()).exitCode).toBe(0)
    await Bun.write(path.join(fixture.home, ".ycoding/bin", planted), "someone else's")
    const result = await pinned()
    expect(result.exitCode).not.toBe(0)
    expect(result.stderr).toContain(message)
    expect(await readFile(path.join(fixture.home, ".ycoding/bin", planted), "utf8")).toBe("someone else's")
  })
})

describe("Linux x64 releases", () => {
  test.each(["0.1.0", "0.4.3-alpha.1", "0.4.3-alpha.4", "0.4.3-alpha.30", "0.4.3-alpha.40", "0.4.3-alpha.5", "0.4.3", "0.4.6"])("refuses Linux for v%s and names the first Linux version before any request", async (version) => {
    const fixture = await setup({ system: "Linux", machine: "x86_64", version })
    const result = await runInstaller(fixture, { YCODING_VERSION: version })
    expect(result.exitCode).not.toBe(0)
    expect(result.stderr).toContain(`YCoding ${version} has no Linux build. Linux x64 releases start at 0.4.3-alpha.2.`)
    expect(await releaseRequests(fixture)).toEqual([])
  })

  test.each(["0.4.3-alpha.2", "0.4.3-alpha.3", "0.4.7", "0.4.10", "0.5.0-alpha.40", "0.5.0-alpha.50", "0.5.0-alpha.60", "0.5.0-alpha.70", "0.5.0-alpha.80", "0.5.0-rc.1", "0.5.0"])("installs the v%s Linux package with its runtime, Chrome host and receipt", async (version) => {
    const fixture = await setup({ system: "Linux", machine: "x86_64", version })
    const files = { "ycoding-native": nativeExecutable, "ycoding-runtime": "#!/bin/sh\nexit 0\n", "ycoding-chrome-host": "#!/bin/sh\nexit 1\n" }
    for (const [name, content] of Object.entries(files)) await writeExecutable(path.join(fixture.fixture, name), content)
    await writeInteractionLinuxArchive(fixture, Object.keys(files))
    const result = await runInstaller(fixture, { YCODING_VERSION: version })
    expect(result.exitCode, result.stderr).toBe(0)
    const install = path.join(fixture.home, ".ycoding/bin")
    expect(await readFile(path.join(install, "ycoding"), "utf8")).toBe(files["ycoding-native"])
    expect(await readFile(path.join(install, "ycoding-runtime"), "utf8")).toBe(files["ycoding-runtime"])
    expect(await readFile(path.join(install, "ycoding-chrome-host"), "utf8")).toBe(files["ycoding-chrome-host"])
    expect(await readFile(path.join(install, ".ycoding-native-release"), "utf8")).toStartWith(`${version} `)
    expect(await releaseRequests(fixture)).toEqual([
      `https://github.com/Althenia/ycoding/releases/download/v${version}/ycoding-${version}-checksums.txt`,
      `https://github.com/Althenia/ycoding/releases/download/v${version}/ycoding-${version}-linux-x64.tar.gz`,
    ])
  })

  test.each([
    ["glibc 2.35", "this system has glibc 2.35."],
    ["glibc 2.37", "this system has glibc 2.37."],
    ["musl", "this system has no glibc"],
  ])("on %s stops before any request or change and says what is needed and found", async (libc, found) => {
    const fixture = await setup({ system: "Linux", machine: "x86_64", version: "0.4.7", libc })
    const result = await runInstaller(fixture, { YCODING_VERSION: "0.4.7" })
    expect(result.exitCode).not.toBe(0)
    expect(result.stderr).toContain("YCoding for Linux needs glibc 2.38 or newer")
    expect(result.stderr).toContain(found)
    expect(await releaseRequests(fixture)).toEqual([])
    expect(await Bun.file(path.join(fixture.home, ".ycoding/bin/ycoding")).exists()).toBe(false)
    expect(await readFile(path.join(fixture.home, ".zshrc"), "utf8")).toBe("# existing profile\n")
  })

  test("on a processor without AVX stops before any request or change and says why", async () => {
    const fixture = await setup({ system: "Linux", machine: "x86_64", version: "0.4.7", cpu: "fpu sse2 sse4_2 avx_vnni_missing" })
    const result = await runInstaller(fixture, { YCODING_VERSION: "0.4.7" })
    expect(result.exitCode).not.toBe(0)
    expect(result.stderr).toContain("YCoding for Linux needs a processor with AVX; this one does not report it.")
    expect(await releaseRequests(fixture)).toEqual([])
    expect(await Bun.file(path.join(fixture.home, ".ycoding/bin/ycoding")).exists()).toBe(false)
  })

  test.each(["fpu avx", "translated"])("proceeds to download on a processor reported as %s", async (cpu) => {
    const fixture = await setup({ system: "Linux", machine: "x86_64", version: "0.4.7", cpu })
    const result = await runInstaller(fixture, { YCODING_VERSION: "0.4.7" })
    expect(result.stderr).not.toContain("AVX")
    expect((await releaseRequests(fixture))[0]).toBe("https://github.com/Althenia/ycoding/releases/download/v0.4.7/ycoding-0.4.7-checksums.txt")
  })

  test.each(["glibc 2.38", "glibc 2.41", "glibc 3.0"])("proceeds to download on %s", async (libc) => {
    const fixture = await setup({ system: "Linux", machine: "x86_64", version: "0.4.7", libc })
    const result = await runInstaller(fixture, { YCODING_VERSION: "0.4.7" })
    expect(result.stderr).not.toContain("needs glibc")
    expect((await releaseRequests(fixture))[0]).toBe("https://github.com/Althenia/ycoding/releases/download/v0.4.7/ycoding-0.4.7-checksums.txt")
  })

  test("a pinned install, its repeat and a wrong digest never run a macOS check", async () => {
    const fixture = await setup({ system: "Linux", machine: "x86_64", version: "0.4.7" })
    const files = { "ycoding-native": nativeExecutable, "ycoding-runtime": runtimeScript("0.4.7"), "ycoding-chrome-host": "#!/bin/sh\nexit 1\n" }
    for (const [name, content] of Object.entries(files)) await writeExecutable(path.join(fixture.fixture, name), content)
    await writeInteractionLinuxArchive(fixture, Object.keys(files))
    const script = path.join(fixture.fixture, "install.sh")
    await writeFile(script, (await readFile(installer, "utf8")).replaceAll("/usr/bin/codesign", "fixture-codesign"))
    await writeExecutable(path.join(fixture.path.split(":")[0]!, "fixture-codesign"), `#!/bin/sh\nprintf '%s\\n' "$*" >>"$FIXTURE/signatures"\nexit 1\n`)
    const digest = new Bun.CryptoHasher("sha256").update(await Bun.file(path.join(fixture.fixture, fixture.asset)).arrayBuffer()).digest("hex")
    const pinned = (sha: string) => runInstaller(fixture, { YCODING_VERSION: "0.4.7", YCODING_EXPECTED_CLI_SHA256: sha }, [], script)
    const fresh = await pinned(digest)
    expect(fresh.exitCode, fresh.stderr).toBe(0)
    const again = await pinned(digest)
    expect(again.exitCode, again.stderr).toBe(0)
    const install = path.join(fixture.home, ".ycoding/bin")
    const before = await Promise.all(Object.keys(files).map((name) => readFile(path.join(install, name === "ycoding-native" ? "ycoding" : name), "utf8")))
    const wrong = await pinned("0".repeat(64))
    expect(wrong.exitCode).not.toBe(0)
    expect(wrong.stderr).toContain("YCODING_EXPECTED_CLI_SHA256")
    expect(await Promise.all(Object.keys(files).map((name) => readFile(path.join(install, name === "ycoding-native" ? "ycoding" : name), "utf8")))).toEqual(before)
    expect(await Bun.file(path.join(fixture.fixture, "signatures")).exists()).toBe(false)
  })

  test("still refuses an Intel Mac at 0.4.6", async () => {
    const fixture = await setup({ system: "Darwin", machine: "x86_64", version: "0.4.6" })
    const result = await runInstaller(fixture, { YCODING_VERSION: "0.4.6" })
    expect(result.exitCode).not.toBe(0)
    expect(result.stderr).toContain("YCoding 0.4.6 is available only for Apple Silicon.")
    expect(await releaseRequests(fixture)).toEqual([])
  })
})
