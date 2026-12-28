import hashlib
import json
import os
import re
import sys
from pathlib import Path

sys.dont_write_bytecode = True
import suites

CHECKS = json.loads((Path(__file__).parent / "checks.json").read_text())
ALPHAS = ("0.4.3-alpha.2", "0.4.3-alpha.3")
ROSETTA = "UNPROVEN full: this bubblewrap cannot run under Rosetta emulation; the command did not run"


def sha256(path):
    if not path.is_file():
        return None
    digest = hashlib.sha256()
    with path.open("rb") as file:
        for block in iter(lambda: file.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def write(path, value):
    temporary = path.with_name(f".{path.name}.writing")
    temporary.write_text(json.dumps(value, indent=2) + "\n")
    os.replace(temporary, path)


def fixture_version(version):
    if version in ALPHAS:
        return "0.4.8"
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
        sys.exit(f"Expected a numeric release or one of: {', '.join(ALPHAS)}")
    base, patch = version.rsplit(".", 1)
    return f"{base}.{int(patch) + 1}"


class Build:
    def __init__(self, output, source, version):
        self.output, self.source, self.version = Path(output), source, version
        self.next = fixture_version(version)

    def archive(self, folder, version):
        return self.output / f"{folder}-{version}" / f"ycoding-{version}-linux-x64.tar.gz"

    def checksums(self, folder, version):
        return self.output / f"{folder}-{version}" / f"ycoding-{version}-checksums.txt"

    def files(self, step):
        package = {"archive": self.archive("package", self.version), "checksums": self.checksums("package", self.version)}
        fixture = {"fixture": self.archive("fixture", self.next), "fixtureChecksums": self.checksums("fixture", self.next)}
        if step == f"package-{self.version}":
            return package
        if step == f"fixture-{self.next}":
            return fixture
        if step.startswith("suite"):
            return {}
        if step in ("oldest-glibc", "old-glibc-refusal") or step.startswith("browser-"):
            return {"archive": package["archive"]}
        return {"archive": package["archive"], "fixture": fixture["fixture"]}

    def values(self, step):
        check = next((item for item in CHECKS if item["step"].format(version=self.version) == step), None)
        return {
            "step": step,
            "system": check["system"] if check else "builder",
            "mode": check["mode"] if check else "fixture",
            "source": self.source,
            "version": self.version,
            "next": self.next,
            "log": sha256(self.output / f"{step}.log"),
            **{name: sha256(path) for name, path in self.files(step).items()},
        }

    def receipt(self, step):
        return self.output / "done" / f"{step}.json"

    def current(self, step):
        if not self.receipt(step).is_file():
            return False
        fresh = self.values(step)
        if None in fresh.values():
            return False
        for folder, name, version in [("package", "checksums", self.version), ("fixture", "fixtureChecksums", self.next)]:
            if name in fresh:
                archive = self.archive(folder, version)
                if self.checksums(folder, version).read_text() != f"{sha256(archive)}  {archive.name}\n":
                    return False
        return json.loads(self.receipt(step).read_text()) == fresh

    def lines(self, step):
        log = self.output / f"{step}.log"
        return log.read_text(errors="replace").splitlines() if log.is_file() else []

    def unread(self, step, readings, floor):
        for program in readings:
            found = [line.removeprefix(f"{program} needs glibc ") for line in self.lines(step) if line.startswith(f"{program} needs glibc ")]
            if len(found) != 1 or not re.fullmatch(r"[0-9]+(\.[0-9]+)+", found[0]):
                return f"its log needs one readable glibc reading of {program}, found {len(found)}"
            if [int(part) for part in found[0].split(".")] > [int(part) for part in floor.split(".")]:
                return f"{program} needs glibc {found[0]}, newer than {floor}"

    def suite(self, step, item):
        if item["check"] != "suite":
            return
        written = self.output / f"{step}.log"
        header = f"SUITE source={self.source} system={item['system']} package=ycoding-{item['mode']}"
        if self.lines(step)[:1] != [header]:
            return "it is not the suite of this frozen source"
        folder = self.output / f"suites-{self.source[:12]}"
        lines, open_items = suites.assess(self.output, folder, self.source, item["system"], f"ycoding-{item['mode']}")
        if open_items:
            return open_items[0]
        if written.read_bytes() != ("\n".join(lines) + "\n").encode():
            return "it does not match the records on disk"

    def passed(self, step, requires):
        lines = self.lines(step)
        if not self.current(step):
            return "no receipt for the files on disk"
        missing = [line for line in (required.format(version=self.version) for required in requires) if line not in lines]
        if missing:
            return f"its log has no line \"{missing[0]}\""
        if any("FAILED" in line for line in lines if not step.startswith("suite-")):
            return "its log contains FAILED"

    def prove(self):
        target = self.output / f"linux-proof-{self.version}.json"
        target.unlink(missing_ok=True)
        packages = [f"package-{self.version}", f"fixture-{self.next}"]
        checks, emulated = [], set()
        open_items = [f"{step}: no receipt for the files on disk" for step in packages if not self.current(step)]
        for item in sorted(CHECKS, key=lambda item: item["check"] != "sandbox"):
            step = item["step"].format(version=self.version)
            entry = {key: item[key] for key in ["check", "system", "mode", "statement"] if key in item}
            unproven = [line for line in self.lines(step) if line.startswith("UNPROVEN ")]
            if item["check"] == "sandbox":
                journey = item["journey"]
                if unproven:
                    open_items.append(f"{step}: {unproven[0]}")
                    continue
                problem = self.passed(step, item["requires"])
                if not problem:
                    emulated.add(journey)
                elif not item.get("journeyProves"):
                    open_items.append(f"{step}: {problem}")
                    continue
                elif not self.passed(journey, item["requires"]):
                    step, entry["mode"] = journey, "journey"
                else:
                    open_items.append(f"{step}: {problem}; {journey} shows no sandbox proof either")
                    continue
            else:
                problem = self.passed(step, item["requires"]) or self.suite(step, item) or self.unread(step, item.get("readings", []), item.get("floor"))
                left = [line for line in unproven if line != ROSETTA or step not in emulated]
                if problem or left:
                    open_items.append(f"{step}: {problem or left[0]}")
                    continue
            checks.append({**entry, "step": step, "log": sha256(self.output / f"{step}.log"), "result": "passed"})
        if open_items:
            return open_items
        files = {name: path for step in packages for name, path in self.files(step).items()}
        write(target, {
            "version": self.version,
            "source": self.source,
            **{name: {"name": path.name, "size": path.stat().st_size, "sha256": sha256(path)} for name, path in files.items()},
            "versions": [f"ycoding-tui {self.version}", f"ycoding-runtime {self.version}"],
            "checks": checks,
        })
        return []


def main():
    if len(sys.argv) == 3 and sys.argv[1] == "fixture":
        print(fixture_version(sys.argv[2]))
        return
    command, output, source, version, *step = sys.argv[1:]
    build = Build(output, source, version)
    if command == "current":
        sys.exit(0 if build.current(*step) else 1)
    if command == "receipt":
        build.receipt(*step).parent.mkdir(parents=True, exist_ok=True)
        write(build.receipt(*step), build.values(*step))
        return
    if command != "prove":
        sys.exit("usage: proof.py current|receipt <output> <source digest> <version> <step> | prove <output> <source digest> <version>")
    open_items = build.prove()
    print("".join(f"Open: {item}\n" for item in open_items), end="")
    sys.exit(1 if open_items else 0)


if __name__ == "__main__":
    main()
