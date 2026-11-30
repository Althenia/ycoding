import { expect, test } from "bun:test"
import { chmod, mkdir, mkdtemp, readFile, rm } from "node:fs/promises"
import os from "node:os"
import path from "node:path"

const script = path.join(import.meta.dir, "../script/build-local-native.sh")

test("stages native siblings and pins the sealed runtime in the local Desktop launcher", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "ycoding-local-package-"))
  const bin = path.join(root, "tools")
  const target = path.join(root, "target")
  const out = path.join(root, "local clients")
  try {
    await mkdir(bin)
    for (const [name, source] of Object.entries({
      uname: 'case "$1" in -s) echo Darwin;; -m) echo arm64;; esac',
      cargo: `case " $* " in
        *" -p ycoding-runtime -p ycoding-tui "*)
          mkdir -p "$CARGO_TARGET_DIR/debug"
          for program in ycoding-runtime ycoding-tui; do
            printf '#!/bin/sh\\nprintf "%%s\\\\n" "%s %s"\\n' "$program" "$YCODING_VERSION" > "$CARGO_TARGET_DIR/debug/$program"
          done ;;
        *" -p ycoding-desktop --features local-bundle "*)
          printf '%s\\n' "$YCODING_LOCAL_RUNTIME_SHA256" > "$CARGO_TARGET_DIR/debug/ycoding-desktop" ;;
        *) exit 2 ;;
      esac`,
      codesign: `for item do last=$item; done
        case "$1:$last" in
          --force:*/ycoding-runtime) printf '# local signature\\n' >> "$last";;
          --force:*.app) test -s "$last/Contents/Info.plist";;
          --verify:*.app) test -s "$last/Contents/MacOS/ycoding-desktop";;
          *) exit 2;;
        esac`,
      iconutil: 'test "$3" = -o && printf icon > "$4"',
    })) {
      const executable = path.join(bin, name)
      await Bun.write(executable, "#!/bin/sh\nset -eu\n" + source + "\n")
      await chmod(executable, 0o755)
    }
    const run = () => Bun.spawnSync(["sh", script, out], {
      env: { PATH: bin + ":/usr/bin:/bin", CARGO_TARGET_DIR: target },
    })
    const result = run()
    expect(result.exitCode, result.stderr.toString()).toBe(0)
    const contents = path.join(out, "YCoding Desktop Local.app/Contents")
    const runtime = await readFile(path.join(out, "ycoding-runtime"))
    const digest = new Bun.CryptoHasher("sha256").update(runtime).digest("hex")
    expect(await readFile(path.join(contents, "Resources/backend/ycoding-runtime"))).toEqual(runtime)
    expect((await readFile(path.join(contents, "MacOS/ycoding-desktop"), "utf8")).trim()).toBe(digest)
    expect(await Bun.file(path.join(contents, "Resources/backend-manifest.json")).json()).toEqual({
      version: "0.14.1", files: { "backend/ycoding-runtime": digest },
    })
    expect(await Bun.file(path.join(contents, "Info.plist")).text()).toContain("<string>app.ycoding.desktop.local</string>")
    expect(Bun.spawnSync([path.join(out, "ycoding-tui"), "--version"]).stdout.toString()).toBe("ycoding-tui 0.14.1\n")
    expect(run().exitCode).not.toBe(0)
  } finally {
    await rm(root, { recursive: true, force: true })
  }
})
