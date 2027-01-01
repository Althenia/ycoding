# <img src="assets/brand/ycoding-icon-192.png" width="40" height="40" align="absmiddle" alt=""> YCoding

[![Releases](https://img.shields.io/github/v/release/Althenia/ycoding?style=flat&color=67D7A4)](https://github.com/Althenia/ycoding/releases)
[![License: AGPL-3.0-only](https://img.shields.io/badge/license-AGPL--3.0--only-blue)](./LICENSE)
[![Docs](https://img.shields.io/badge/docs-ycoding.althenia.app-67D7A4)](https://ycoding.althenia.app/docs)

**A terminal-first coding agent that runs on your own machine.** One local runtime owns your Sessions, your repository access, your tools and every model request. The terminal, the macOS app and the browser are clients of that runtime.

<p align="center">
  <img src="./assets/showcase/ycoding-showcase.png" alt="YCoding: one local runtime, four ways in. Overlapping captures show the Terminal and macOS Boards, plus web and phone Focus with glowing composers." width="900">
</p>

## Principles

Five rules hold YCoding together:

1. One authoritative runtime. Clients and the relay hold no canonical state and execute nothing.
2. Event-driven clients. A client sends an operation and renders what the runtime's event feed returns.
3. Durable evidence and explicit recovery. Outcomes are stored events. After a restart the runtime settles interrupted work as failed or lost; it never replays a provider request or a tool call.
4. Least authority. Guidance, recalled text and prompt wording grant nothing. Only permission rules, guardrail decisions and explicit replies do.
5. Four separate records: what happened (Session history), what was learned (OKF memory), what belongs in this request (Recall), and what should be done differently next time (Harness²). Each has its own owner and storage, and none writes into another.

## Who it is for

YCoding is for developers who want an agent that works in their own checkout with their own provider accounts, and who want to decide what it may do without asking.

- Sessions are durable. History, pending prompts, todos and subagents survive a restart, and any client can reopen them.
- Authority is explicit. Permissions, guardrails and automatic answers are three separate settings, and a configured permission deny wins in every permission mode.
- Work can be delegated. Subagents run as background child Sessions, and Projects coordinate several root Sessions under one Master.
- Knowledge is kept apart from transcripts. Repository memory is linked Markdown that the agent writes on purpose and the runtime recalls with a receipt.
- [Meetings](./docs/meeting-intelligence.md) lets you compare a recorded discussion with specific lines of code or tests. Capture a tab or supported system audio, use a visible Google Meet participant, or [import a recording with YMinutes](./docs/meeting-intelligence.md#yminutes-setup). Private work stays out of room speech.
- Customize YCoding with agents, commands, skills, guardrail rules, process extensions and MCP servers. Load [MCP skills](./docs/repository-resources.md#loading-an-mcp-skill) by catalog ID or by server name and full `SKILL.md` URI.

## Quick start

**Apple Silicon:** [0.5.0-alpha.8](./docs/releases/v0.5.0-alpha.8.md) is an opt-in pre-release of the terminal, runtime and Mac app. The stable installer below does not select it.

**Apple Silicon:** the stable installer needs `curl`, `tar`, and `shasum` or `sha256sum`.

```sh
curl -fsSL https://ycoding.althenia.app/install.sh | sh
```

The installer verifies both archives from one release. It puts `YCoding Desktop.app` in `~/Applications` and `ycoding` and `ycoding-runtime` in `~/.ycoding/bin`. To skip Desktop, use `curl -fsSL https://ycoding.althenia.app/install.sh | sh -s -- --cli-only`. Follow the PATH instructions it prints, then open a new terminal in your project:

```sh
ycoding
```

Type `/connect` in the composer to add a provider profile, then describe your task. Useful next steps:

| Do this | With |
| --- | --- |
| Reopen the most recent Session in this folder | `ycoding --continue` |
| List available models and their reasoning variants | `ycoding api model.list` |
| Choose how much the agent may do on its own | `/always-ask`, `/approve-for-me`, `/auto`, `/sandbox` |
| Give the Session a goal to keep working toward | `/goal <objective>` |
| See what is waiting for a decision, from any shell | `ycoding decision list` |
| Start, stop or inspect the background runtime | `ycoding service status` |
| Take the prompts, agents and commands of a new release | `ycoding config update --check`, then `ycoding config update` |

`ycoding --help` lists every option. See [installation](https://ycoding.althenia.app/docs/installation) for version selection and signature checks.

To try the Mac alpha, quit YCoding, run `ycoding service stop` and [back up the closed store](./docs/configuration.md#core-store-downgrade) with your current programs. Versions before alpha.1 cannot read the upgraded store. From a managed alpha.1 through alpha.7 installation, run `ycoding update --version 0.5.0-alpha.8`. For a new installation, use the tagged installer:

```sh
curl -fsSL https://raw.githubusercontent.com/Althenia/ycoding/v0.5.0-alpha.8/script/install.sh | YCODING_VERSION=0.5.0-alpha.8 sh
```

**Linux x64:** use [0.4.3-alpha.3](./docs/releases/v0.4.3-alpha.3.md) and the [Ubuntu guide](./docs/ubuntu.md). Neither the stable installer nor the Mac alpha above provides a Linux download.

On Linux x64 the installer puts the terminal, the runtime and the Chrome host in `~/.ycoding/bin`; there is no Desktop app. It needs a processor with AVX and glibc 2.38 or newer (Ubuntu 24.04, Debian 13); the installer and `ycoding update` stop before changing anything on a processor without AVX, on an older glibc and on musl. Sandboxed commands also need [bubblewrap](https://github.com/containers/bubblewrap): `sudo apt install bubblewrap`. Without it, or where the system forbids unprivileged user namespaces (the default on Ubuntu 23.10 and newer, `sysctl kernel.apparmor_restrict_unprivileged_userns`), a sandboxed command does not run and reports why. If interrupted, repeat the same command. Do not open the upgraded store with an older version. To remove it, run `ycoding service stop`, then delete `~/.ycoding/bin` and `~/.config/google-chrome/NativeMessagingHosts/com.ycoding.extension.json` (`chromium` in place of `google-chrome` for Chromium). Configuration and Sessions under `~/.ycoding` stay.

For an interrupted combined Mac update, see [recovering the terminal and Desktop](./docs/configuration.md#interrupted-mac-updates).

If Chrome can’t find the native host after an update, open Chrome once and run `sh install.sh --repair-chrome-host` with the current downloaded installer. This restores missing registrations without reinstalling YCoding or restarting the service. Reload the unpacked extension and choose **Connect**.

Desktop starts its own private runtime or attaches to the shared one. Use **Settings → Updates** in Desktop to update Desktop, the terminal and the runtime together. Both archives are also available from [GitHub Releases](https://github.com/Althenia/ycoding/releases). To use a browser or phone, sign in to the [remote workspace](https://ycoding.althenia.app/remote/) and turn on **Remote connection** in the terminal's command palette on an enrolled machine.

> [!WARNING]
> While a machine's remote connection is on, the signed-in owner can reach every existing and future Session on that machine. Connect only machines and accounts you trust.

### Find a conversation or a tool

In the terminal, press F2 or Ctrl+P to find a screen. F3 opens Chat, F4 Board, F5 Timeline and F6 Meetings. Choosing a meeting source does not start a recording.

### Check a meeting against the project

Open a project Session and choose **Meetings**. In [engineering review](./docs/meeting-intelligence.md#engineering-review), open a saved meeting and select the files or line ranges that answer your question. Follow a finding back to the timed evidence and the project excerpt. Confirming the finding does not start work. Review its acceptance criteria, then draft a linked Session or explicitly start implementation.

### Compare two test runs

In Web or Desktop, choose a failed check on the Board. Inspect its output and linked changes in Focus, then locate the same attempt in Timeline. Compare it with a prior success and attach both to your draft. You can remove either reference and edit your question before pressing **Send**. Inspecting the results never reruns the test.

### Give a Project ongoing work

Open **Projects**, choose a Project and tell its Master what you want and how to check it. For example: “Every hour, check the documentation links and report any broken targets with their source files.” For a one-time result, leave out the interval. For a standing responsibility, ask for a recheck after successful Board work.

Ask in the same chat what’s due or blocked. To revisit a closed item, give the Master its work ID and ask what evidence it checked. You can change priorities or stop tracking an item. If you also want running work stopped, say so explicitly. The runtime must be running to follow up. Missed intervals count as one check. Interrupting the Master pauses the Project across restarts until you message it again.

### Talk to a Session

Choose Gemini Live or OpenAI Realtime in a Session’s voice controls and start explicitly. On macOS use `/voice` in the terminal or open Voice in Desktop. In Remote, allow microphone access when prompted. [Configure the provider API key on the runtime](./docs/configuration.md#conversational-voice-providers), not in the browser. The selected provider receives microphone audio. You can keep talking while the Session works; interrupting playback or ending voice leaves admitted work alone.

## How it fits together

```text
 terminal (TUI)   macOS app   ycoding api / decision / mcp     browser / phone
        \             |                 /                            |
         \            |                /                     relay (forwards frames,
          v           v               v                      runs nothing)
        +-----------------------------------+                       |
        |          ycoding-runtime          | <---------------------+
        |   admit prompt -> run Session     |
        |   assemble request -> provider    |----> model provider (inference)
        |   check permission + guardrail    |
        |   run tool -> record outcome      |
        +-----------------+-----------------+
                          |
                  core.redb (durable events and messages)
                          |
                event feed -> every client
```

- The runtime is Rust on `compio` (thread-per-core `CorePool` with `io_uring`/epoll fusion on Linux, `kqueue` on macOS, and IOCP on Windows) with incrementally maintained projections (`SessionIndex`, staged usage/analytics views) backed by `core.redb`. The terminal client renders through iocraft on its own terminal backend (Kitty graphics for images, native clipboard through arboard), the macOS app uses GPUI, and the browser workspace is SolidJS built with Vite. All of them speak the same v5 protocol through `ycoding-client` or the browser bindings in `apps/shared`.
- Local clients reach the runtime over MoQ on WebTransport. The browser reaches it through the relay, over MoQ on a WebSocket in both legs. The relay forwards requests and events and holds no repository, tool or model authority.
- Bun builds, tests and bundles the TypeScript parts (web, relay Worker, extensions, release scripts). It runs no Session, tool or model request.
- A ChatGPT Dot reaches the same runtime through the native Dots connector, a path separate from the local client connection and the relay.

[Architecture](./docs/architecture.md) has the component map, the ownership table and step-by-step traces of a prompt, a tool approval, a recall receipt and a reconnect.

## Documentation

For users, on the public site:

- [Getting started](https://ycoding.althenia.app/docs/getting-started) and [quickstart](https://ycoding.althenia.app/docs/quickstart)
- [Working in the terminal](https://ycoding.althenia.app/docs/usage/tui) and the [remote workspace](https://ycoding.althenia.app/docs/usage/remote)
- [Troubleshooting](https://ycoding.althenia.app/docs/troubleshooting) and the [changelog](https://ycoding.althenia.app/changelog)

For contributors and operators, in this repository:

| Page | Covers |
| --- | --- |
| [Architecture](./docs/architecture.md) | Components, transports, events, storage, recovery, execution ownership, and the four traces |
| [Runtime](./docs/runtime.md) | Session, autonomy, subagent, Project and transcript behavior |
| [Configuration](./docs/configuration.md) | Runtime, terminal, provider, MCP and permission settings |
| [Guardrails](./docs/guardrails-and-provider-usage.md) | Permission rules, custom guardrail files, provider quota sources |
| [Memory](./docs/memory.md) | OKF v0.3 repository memory and shared knowledge |
| [Cue & Recall](./docs/cue-retrieval.md) | How skills and memories are selected for a request, and recall receipts |
| [Harness²](./docs/harness.md) | Lessons, first-pass checks and separately enabled experiments |
| [Features and Learning](./docs/runtime.md#features-and-learning) | Inspect coverage and distinguish activity from verified results |
| [Subscription media](./docs/repository-resources.md#subscription-media-tools) | Image generation, video jobs, Session attachments and local export |
| [Glossary](./docs/glossary.md) | One definition per term |
| [Documentation index](./docs/README.md) | Every page and its job |

To change the code, read [CONTRIBUTING.md](./CONTRIBUTING.md). Coding agents also read [AGENTS.md](./AGENTS.md). Report vulnerabilities as described in [SECURITY.md](./SECURITY.md).

## Build from source

With the Rust toolchain named in [`Cargo.toml`](./Cargo.toml) and `protoc` installed:

```sh
cargo build --locked -p ycoding-tui -p ycoding-runtime
```

The two executables land in `target/debug`. `ycoding-tui` starts the `ycoding-runtime` next to it. Build the web app with `bun run build:web`.

## Shared Rust compile cache

Local builds and GitHub Actions share compiled crates through [`sccache`](https://github.com/mozilla/sccache) 0.21.0 and the private Cloudflare R2 bucket `ycoding-rust-cache`. Objects expire 30 days after creation. Entries are keyed by compiler version, target, flags and sources, so only macOS ARM64 builds with the same Rust `1.100.1` toolchain reuse each other's output.

### Local setup

Ask the repository owner for the R2 endpoint and a read-write access key pair. Credentials stay in `~/.aws/credentials` (profile `ycoding-r2`, mode `0600`) and never enter the repository.

```sh
export SCCACHE_R2_ENDPOINT=https://<account-id>.r2.cloudflarestorage.com
export SCCACHE_R2_ACCESS_KEY_ID=<access key id>
bash script/sccache-setup.sh   # prompts for the secret access key
```

The script is idempotent. It installs `sccache` with Homebrew when missing, writes the `sccache` configuration, replaces the `ycoding-r2` credentials profile, writes `~/.cargo/sccache.toml` (`rustc-wrapper = "sccache"`, `incremental = false`, `SCCACHE_SKIP_CACHE_CHECK=1`) and adds `include = ["sccache.toml"]` to `~/.cargo/config.toml`. Incremental compilation is off because `sccache` cannot cache it. To stop using the cache, remove that `include` line. Every local build then writes its compiled crates to R2, and the macOS runners read them.

### Warm the cache before a release

`sccache` hashes the compile's working directory and every `CARGO_*` variable, so a cache hit across machines needs the same release profile, `CARGO_INCREMENTAL`, `CARGO_HOME` and base directories. The checkout is deliberately not a base directory: the vendored `openssl-src` builder compiles its checkout path into the build, so an entry built in one checkout would point another checkout's OpenSSL build at a missing source tree. Third-party crates are shared across machines; workspace crates are reused only within one checkout path. `bash script/sccache-warm.sh` builds the release runtime, Chrome host and TUI with the settings `release.yml` uses for packaging (`CARGO_PROFILE_RELEASE_OPT_LEVEL=1`, `CARGO_PROFILE_RELEASE_LTO=false`, `CARGO_PROFILE_RELEASE_CODEGEN_UNITS=256`, `SCCACHE_BASEDIRS` set to the Cargo registry sources and the rustup home) and prints the hit and miss counts. It writes to the shared Cargo target directory and installs nothing, so it never touches `~/.ycoding/bin` or a running Session. Pass `--desktop` to also build the Desktop launcher. Run it on the commit you are about to tag, then push the tag. Rust hits in the release job's "Report sccache statistics" step confirm the keys match.

### CI behavior

`.github/actions/setup-rust` enables `sccache` only when the job passes the R2 endpoint and a key pair, so forks and runs without secrets compile normally. Jobs that run test code (`test.yml`, release verification) use a bucket-scoped read-only token and `SCCACHE_S3_RW_MODE=READ_ONLY`. The Apple Silicon release build uses the read-write token. Actions caches hold only the Cargo registry, never `target`. A missing or unreachable bucket costs cache misses, not failed builds.

### Statistics and troubleshooting

- `sccache --show-stats` prints requests, hits, misses, read and write errors, and the cache location (`s3, name: ycoding-rust-cache`). Each CI job appends the same output to its summary.
- A `Cache location` of `Local disk` means the S3 configuration was not read. Check the `sccache` config path (`~/Library/Application Support/Mozilla.sccache/config`) and restart with `sccache --stop-server`.
- Read and write errors that equal the miss count mean invalid credentials or an unreachable endpoint. Builds still succeed. Re-run the setup script with valid values.
- Use `SCCACHE_LOG=debug SCCACHE_NO_DAEMON=1 sccache --start-server` for server diagnostics.
- `cf r2 buckets metrics ycoding-rust-cache` reports stored bytes and operations. R2 Standard storage costs $0.015 per GB-month after the first 10 GB, and reads and writes within the free tier cost nothing.

## License

YCoding is licensed under the GNU Affero General Public License, version 3 only (AGPL-3.0-only). See [LICENSE](./LICENSE) for the full text and [NOTICE](./NOTICE) for the upstream MIT notice it retains.
