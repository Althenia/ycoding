# Script guide

`script/` holds the repository's build, release, install and verification tooling: Bun TypeScript, POSIX and Bash shell, Python and a little Swift, each driven by a workflow or a contributor command. It must never hold product logic, and no script may publish, sign or delete anything outside an explicit release path.

## Owns

- Release assembly and publication (`release-*.ts`, `release-version.sh`, `runtime-receipt.sh`, `build-desktop-release.sh`), the installer served at `/install.sh` (`install.sh`), and web asset staging (`build-web-assets.ts`).
- CI selection and repository checks: `ci-build-inputs.ts`, `rust-workspace-check.py`, `rust_test_layout.py`, `rust-notices.ts`, `chrome-for-testing.ts`.
- The generated Rust notices data in `rust-notices/`.

It does not own the workflows that call these scripts (`.github/workflows`), release rules ([release targets](../docs/releases/README.md)), or the Rust crates they build.

## Layout

| Path | Responsibility |
| --- | --- |
| `release-layout.ts` | Shared archive layout: extension file lists, helper application names, version cutoffs (`usesInteractionLayout`, `usesNativeReleaseLayout`). |
| `release-archive.ts`, `release-publish.ts`, `release-version.sh` | Create and finalize archives and checksums; publish with replacement; resolve target, tag and version. |
| `macos-signing.sh` | The one production macOS signing contract: pinned identity, per-component identifier, explicit designated requirement and options ([macOS signing contract](../docs/releases/README.md#macos-signing-contract)). |
| `install.sh` | Published installer and embedded CLI updater. On Apple Silicon, combined releases including 0.1.0 (excluding historical 0.7–0.15 layouts) install the CLI, runtime and `~/Applications/YCoding Desktop.app` from one `v<version>` manifest. `--cli-only` skips Desktop; `YCODING_DESKTOP_APP` names the installed Desktop to replace instead of `~/Applications/YCoding Desktop.app`. `--check` prints verified installed and selected CLI versions without fetching release assets. |
| `build-web-assets.ts`, `ycoding.schema.json` | Add the installer, config example, fonts, licenses and the checked-in configuration schema to `apps/web/dist`. |
| `chrome-extension.ts`, `build-interaction-macos.ts`, `interaction-macos/`, `computer-use/` | Bundle `extensions/interaction-chrome`; build the macOS helper apps from the Swift sources. `interaction-macos/Entry.swift` is the helper's `@main`; `LiveControl.swift`, `LiveStream.swift` (ScreenCaptureKit frame stream, `InputGuard`, shortcut agent), `Presence.swift` (the unified Live Control pill), `Overlay.swift`, `Visual.swift` and `AttendedWatch.swift` carry helper protocol 4 live control. Test-approval builds use `app.ycoding.interaction.shortcut.test-approval`; stream tests explicitly select `visual: "planner"` on the synthetic window. The bundle ships `Contents/Library/LaunchAgents/app.ycoding.interaction.agent.plist`, which runs `ycoding-interaction --shortcut-agent` at login once registered with `--login-agent register`. `build-interaction-macos.ts <path> --test-approval` compiles `YCODING_INTERACTION_TEST_APPROVAL`, which replaces owner authentication with an automatic approval for unattended staging runs; release builds never pass it, so the release binary has no `TestOwnerApproval` symbol. `interaction-macos/live.integration.py <test-approval app> <test app dir> [cycles]` binds attended grants on `BuildSettings`, sends `block` with a `CLOCK_UPTIME_RAW` `stoppedAt` and prints the Stop-to-blocked latency from the helper's `blocked` notice, then checks the 10 fps frame stream, `staleInputContext` refusals and the shortcut notice; it retries a cycle at most three times only after a `user_takeover` pause or stop caused by real input. |
| `live-control-testapp/` | Synthetic SwiftUI test apps (`BuildSettings` with a `Parallel jobs` slider, `ReleaseNotes`) for local live-control runs; `build.sh <absolute dir>` builds them unsigned beyond the linker's ad-hoc signature. Never packaged. |
| `ci-build-inputs.ts` | Maps a PR's changed paths to the `web`, `native`, `clients`, `appkit`, `tui` and `rust-audit` build selections. |
| `rust-workspace-check.py`, `rust_test_layout.py` | Dependency direction, license closure and Rust test registration checks. |
| `rust-notices.ts`, `rust-notices/` | Generator and evidence for the generated section of `NOTICE` ([`rust-notices/README.md`](./rust-notices/README.md)). |
| `sccache-setup.sh`, `sccache-warm.sh` | Configure local `sccache` against the R2 bucket; build the release binaries with the CI profile and base directories so a tag run reuses the entries. |
| `chrome-for-testing.ts` | Provisions a Chrome for Testing build (major 152 or newer) for local browser checks. |
| `ast-grep/` | Pattern rules (`no-import-alias`, `no-json-parse-cast`, `no-star-import`) with `rule-tests/` and snapshots. |
| `ycoding-rebrand.ts`, `ycoding-residuals.ts` | Classification and scan of legacy product names ([migration identifiers](../docs/ycoding-migration.md)). |
| `runtime-lifecycle-test.py`, `legacy-startup-rehearsal.py`, `test-harness-plugin-linux.sh`, `appkit-scene-summary.py` | Local or CI rehearsals of [runtime lifecycle](../apps/runtime/README.md#local-lifecycle-and-mixed-load) (quiet-host calibration, fixed churn, growing history, single-service mixed load and separate pressure retirement), legacy upgrade, the harness plugin and AppKit scenes. |
| `*.test.ts` | Bun tests beside the script they cover. |

## Rules

- Every script is a plain file run by path from the repository root. Resolve paths from `import.meta.dir` or the script's own directory, export functions for tests, and keep the entry behind `import.meta.main` (see `chrome-extension.ts`, `build-web-assets.ts`). Shell scripts start with `set -eu` (`-o pipefail` in Bash).
- `install.sh` and `ycoding.schema.json` are published URLs. Treat a change as a public-contract change, and extend `install.test.ts` or `build-web-assets.test.ts`. `install.sh` also ships inside `ycoding`, so a change needs the `ycoding update` cases in `apps/tui/tests/operator_peer.rs`. `build-web-assets.ts` copies `ycoding.schema.json` verbatim; no generator for it exists in this checkout.
- Keep Desktop zip inventory, signing identity, release version and byte-identical runtime checks aligned with `release-archive.ts` and `build-desktop-release.sh`. Commit both installations together. Desktop invokes the embedded script with `--cli-only`, `YCODING_VERSION`, `YCODING_EXPECTED_CLI_SHA256` (tarball) and `YCODING_EXPECTED_RUNTIME_SHA256` (verified app runtime). Either pin must be enforced when supplied. Pinned updates never downgrade a verified CLI, force unverified replacements or edit shell profiles. Roll back interruptions before commit; cleanup and Chrome host registration for existing browser profiles are advisory after commit.
- Keep `--check` read-only. Standalone `--repair-chrome-host` verifies the local receipt and pinned host identity before adding missing manifests to existing macOS browser data directories. Never replace a manifest, pair a profile or download a release in this mode. Cover same-version `ycoding update` after an older embedded installer skipped registration.
- Release scripts fail closed: verify digests and sizes before swapping, never delete a replaced asset, never add an ad-hoc signing fallback. `release-publish.ts` keeps replaced assets as `prior-<run>-<name>`.
- Sign macOS release artifacts only with `macos-signing.sh`, from CI and from a workstation alike. Never call `codesign --sign` elsewhere or accept a signing identity argument; `macos-signing.test.ts` enforces both.
- A new top-level input to a build (a crate, a directory, a script) goes into the matching list in `ci-build-inputs.ts` and its test, or CI skips the build when only that input changes.
- `release.test.ts` asserts workflow text. Edit it with any change to `release.yml` steps that it names.
- A new or removed file in `extensions/interaction-chrome` or `extensions/chrome` that ships updates the lists in `release-layout.ts`; `install.test.ts` and `release-archive.test.ts` read them.
- Tests use temp directories and synthetic fixtures. They make no network call, except `chrome-for-testing.test.ts` against a local metadata document, and never touch a real install, release or account.
- Rust test files live in `apps/<crate>/tests/*.rs`, one directory level, none in subfolders. With default `autotests`, each file is its own target named by its stem, and a `[[test]]` entry must resolve inside `tests/`. A suite aggregator is a file of only `#[path = "x.rs"] mod name;` lines and needs `autotests = false`. Every file must be registered exactly once or `rust_test_layout.py` reports it.
- TypeScript style: [root `AGENTS.md`](../AGENTS.md#style).

## Changing it

1. Add the failing case first in the script's `*.test.ts`. For a new script, add `name.ts` and `name.test.ts` together, export the logic and guard the entry with `import.meta.main`.
2. Wire it into the workflow that runs it: `.github/workflows/test.yml` for source checks, `release.yml` for release steps. Add the test to the named lists there (CI names test files explicitly), update `release.test.ts` when the release workflow changes, and update `ci-build-inputs.ts`.
3. Update the page that documents the behavior: [`docs/releases/README.md`](../docs/releases/README.md) for release targets and invariants, `docs/remote-deployment.md` for the Worker, `CONTRIBUTING.md` for contributor commands.
4. Never edit `NOTICE` between its generated markers by hand; run `bun script/rust-notices.ts`.

## Checks

```sh
bun test --cwd script ./<name>.test.ts
python3 script/rust-workspace-check.py          # after Rust dependency, test-layout or license changes
bun script/rust-notices.ts --check              # after Cargo dependency changes
bun test --cwd script ./rust-test-layout.test.ts ./rust-notices.test.ts ./ci-build-inputs.test.ts
```

For native background- or live-control changes, run the Swift tests under `interaction-macos/tests` individually with `swiftc -parse-as-library -D YCODING_INTERACTION -import-objc-header script/computer-use/CGVirtualDisplay.h`, `script/computer-use/main.swift` and the helper Swift sources except `Entry.swift` (the app entry point). Run `python3 script/computer-use/background.integration.py "<absolute path>/YCoding Interaction.app"` locally on macOS against a freshly built signed helper with Accessibility and Screen Recording grants. `computer-use/CoveredWindow.swift` supplies two synthetic windows. The check exercises the production `--interaction` handshake, discovery and refusal without a grant, then `--computer-control` capture and input. It does not approve a grant. Do not package the fixture or run it in CI.

CI runs `release.test.ts`, `native-bootstrap.test.ts`, `native-setup-release.test.ts`, `runtime-receipt.test.ts`, `macos-signing.test.ts`, `install.test.ts`, `build-web-assets.test.ts`, `release-archive.test.ts` and one `chrome-for-testing.test.ts` case ([`release.yml`](../.github/workflows/release.yml)), plus the notices and workspace checks in [`test.yml`](../.github/workflows/test.yml). `python3 script/rust-workspace-check.py` needs `cargo` and a fetched locked dependency set, and `script/rust_test_layout.py [root]` prints the target mapping as JSON.
