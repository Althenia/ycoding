# Continue YCoding on Ubuntu

Use **Ubuntu 24.04 on x86-64** with AVX and glibc 2.38 or newer. Use an interactive terminal and an ordinary user account. The Linux package of this opt-in pre-release includes the terminal, local runtime, Chrome host and unpacked extension. This archive has no macOS app or embedded Antigravity identity. The same release includes separate Apple Silicon downloads. The stable default remains v0.4.2, which has no Linux package.

## Run the Linux package

Use a fresh account for the first run. If this account already has YCoding data, shut down the old service and back up its complete data and configuration before opening the alpha. A standalone runtime is private to its terminal but uses the same user data directories. Do not open its upgraded store with an older executable.

In Bash, from the project directory, check prerequisites and fetch the exact archive. This does not install into the system path. The checksum command selects exactly the archive, so it also works if the shared manifest lists separate license files. Keep the shell open for the following commands.

```bash
sudo apt-get update
sudo apt-get install -y ca-certificates curl tar coreutils git bubblewrap ripgrep
project=$PWD
bundle=$(mktemp -d "$HOME/ycoding-alpha.XXXXXXXX")
printf 'Archive and executables: %s\n' "$bundle"
(
  set -euo pipefail
  test "$(uname -m)" = x86_64
  grep -qw avx /proc/cpuinfo
  dpkg --compare-versions "$(getconf GNU_LIBC_VERSION | cut -d' ' -f2)" ge 2.38
  cd "$bundle"
  base=https://github.com/Althenia/ycoding/releases/download/v0.4.3-alpha.3
  archive=ycoding-0.4.3-alpha.3-linux-x64.tar.gz
  sums=ycoding-0.4.3-alpha.3-checksums.txt
  for file in "$archive" "$sums"; do
    curl -fL --proto '=https' --proto-redir '=https' -o "$file" "$base/$file"
  done
  awk -v file="$archive" '$2 == file {print; matches++} END {exit (matches != 1)}' "$sums" | sha256sum --check --strict -
  tar -xzf "$archive"
  unset YCODING_VERSION
  ./ycoding-native --version | grep -Fx 'ycoding-tui 0.4.3-alpha.3'
  ./ycoding-runtime --version | grep -Fx 'ycoding-runtime 0.4.3-alpha.3'
  test -x ./ycoding-chrome-host
  test -s ./ycoding-chrome-extension/manifest.json
)
```

Continue only after the checksum reports `OK`, both versions match, and there is no error. Keep the executables together; `ycoding-native` looks for `ycoding-runtime` beside itself. For an offline host, transfer the two downloaded files intact and run the same verification and extraction locally, omitting the download loop. No provider credential is needed for help or startup. The following disables catalog downloads and automatic update checks. It is not a network firewall. Sending a prompt still requires a configured provider; use `/connect` only on a machine that can reach it. Sign-ins, local profiles and previous Sessions do not travel with this repository.

```bash
export YCODING_DISABLE_MODELS_FETCH=true YCODING_DISABLE_AUTOUPDATE=1
"$bundle/ycoding-native" --help
"$bundle/ycoding-native" --standalone "$project"
```

Quit with Ctrl+X then lowercase q. After creating a **local** Session, reopen it in the same project and under the same account:

```bash
"$bundle/ycoding-native" --standalone --continue "$project"
```

In a new shell, set `bundle` to the printed directory and `project` to the original project path, then export those two environment variables again. If the original Session was on another computer, open the checkout as a new Session instead. If the executable refuses to start, check CPU flags, glibc, executable permissions and both version lines. For a corrupt or interrupted download, use a fresh destination and verify the bytes again. For a locked store, stop its actual owner cleanly; never remove a live lock or replace one file from a backup. Restore a complete stopped backup only into an isolated location with the version that wrote it.

The [tagged installer](../script/install.sh) is an alternative for a managed installation on a connected host: `YCODING_VERSION=0.4.3-alpha.3 sh script/install.sh` from the checkout below. The public stable installer and older embedded updaters are not the Linux entry point. The alpha refuses an incompatible downgrade. Ubuntu can restrict unprivileged user namespaces even when bubblewrap is installed. A sandbox refusal is not a successful tool run. Keep the system security policy in force; record that limit separately from startup.

## Check out the exact source

The continuation branch is `main` in `Althenia/ycoding`. The immutable reference is `v0.4.3-alpha.3`, not a moving branch tip. Keep full history for the benchmark baseline. Resolve and record the complete commit ID without assuming 40 characters. Git negotiates the object format with the remote; the repository and baseline support SHA-256 IDs.

```bash
set -euo pipefail
git clone --branch main https://github.com/Althenia/ycoding.git ycoding
cd ycoding
release=$(git rev-parse --verify 'refs/tags/v0.4.3-alpha.3^{commit}')
git merge-base --is-ancestor "$release" origin/main
git rev-parse --show-object-format
printf 'Release commit: %s\n' "$release"
git worktree add --no-track -b ubuntu-alpha ../ycoding-ubuntu-alpha "$release"
cd ../ycoding-ubuntu-alpha
test "$(git rev-parse HEAD)" = "$release"
git status --short
```

The new worktree starts clean. In a later shell, return to `ycoding-ubuntu-alpha` rather than creating it again. If the tag is absent or ancestry differs, do not substitute another version. Compare the full ID with the release commit.

## Build from the checkout

For native development install [Rust via rustup](https://rustup.rs/) and Python 3.11 or newer. For Web and script checks install [Bun 1.4.5](https://bun.com/docs/installation) and Node.js 22. The toolchain references are the [Linux build image](../script/linux/Containerfile.builder), [test image](../script/linux/Containerfile.test) and [Bun pin](../.github/actions/install-bun/action.yml). Work from a fresh, nonpersonal account with no `.env` or production credentials. Building the first time needs network access, including native library downloads. An offline checkout alone is not an offline toolchain. Use the verified package above when disconnected.

```bash
sudo apt-get install -y build-essential cmake pkg-config perl protobuf-compiler libprotobuf-dev python3 procps openssl unzip zip xz-utils binutils
rustup toolchain install 1.100.1 --profile minimal --component rustfmt --component clippy
rustup override set 1.100.1
protoc --version
bun --version
node --version
bun install --frozen-lockfile
cargo fetch --locked
```

### ONNX Runtime for release builds and tests

The [lockfile](../Cargo.lock) pins `ort` and `ort-sys` to **2.0.0-rc.15**. This build needs the **ONNX Runtime 1.31.0** static CPU library for `x86_64-unknown-linux-gnu`, not a Python wheel, a macOS library or a GPU distribution. The locked crate's `build/download/dist.tsv` row for that target and `none` gives the URL and SHA-256 below. `cargo fetch` alone does not fetch this native archive. For a clean machine, prepare it while connected. On a disconnected host, transfer the archive intact and run the same checksum and extraction steps without `curl`. The Rust toolchain, registry inputs, JavaScript dependencies and any other native inputs must already be available for an offline build.

```bash
set -euo pipefail
ort=$(mktemp -d "$HOME/ycoding-ort.XXXXXXXX")
url=https://cdn.pyke.io/0/pyke:ort-rs/ms@1.31.0/x86_64-unknown-linux-gnu.tar.lzma2
sha=02aac0d3b4927026292088986d7a377c657c88761b1c068be217a67b35447678
curl --proto '=https' --proto-redir '=https' -fL -o "$ort/runtime.tar.lzma2" "$url"
printf '%s  %s\n' "$sha" "$ort/runtime.tar.lzma2" | sha256sum --check --strict -
xz --decompress --stdout --format=raw --lzma2=dict=64MiB "$ort/runtime.tar.lzma2" | tar -xf - -C "$ort"
test -s "$ort/libonnxruntime.a"
nm -g --defined-only "$ort/libonnxruntime.a" | awk '$NF == "OrtGetApiBase" {found=1} END {exit !found}'
export ORT_LIB_PATH="$ort"
unset ORT_PREFER_DYNAMIC_LINK ORT_LIB_LOCATION
printf 'ONNX Runtime library directory: %s\n' "$ORT_LIB_PATH"
```

Keep `ORT_LIB_PATH` exported for the release build **and** the checks below, including the history and quota comparisons. Restore it to the printed directory in new shells. Without it, a normal connected build can fetch and verify the same distribution. `CARGO_NET_OFFLINE=true`, `ORT_OFFLINE` or `ORT_SKIP_DOWNLOAD` can suppress that step even when a cache exists. If linking reports `undefined reference to OrtGetApiBase`, point `ORT_LIB_PATH` at the verified directory, not the archive filename, and repeat the failed build. A successful type check alone does not test linkage.

### Launch the source build

```bash
unset YCODING_VERSION YCODING_ANTIGRAVITY_CLIENT_ID YCODING_ANTIGRAVITY_CLIENT_SECRET YCODING_ANTIGRAVITY_USER_AGENT YCODING_ANTIGRAVITY_X_GOOG_API_CLIENT
test ! -e .env
YCODING_VERSION=0.4.3-alpha.3 YCODING_CHANNEL=latest cargo build --locked --release \
  -p ycoding-tui -p ycoding-runtime --bin ycoding-tui --bin ycoding-runtime --bin ycoding-chrome-host
target/release/ycoding-tui --version
target/release/ycoding-runtime --version
YCODING_DISABLE_MODELS_FETCH=true YCODING_DISABLE_AUTOUPDATE=1 target/release/ycoding-tui --standalone .
```

The paths above use Cargo's default target location in a fresh checkout. The source binary is `ycoding-tui`; packaging renames it to `ycoding-native`. Rebuilding the source is distinct from verifying the downloaded release bytes. Never copy a previous machine's build directory or credentials into this checkout.

## Verification still needed

These are starting points for the remaining work, **not passing results**. Record the exact revision, host, command, inputs, exit code, pass/fail/skip totals and output location for each run. Use new synthetic inputs and separate result directories outside the checkout. Do not connect a test to a personal account, real call, installed service or deployed relay. Check disk space before native builds and large fixtures. Do not clear shared build data, evidence or profiles to make space. Where a preservation hold applies, avoid tests that remove their own fixtures until a retained runner is available.

```bash
cargo fmt --all -- --check
python3 -B script/rust-workspace-check.py
bun run check:rust-notices
cargo clippy --locked -p ycoding-store -p ycoding-core -p ycoding-runtime -p ycoding-tui --all-targets -- -D warnings
cargo test --locked --no-fail-fast -p ycoding-tui --test pty_terminal --test decision_cli --test operator_peer
cargo test --locked --no-fail-fast -p ycoding-tui --bin ycoding-tui -- session::sheet_tests session::tool_pages::tests tool_page::tests
cargo test --locked -p ycoding-tui --bin ycoding-tui -- session::oracle::switch_session switcher::identity_tests::
cargo test --locked --no-fail-fast -p ycoding-core --test shell_lifetime --test sandbox_backend
cargo test --locked --no-fail-fast -p ycoding-ai --test cache_all_routes --test cache_and_request --test project_prefix
cargo test --locked --no-fail-fast -p ycoding-core --test prompt_cache --test prompt_prefix_stability --test meeting_runtime
cargo test --locked -p ycoding-core --lib -- resources::account_connectors::chatgpt::
cargo test --locked --no-fail-fast -p ycoding-runtime --test connector --test connector_liveness --test meeting_participant
bun test --cwd script ./release.test.ts ./release-archive.test.ts ./install.test.ts ./linux/proof.test.ts
bun run build:web
bun test --cwd apps/web ./src
bun test --cwd apps/web ./test
bun run lint
bun run typecheck
bun run check:cloudflare
```

Use an installed Linux Chrome or Chromium **152 or newer** as a non-root user. Do not use the macOS-only Chrome provisioning script on Ubuntu. The browser fixtures run locally; the [Web guide](../apps/web/AGENTS.md) lists the other suites.

```bash
export YCODING_WEB_CHROME="$(command -v google-chrome || command -v chromium)"
test -x "$YCODING_WEB_CHROME"
"$YCODING_WEB_CHROME" --version
bun test --cwd apps/web verify/reading-room.integration.test.ts -t 'Daedalus continuity'
bun test --cwd apps/web verify/web-faults-a.integration.test.ts verify/changes-route.integration.test.ts
```

| Remaining work | Portable starting point and evidence required |
| --- | --- |
| Terminal and Web presentation | [PTY lifecycle](../apps/tui/tests/pty_terminal.rs), [terminal render cases](../apps/tui/src/session/visual_fault_tests.rs) and [Web scenarios](../apps/web/verify/remote-fixture.tsx). Compare 140 terminal, 405 Web and 270 Mac variants against the approved designs. These 815 comparisons are separate from unit and integration test counts. The external capture driver and personal recordings are not included. |
| Package and lifecycle | [Archive checks](../script/release-archive.test.ts), [installer cases](../script/install.test.ts) and [Linux journey requirements](../script/linux/checks.json). Exercise startup, stop, restart, disconnect, sandbox refusal, a local synthetic turn, Undo and interrupted install recovery. Distinguish both distributions, real Linux kernels and emulation. A headless launch is not a complete lifecycle test. |
| History, decision engine and compaction | [History and decision matrix](./ubuntu-history-checks.md), including 1k, 10k and 100k synthetic messages, restart and independent comparisons. Record any missing, duplicated or reordered messages separately from timings. |
| Recall and reconnection | [Recall fixtures](../apps/core/tests/cue_recall_fixture_quality.rs), [history](../apps/runtime/tests/recall_history.rs) and [recovery rules](./runtime.md#restart-safety). Complete 600 Recall checks and 20 reconnects per client; preserve separate interruption and shutdown/restart results. |
| Connectors, caching and quota | Verify revocation before dispatch, the local provider/cache fixtures and the [paired relay measurements](../script/web-quota/README.md). Account-dependent operations and observed provider cache savings require separate authorized evidence. Local message counts are not production billing. |
| Mac only | Signed installation and rollback, native app capture, AppKit accessibility and Mac-specific timing and resource measurements need macOS. An Ubuntu result cannot substitute for them. |

The portable inputs are repository files, not private transcripts, stores, accounts, original run logs or machine-specific browser profiles. A failed, missing, blocked or unrun check stays in its own category. Keep old and new runs separate; repeat only failed or invalidated checks unless a fresh full suite is required.
