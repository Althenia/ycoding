# Release targets

The release workflow resolves a target and its source suites before running builds or publication. Tag pushes require a nonempty note at the target's notes path. Checkout, tag verification and runtime receipts use full Git object IDs (64 hexadecimal characters for SHA-256 or 40 for SHA-1). The tag must point to the event commit, and that commit must be reachable from `main`.

| Target | Tag | Notes | Output |
| --- | --- | --- | --- |
| `full` | `v<version>` | `docs/releases/v<version>.md` | One GitHub release for the Apple Silicon CLI, runtime and Desktop; optional Web deployment |
| `web` | `web-v<version>` | `docs/releases/web/v<version>.md` | Verified Web workflow artifact only; no native packages, publication or deployment |

The full release attaches the shared note and one manifest, `ycoding-<version>-checksums.txt`. The manifest contains a SHA-256 digest for each of these four assets:

- `ycoding-<version>-darwin-arm64.tar.gz`
- `YCoding-Desktop-v<version>-darwin-arm64.zip`
- `LICENSE`
- `NOTICE`

The first stable release can become GitHub Latest without a previous release. The release body includes a comparison link only when a previous combined release exists. Set the repository variable `YCODING_WEB_DEPLOY` to `true` to deploy the verified Web build after publication.

Manual runs select `full` (default) or `web` and never publish or deploy. A manual full run builds and verifies both native archives and finalizes their shared manifest. A manual Web run verifies and uploads the Web build. Pass `version` without a leading `v` to select a shared note. Otherwise a manual run uses the version from its `v<version>` tag ref or, on a branch, the newest shared note. The shared note must be nonempty for either manual target.

For combined releases including 0.1.0, `script/install.sh` installs the CLI and runtime in `~/.ycoding/bin` and Desktop in `~/Applications/YCoding Desktop.app` by default. Use `--cli-only` for the CLI and runtime without Desktop. `ycoding update` uses that mode. Desktop stages its app update natively and uses the embedded installer in CLI-only mode for the matching command-line tools. All use the same version tag and manifest. Historical 0.7.x through 0.15.x artifacts retain their own layouts; the installer does not request Desktop for those versions.

The CLI installer removes artifacts from `~/.local/bin` only after it verifies the legacy installation and the destination installation in `~/.ycoding/bin`. A cleanup failure leaves the new installation in place and identifies the artifact that could not be removed. The installer warns when a remaining legacy executable takes precedence on `PATH` and prints shell command-cache guidance when it removes the old executable.

Chrome host registration runs after the installation commits. A registration failure does not roll back the release. The updater runs the installer embedded in the **starting** executable, not the downloaded one. Test upgrades from an older installer separately from fresh installs. For [registration-only recovery](../browser-extension.md#if-connect-fails), `sh install.sh --repair-chrome-host` uses the installed release without downloading assets, changing shell profiles or restarting a service.

## Workflow invariants

These rules bind every change to `.github/workflows/release.yml`, `.github/workflows/test.yml`, the setup actions and the release scripts under `script/`.

- The TUI, runtime, Desktop and Web share one release version and one nonempty note at `docs/releases/v<version>.md` for a full release.
- Every job depends on `release-target`, which uses `script/release-version.sh --target` to resolve the target and its source suites. Full runs verify `types`, `web`, `cli`, `tui-project` and `tui-runtime`. Web-only runs verify `types` and `web`.
- When preparing a release, add its user-facing changes to `apps/web/src/content/changelog.ts` in newest-first order and update the changelog test; include every version since the last listed release using its `docs/releases/v<version>.md` note as evidence.
- Keep CI tests file- or case-selected and limited to unit, stub and mock boundaries; retain schema, Protocol, provider, permission, guardrail, installer, publication-contract and design-drift checks. Keep genuine production builds, bundle-boundary checks, signing, metadata, archive-layout and checksum validation. Run real browser, loopback-listener, service and packaged-runtime integration checks locally with their existing environment requirements. Select named mock-only cases from mixed files; never classify a suite from its filename alone or replace live acceptance with a weaker mock.
- Do not start GitHub Actions on branch pushes to `main`, `dev`, or `v2`. Keep pull request checks, manual runs, and release tag triggers.
- `.github/actions/setup-rust` pins Rust `1.100.1` (so the runtime, TUI, and GPUI Desktop crates share one toolchain), skips caching `~/.rustup`, places `CARGO_HOME` under `RUNNER_TEMP` on Windows with best-effort Defender exclusions, caches only the Cargo registry and git sources (never `target`), compiles through `sccache` against the private R2 bucket `ycoding-rust-cache` when the job passes complete R2 credentials (jobs that run test code pass the read-only token and `sccache-read-only: true`; only the Apple Silicon release build writes), sets `SCCACHE_BASEDIRS` to the Cargo registry sources and the rustup home on Linux and macOS (`sccache` hashes the working directory and `CARGO_*` values, so the same bases must apply to local warm builds from `script/sccache-warm.sh`; the checkout is never a base directory because the vendored `openssl-src` builder compiles its checkout path into the build, so sharing workspace entries across checkouts points OpenSSL at a missing source tree), sets `SCCACHE_SKIP_CACHE_CHECK=1` so an unreachable bucket costs only cache misses, and reports `sccache --show-stats` in each job summary, and `.github/actions/setup-rust/save` skips cancelled runs and writes non-cancelled failures to a `-partial-` fallback key so incomplete runs never poison the immutable primary key. PR native build jobs in `test.yml` compile `--release` with `CARGO_PROFILE_RELEASE_OPT_LEVEL=0` and `CARGO_PROFILE_RELEASE_CODEGEN_UNITS=256` under the `pr-release` cache profile, while `release.yml` retains `[profile.release]` (`opt-level = 1`, `codegen-units = 256`, stripped), pins it with `CARGO_PROFILE_RELEASE_*` job environment variables so a local `script/sccache-warm.sh` build shares its compiler-cache keys despite a developer's own Cargo profile, and writes compiler-cache entries through the read-write token. Warm the cache with that script on the commit to tag before pushing a release tag. Never install the warm build into `~/.local/bin`.
- Install Bun through `.github/actions/install-bun` in CI. Bump only its `bun-pin` step. It retries the pinned setup action once after 30 seconds, then checks that the npm fallback installs the same version. The shared Setup Bun action installs Node and dependencies without restoring or uploading the package store. Use Install Bun alone for release finalization.
- Share Turbo cache keys between CI workflows using the runner OS, architecture, root lockfile and root config files. Let Turbo validate each task's declared inputs on restore.
- The release workflow (`release.yml`) runs on tag pushes and manual dispatch. On full runs its `verify-source` matrix runs alongside the Apple Silicon build. The CLI checks run on a Linux runner. The Project TUI shard runs unified native Project orchestration checks without building the runtime binary; the runtime TUI shard builds and checks the Linux native runtime and runs native contract suites under a unified Cargo package graph so shared third-party crates compile once. Keep every TUI command, selector, working directory and timeout in exactly one shard. Packaging runs always compile the runtime with the current Antigravity identity secrets and compile both native launchers with locked Cargo (reusing compiled crates via `sccache` on R2). Upload Cargo runtime timings on every packaging run. Sign a separate staging copy as `app.ycoding.runtime`. Verify its identifier, pinned leaf certificate, and arm64 architecture before generating the runtime receipt from those bytes. Upload the signed runtime and receipt once. Both packagers verify those bytes against the producer's receipt digest for that run attempt. Keep native compilation, frontend compilation, helper and extension timings separate. Each packager validates and archives its target, then uploads it once with Actions compression disabled. Add unit and mock release checks to a `verify-source` leg. Real browser, relay-flow, publisher-listener, service and packaged-runtime acceptance stays local.
- Push a version tag only after its commit is on `main` and its release notes are ready. Verification, build, and publication each check that the fetched tag still points to the event commit and that `origin/main` contains it. Finalization uses runtime-only Bun, validates both archives from the current run and compares the SHA-256 digests of their embedded runtimes. Missing, extra or mismatched archives fail before the shared checksum manifest is written.
- Only a full tag push can publish. Only `release-tui` has GitHub write access. It verifies the manifest against the finalizer's digest, checks all four assets against the manifest and publishes them with the tagged notes. A stable Rust release becomes GitHub Latest only if the current Latest is not a stable Rust release or is no newer. When opted in, deploy the verified Web bundle from that run after publication, with read-only GitHub access and the `CLOUDFLARE_API_TOKEN` secret. Deploy the `ycoding-preview` Worker after the relay only when `YCODING_APP_PREVIEW_DEPLOY` is `true`.
- To replace an existing release, `script/release-publish.ts` uploads under `staged-<run>-` names and verifies all sizes and SHA-256 digests before swapping public names, checksums last. Preserve replaced assets as `prior-<run>-<name>`, restore original names and metadata on failure, and retain the replacement's recovery manifest. Never delete a replaced asset. A download during the swap can briefly miss or mismatch and fail closed because GitHub does not swap assets atomically.
- Import `YCODING_MACOS_SIGNING_P12` (base64 PKCS#12) and `YCODING_MACOS_SIGNING_PASSWORD` into a temporary keychain for macOS builds. Restore the keychain search list and delete that keychain afterwards. Require `althenia.dev` with no ad-hoc fallback. Sign every macOS component only through the [macOS signing contract](#macos-signing-contract), then verify the CLI, runtime, Chrome host, Interaction helper, and Desktop app signatures against their required identifiers and the `YCODING_MACOS_SIGNING_SHA1` pin in `release.yml`.
- Validate the archive inventory for the release version. The CLI archive contains `ycoding-native`, the signed sibling `ycoding-runtime`, `ycoding-chrome-host`, `ycoding-chrome-extension`, and `YCoding Interaction.app`. The Interaction app carries its login agent at `Contents/Library/LaunchAgents/app.ycoding.interaction.agent.plist`; `release-archive.ts` and `install.sh` accept the app with or without that agent and reject any other added entry, so earlier releases stay installable. The Desktop app contains its signed native launcher, a backend manifest, and the same signed `ycoding-runtime` bytes. Attach `LICENSE` and `NOTICE` separately. When replacing v0.13.0, retain its complete original nine-asset set, including all three retired target archives. Bundle Interaction modules into `service-worker.js` and keep the release extension file list exact.

## macOS signing contract

`script/macos-signing.sh sign|verify <component> <path>` is the only production signer. `release.yml`, `script/build-desktop-release.sh`, `script/build-interaction-macos.ts` and the local release receipt in `script/runtime-receipt.sh` call it, so a component published from a workstation and the same component published by the release workflow carry one macOS identity. It takes no identity argument: it signs with the pinned `althenia.dev` certificate (SHA-1 `f1e7c84dcbf980e9bfd3aa046f56111796a7d363`), `--force` and `--timestamp=none`, and sets the designated requirement explicitly, because codesign otherwise derives it from the certificate chain in the signer's keychain search list. After signing, and for `verify`, it checks the requirement, the designated requirement text, the code-directory flags, the absence of a secure timestamp and the absence of entitlements, and for bundles the `CFBundleIdentifier`.

| Component | Artifact | Identifier | Options |
| --- | --- | --- | --- |
| `cli` | `ycoding-native` in the CLI archive, installed as `ycoding` | `app.ycoding.cli` | none |
| `runtime` | `ycoding-runtime` in the CLI archive and in `YCoding Desktop.app/Contents/Resources/backend/` | `app.ycoding.runtime` | none |
| `chrome-host` | `ycoding-chrome-host` | `app.ycoding.chrome-host` | none |
| `speech` | `libycoding_speech.dylib` in `YCoding Desktop.app/Contents/Frameworks/` | `app.ycoding.speech` | none |
| `interaction` | `YCoding Interaction.app` | `app.ycoding.interaction` | hardened runtime |
| `desktop` | `YCoding Desktop.app` | `app.ycoding.desktop` | none |

Each designated requirement is `identifier "<identifier>" and certificate leaf = H"f1e7c84dcbf980e9bfd3aa046f56111796a7d363"`, the requirement that `script/install.sh` (also run by `ycoding update`), the Desktop bundle and update check (`apps/desktop/src/resources.rs`) and the runtime's Interaction launcher (`apps/core/src/platform/interaction/macos.rs`) evaluate. Sign nested code before its container: `build-desktop-release.sh` verifies the runtime against the contract and signs the on-device speech library from `apps/client/build.rs` before it signs the Desktop app. `install.sh` accepts a Desktop archive with or without `Contents/Frameworks/libycoding_speech.dylib`, so earlier releases stay installable; `release-archive.ts create-desktop` requires it for a new build. `script/macos-signing.test.ts` checks that no other release script or workflow signs and that every consumer pins the same certificate and identifiers.

Development builds keep a separate identity and never pass through the contract: the debug-only `local-bundle` Desktop feature verifies `app.ycoding.desktop.local`, uses its own preference directory and has no update installer.

To publish locally, use the same contract on Apple Silicon with the pinned identity in the keychain search list. Compile with `YCODING_VERSION=<version>` and `YCODING_CHANNEL=latest` exported, as `release.yml` does, because Desktop and the TUI read both at compile time. Then sign a copy of each executable in an absolute staging directory `$stage`, as the workflow does:

```sh
/bin/sh script/macos-signing.sh sign runtime "$stage/ycoding-runtime"
YCODING_LOCAL_RELEASE_TAG=v$RELEASE_VERSION RECEIPT_PROFILE=release RECEIPT_TARGET=darwin-arm64 \
  bash script/runtime-receipt.sh write "$stage/ycoding-runtime" "$stage/release-runtime"
/bin/sh script/macos-signing.sh sign chrome-host "$stage/ycoding-chrome-host"
/bin/sh script/macos-signing.sh sign cli "$stage/ycoding"
bun script/build-interaction-macos.ts "$stage/YCoding Interaction.app"
```

`build-desktop-release.sh` then takes `YCODING_RELEASE_RUNTIME_DIR="$stage/release-runtime"`, the receipt digest and `--sign-identity=f1e7c84dcbf980e9bfd3aa046f56111796a7d363`, and signs the Desktop app through the contract. A local receipt records `source.tag` and the workstation toolchain in schema `ycoding.local-release-runtime.receipt/1`; the signed bytes follow the same contract as a release run.

Keep the runtime receipt outside the CLI payload. Put the verified runtime, signed CLI as `ycoding`, Chrome host and Interaction app in a fresh `$bin` directory. Pass that directory to the extension builder, which creates `ycoding-chrome-extension` itself. Set `$desktop` to the Desktop build output directory. Use fresh archive and release directories so the finalizer checks both inventories and the shared runtime before publication.

```sh
bun script/chrome-extension.ts "$bin"
bun script/release-archive.ts create darwin-arm64 "$RELEASE_VERSION" "$bin" "$archives"
bun script/release-archive.ts create-desktop "$RELEASE_VERSION" "$desktop/YCoding Desktop.app" "$archives"
bun script/release-archive.ts finalize "$RELEASE_VERSION" "$archives" "$release"
```


### Interaction inside native Desktop

`script/build-desktop-release.sh` builds the signed Interaction application under `Contents/Helpers` before signing Desktop. It uses `script/build-interaction-macos.ts` without test approval. The Desktop archive verifier and installer accept the complete nested application with its launch agent, or a historical layout without the helper. Partial nested applications are invalid. The backend manifest still covers only the runtime.
