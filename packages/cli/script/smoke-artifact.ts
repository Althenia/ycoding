import path from "node:path"
import { BUN_BINARY, platformBinary } from "../src/binary"

export function smokeArtifact(args: string[], base: string) {
  const kinds = args.filter((arg) => arg.startsWith("--artifact="))
  const kind = kinds[0]?.slice(11) ?? "legacy"
  if (kinds.length > 1 || (kind !== "native" && kind !== "legacy"))
    throw new Error("Specify exactly one artifact: --artifact=native or --artifact=legacy")
  const dirs = args.filter((arg) => arg.startsWith("--dir="))
  if (dirs.length > 1 || (dirs.length === 1 && !dirs[0]?.slice(6)) || (kind === "native" && dirs.length !== 1))
    throw new Error("Specify an artifact directory with --dir=<path>")
  const platform = process.platform === "win32" ? "windows" : process.platform
  const defaultDirectory = process.cwd() === path.resolve(base, "../..") ? path.resolve(base, "../../dist/tui") : path.resolve(base, "dist")
  const directory = path.join(dirs[0] ? path.resolve(base, dirs[0].slice(6)) : defaultDirectory, `tui-${platform}-${process.arch}`, "bin")
  const frontend = path.join(directory, platformBinary(BUN_BINARY))
  return { kind, directory, frontend, runtime: kind === "native" ? path.join(directory, platformBinary("ycoding-runtime")) : frontend }
}

export async function verifyNativeArtifact(artifact: ReturnType<typeof smokeArtifact>) {
  const metadata: unknown = await Bun.file(path.join(artifact.directory, "..", "package.json")).json()
  if (typeof metadata !== "object" || metadata === null || !("version" in metadata) || typeof metadata.version !== "string" || !metadata.version)
    throw new Error("TUI artifact version is missing from build metadata")
  for (const [binary, name] of [[artifact.frontend, "ycoding-tui"], [artifact.runtime, "ycoding-runtime"]]) {
    if (!(await Bun.file(binary).exists())) throw new Error(`Native artifact not found: ${binary}`)
    const result = Bun.spawnSync([binary, "--version"], { env: { ...process.env, YCODING_VERSION: undefined }, stdout: "pipe", stderr: "pipe" })
    if (result.exitCode !== 0 || result.stdout.toString().trim() !== `${name} ${metadata.version}`)
      throw new Error(`Native artifact version mismatch: ${name}`)
  }
}
