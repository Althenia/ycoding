# Measure Web relay traffic locally on Ubuntu

Run from a clean checkout of the candidate revision, not from a release archive of installed programs. No Cloudflare account, real model, existing YCoding home or deployment is required. This is a separate integration check, not a release step. The commands below prepare new working copies; they never alter the checked-out source. Keep the result directory local: it contains synthetic service credentials, browser profiles and local database state, not just the table.

## Inputs

The **after** side is the checkout's `HEAD` (for the Ubuntu handoff, `v0.4.3-alpha.2`). The **before** side is the same source with [the pre-pacing delta](./baseline.patch) applied in a fresh copy. This reproduces the twelve differing source files in the matched pair: four MoQ files, two protocol files, four runtime files, the shared browser transport and the relay core. Both keep the same surrounding fixes, including the reply recovery changes. Neither an older release nor an arbitrary copy of `main` is that baseline. Do not apply the delta to the candidate itself. If it fails to apply, stop: this fixture no longer describes that revision.

Use Ubuntu 24.04 x64, a non-root user with browser sandbox support, Bash, Git, Python 3.10+, Node 22, Bun 1.4.5, Rust 1.100.1 and Chrome or Chromium 152+ with its native dependencies. The native build uses the build tools in [the Linux builder](../linux/Containerfile.builder); use `build-essential`, `cmake`, `pkg-config`, `protobuf-compiler`, `libprotobuf-dev`, `perl`, `git`, `ca-certificates`, `curl`, `unzip`, `bubblewrap` and `ripgrep`. Dependency installation and compilation may need network access. The measurements use loopback only; run on an isolated host with external networking disabled after preparation if required. Do not run with a real account or a user profile. Keep the same compiler, browser, feature flags and build mode for both sides.

## Prepare both sides

In Bash at the repository root, set `YCODING_WEB_CHROME` to the absolute executable path for Chrome if it is not available as `google-chrome` or `chromium`. Use a private, writable scratch filesystem outside the checkout. Builds and results are retained. The example uses a fresh directory in the home directory.

```bash
set -eu -o pipefail
umask 077
export YCODING_WEB_CHROME="${YCODING_WEB_CHROME:-$(command -v google-chrome || command -v chromium)}"
"$YCODING_WEB_CHROME" --version
work=$(mktemp -d "$HOME/web-quota.XXXXXXXX")
revision=$(git rev-parse HEAD)
printf '%s\n' "$revision" > "$work/revision"
export BEFORE_TREE="$work/before" AFTER_TREE="$work/after"
export BEFORE_BIN="$BEFORE_TREE/target/release" AFTER_BIN="$AFTER_TREE/target/release"
export BEFORE_DIST="$BEFORE_TREE/apps/web/dist" AFTER_DIST="$AFTER_TREE/apps/web/dist"
mkdir "$BEFORE_TREE" "$AFTER_TREE"
git archive "$revision" | tar -xf - -C "$AFTER_TREE"
git archive "$revision" | tar -xf - -C "$BEFORE_TREE"
(cd "$BEFORE_TREE" && git apply --check script/web-quota/baseline.patch && git apply script/web-quota/baseline.patch)
for tree in "$BEFORE_TREE" "$AFTER_TREE"; do
  (
    cd "$tree"
    bun install --frozen-lockfile
    bun run --cwd apps/web build
    export CARGO_TARGET_DIR="$tree/target" YCODING_VERSION=0.4.3-alpha.2
    cargo build --locked --release -p ycoding-runtime --bin ycoding-runtime
    cargo build --locked --release -p ycoding-tui --bin ycoding-tui
    ln -s ycoding-tui target/release/ycoding
  )
done
```

## Launch and read the result

In the same shell, choose a new output directory outside the checkout, either input tree, both builds and both Web distributions. `--check` checks path layout and executability only. It does not launch any supplied program or write output. `--run` creates the directory exclusively, runs the two sides of each pair together, then the extra recovery and isolation checks. Allow about 90 minutes plus startup and any recovery waits. Both runs use the same seven 600-second windows. Each fixture uses a separate Vite cache and an OS-assigned inspector port, not a shared port 9229. A Worker startup failure leaves its `worker.err` and does not count as a measurement. The harness never removes output. A second invocation needs a new output name.

```bash
bash script/web-quota/harness/final.sh --check "$work/results"
bash script/web-quota/harness/final.sh --run "$work/results"
```

[The launcher](./harness/final.sh) writes `sources` (input digests), per-scenario logs, `windows.json` and `trace.jsonl` in the scenario directories, and `result.md`. Any subprocess failure or failed comparison gives a nonzero exit. [The measurement](./harness/measure.ts) starts fresh local runtimes, `cf dev`, synthetic accounts, isolated Chrome profiles and a scripted loopback provider. No external API credentials are inputs. A connection with no Session page, a visible idle page, a simulated hidden page, ten active turns, visible and hidden streams, and a stream interrupted 19 times are compared. Visibility is simulated, not operating-system suspension. HTTP requests, Worker invocations, Durable Object HTTP and alarms, inbound and outbound application messages, D1 rows and object SQL rows are distinct. The request estimate is HTTP plus alarms plus inbound application messages divided by 20. The primary browser's counts exclude the other test window. These are local measurements, not production billing, GB-seconds or model usage.

[The comparison](./harness/final-table.py) requires lower request estimates in every paired window, exact final stream text (18,000 numbered words at 30/s), all 19 close/reopen observations with ordered recovery within 45 seconds, and separate mid-stream reload, second-window and computer-return checks within five seconds. A transport drop needs an agent socket close or socket error, then an accepted WebSocket upgrade (101) and a fresh inbound agent message during that attempt. The socket error is reported separately. A new connection request alone is insufficient. It reports first-word and click latency samples, interrupted-link observations and synthetic account isolation. Review the timings and individual observations: a count reduction alone does not establish latency parity or real-network reliability. To read an existing run without starting programs use `python3 -B script/web-quota/harness/final-table.py "$work/results"`. To check only the offline launcher contract use `bun test --cwd script ./web-quota/harness/measure.test.ts`. Neither replaces the full Ubuntu comparison.
