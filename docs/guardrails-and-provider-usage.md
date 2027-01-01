# Guardrails, subagent permissions, and provider usage

This document specifies the operator-facing configuration and terminal behavior for Session guardrails, subagent shell permissions, and provider quota reporting.

## Agent and subagent permissions

Agent permissions remain an ordered rule list. A later matching rule overrides an earlier matching rule.

The named built-in agents (`GSD`, `architech`, `god`, `yangi`, `occam`, `omoikane`, `wittgenstein`, and `zeus`) explicitly allow `shell` for `*`. Their implementation and delegation instructions do not add a separate permission sandbox. A later configured rule or inherited parent deny still takes precedence. The read-only `BTW` advisor continues to require approval for shell commands.

Agent definition files are discovered from the global or project YCoding config directories:

- `~/.ycoding/config/agent/**/*.md`
- `~/.ycoding/config/agents/**/*.md`
- `.ycoding/agent/**/*.md`
- `.ycoding/agents/**/*.md`

The repository instruction file `AGENTS.md` is not an agent definition.

Example subagent:

```yaml
---
name: Build helper
description: Runs focused build and test commands
mode: subagent
permissions:
  - action: shell
    resource: "git status*"
    effect: allow
  - action: shell
    resource: "bun test*"
    effect: allow
  - action: shell
    resource: "*"
    effect: ask
---
Run focused implementation and verification tasks.
```

The same fields can be configured in `ycoding.json` or `ycoding.jsonc`:

```jsonc
{
  "agents": {
    "build-helper": {
      "mode": "subagent",
      "permissions": [
        { "action": "shell", "resource": "git status*", "effect": "allow" },
        { "action": "shell", "resource": "bun test*", "effect": "allow" },
        { "action": "shell", "resource": "*", "effect": "ask" }
      ]
    }
  }
}
```

A child Session also inherits deny rules from its parent permission ceiling. Child configuration cannot widen a parent denial.

Child model requests materialize the same Location-registered tool catalog as primary requests, filtered by the child's ordered permissions and inherited ceiling. An agent whose mode is `subagent` also receives final deny rules for `subagent` and `subagent_control` (`apps/core/src/session/instruction_assembly.rs:113-121`), so permissive rules for such an agent can enable shell and other registered tools without enabling nested orchestration. Other agents launched as children keep their own `subagent` rules, and nesting is bounded by the subagent depth limit.

## Session guardrails

Permissions decide whether an agent may attempt an action. Guardrails apply independently to the complete root Session family, including the parent Session, and all descendant subagents. YCoding enforces only the guardrail rules it loads from configuration; there is no built-in command classifier.

A live guardrail request is visible across the Session family, including in subagent chats. With Defer on, an unresolved request goes to Review without opening an interactive prompt. The guarded action remains blocked while independent work can continue.

Each autonomy category is `manual`, `approve_for_me` or `auto`, and changing one changes no other. Guardrails Auto approves every `ask` review deterministically, including custom-rule and invalid-configuration reviews, with or without defer; a `deny` rule still blocks. Guardrails Manual waits for a typed decision or, while defer is on, moves the review to the review box. Changing the root family to guardrails Auto settles its pending reviews once and withdraws its open guardrail review-box items with reason `autonomy`, without replaying actions. Goals add no permission or guardrail authority.

Deferred actions are not replayed; an approval covers one identical re-issued request. Human **Session guardrail review** offers, for every review:

- `Allow once`
- `Allow for this session`
- `Deny`

`Allow for this session` (`always`) applies to the reviewed rules across the root Session and its children, including after a restart. For a shell command it also binds the [command scope](../specs/session-guardrails.md#human-review). For example, approving `rg --files` can cover `rg -n name src` under the same rule, but not `cat file` or `rg name | sort`. A live approval settles matching pending commands too. A rule change can require a new review or block the command. Guardrail approval grants no tool permission. `once` covers only one attempt.

### Runtime configuration

```jsonc
{
  "guardrails": {
    "enabled": true,
    "max_concurrent_shells": 8,
    "shell_wait_seconds": 60,
    "max_concurrent_subagents": 8,
    "max_pending_reviews": 16
  }
}
```

Defaults are 8 running shells, 8 running subagents, and 16 pending reviews per root Session family. Reservations release after success, failure, cancellation, or interruption. A shell admitted while the family's shells are all running, including background shells, waits for a slot; released slots go to waiting shells in arrival order. Interrupting a waiting shell removes it from the queue without taking a slot. After `shell_wait_seconds` (default 60) the shell fails with `Shell limit reached: <running>/<limit> shells running in this session family (<tool call IDs>); waited <n>s. Wait for or stop a running shell, or raise guardrails.max_concurrent_shells.`, and the tool failure carries `reason: "capacity-exceeded"`. Subagents and reviews over their caps fail at once with the same form of message naming their setting.

`guardrails.enabled: false` turns off rule evaluation, including invalid-file reviews; the capacity caps still apply. Agent permissions remain independent. `guardrails` accepts only the keys shown above; an object with any other key, such as `decide_reviews`, `decide_hard_reviews`, or `hard_review_expiry_minutes`, fails closed to `{ "enabled": true }` with a `removed-keys` diagnostic.

### Default rules

On backend startup, and whenever the global config directory is initialized, YCoding creates the global `guardrails/` directory and each default rule file that is missing. It never modifies an existing file, so edits survive upgrades; a deleted default is recreated on the next start. To turn a default off, set `enabled: false` in its frontmatter.

| File | Decision | Matches shell commands containing |
| --- | --- | --- |
| `destructive-git.md` | `ask` | `git reset --hard`, `git clean -f` (also `-df`, `-xf`, `-xdf`, `-dxf`), `git checkout -- .`, `git restore` with `--worktree`, `git branch -D` |
| `force-push.md` | `ask` | `git push` with `--force` (including `--force-with-lease`) or `-f` |
| `destructive-sql.md` | `ask` | `drop table`, `drop database`, `drop schema`, `truncate `, `delete from`, in lowercase or uppercase |
| `home-root-deletion.md` | `deny` | `rm -rf` or `rm -fr` of exactly `/`, `~`, `~/`, `$HOME`, or `$HOME/` |
| `dangerous-removal.md` | `ask` | Recursive/force `rm` targeting variables (`$...`), parent/root/home globs (`/*`, `~/*`, `..*`), `find -delete`, `find -exec rm`, and `xargs rm` |
| `inline-script-execution.md` | `ask` | Dynamic or inline script evaluation (`eval`, `sh -c`, `bash -c`, `zsh -c`, `dash -c`, `ksh -c`, `python -c`, `python3 -c`, `node -e`, `perl -e`, `ruby -e`, pipe to `sh`/`bash`/`zsh`) |
| `shell-substitution-and-redirection.md` | `ask` | Process substitution (`<(...)`, `>(...)`), `/dev/tcp/*` or `/dev/udp/*` network redirects, and background `&` execution |
| `privilege-and-system-mutation.md` | `ask` | Privilege escalation (`sudo`, `doas`, `pkexec`, `su`) and system-level mutations (`chmod 777`, `chown -R`, `dd ... of=/dev/`, `mkfs`, `fdisk`, `diskutil erase`, `shutdown`, `reboot`, `kill -9 -1`, `killall`) |
| `remote-code-and-exfiltration.md` | `ask` | Piping `curl`/`wget` into a shell or interpreter, `curl` file uploads (`-d @`, `--data@`, `-F @`, `-T`), `scp`, remote `rsync`, `nc`, `ncat` |
| `dangerous-sed.md` | `ask` | In-place `sed -i` mutations |

In `manual` mode, every matching `ask` rule (default or custom) prompts the user in the decision dock (or review box when defer is on). In `approve_for_me` mode, the hidden `decision` reviewer model evaluates matching default and custom `ask` reviews using `SessionDecisionContext` and bounded read-only workspace inspection tools (`inspect_read`, `inspect_list`, `inspect_search`), approving once only when confident (`>= 0.6`) and escalating fail-closed to the user on risk or uncertainty. In `auto` mode, every `ask` review (default, custom, or invalid configuration) approves automatically regardless of defer while `deny` rules block in every mode.

Each Git and deletion pattern also has a `* `-prefixed form, so the command still matches after `cd dir &&` or another chained command. These rules cover policy that neither the shell sandbox nor approvals provide. They match command text with the permission wildcard; they are not a shell interpreter, so aliases, scripts, `git -C <dir>`, quoting variants, globs such as `/*`, and mixed-case SQL on macOS and Linux are not recognized.

### Custom guardrails

Custom files are direct Markdown children, not a recursive tree:

```text
<global YCoding config>/guardrails/*.md
<repository Config.Directory>/guardrails/*.md
```

Every discovered repository `Config.Directory` contributes a source layer. The nearest repository directory is evaluated first, then broader repository directories, then the global config directory with the default rules. The first source layer that matches decides; an action that no rule matches is allowed. Within one source layer, rules sort by descending numeric `priority`, then deterministic lexical file path and rule ID.

Each enabled file defines one rule in YAML frontmatter. The Markdown body is operator-facing explanation and is not injected into the model prompt.

```yaml
---
id: protect-production
enabled: true
decision: ask
actions:
  - shell
resources:
  - "kubectl * -n production*"
  - "terraform apply*"
reason: Production infrastructure modification
priority: 100
---
Confirm the target account, cluster, namespace, and proposed change before approving.
```

Fields:

| Field | Required | Meaning |
| --- | --- | --- |
| `id` | yes | Stable rule identifier. |
| `enabled` | no | Defaults to `true`. A disabled file is ignored. |
| `decision` | yes | `allow`, `ask`, or `deny`. Any other value, including `hard_review`, makes the file invalid. |
| `actions` | yes | Non-empty action pattern list. |
| `resources` | yes | Non-empty resource pattern list. |
| `reason` | yes | Operator-facing reason. |
| `priority` | no | Integer, default `0`; higher values sort first within the same source layer. |

An enabled invalid file is reported in guardrail status. It fails mutation actions closed with a review (`configuration.invalid`) while preserving the source layer's priority; read-only actions remain available, and a valid matching deny in that layer remains a deny. Neither `once` nor `always` can bypass a deny.

The Session sidebar displays the custom-rule count, approvals, blocked actions, family counters, and invalid-file count. It does not display raw rule files or command history.

### Workspace and user configuration

Place a workspace rule in `.ycoding/guardrails/<rule-name>.md` under the project you open in YCoding. Place a user rule in `~/.ycoding/config/guardrails/<rule-name>.md` with the default configuration location, or under `guardrails/` in the configured global YCoding directory. Use one rule per file; nested directories are not scanned. See [configuration discovery](./configuration.md#runtime-configuration-discovery-and-precedence) for global-directory overrides.

Workspace files can be reviewed and versioned with the repository. User files provide personal defaults across projects; they are not an organization-wide enforcement boundary. The source-layer order above means a matching nearer workspace rule takes precedence over a user rule, including a default rule. A high numeric `priority` changes ordering within its source layer, not across layers. Do not put credentials, account tokens, or private resource inventories in rule files.

After changing a rule, inspect the Session guardrail sidebar for invalid files and check the next matching review before relying on the policy. A rule matches the action and resource strings presented by the tool; it is not an operating-system sandbox or a cloud authorization policy.

### AWS example: deny destructive resource operations

Save this as `.ycoding/guardrails/protect-aws-resources.md` for a workspace, or in the user guardrail directory for a personal default. It deliberately denies the listed operations rather than approving them automatically:

```yaml
---
id: protect-aws-resources
enabled: true
decision: deny
actions:
  - shell
resources:
  - "*aws *s3 rb *"
  - "*aws *s3 rm *--recursive*"
  - "*aws *s3api delete-bucket*"
  - "*aws *cloudformation delete-stack*"
  - "*aws *ec2 terminate-instances*"
  - "*aws *rds delete-db-instance*"
  - "*aws *rds delete-db-cluster*"
  - "*aws *dynamodb delete-table*"
reason: Destructive AWS resource operation is not permitted by this rule
priority: 100
---
Use a separately reviewed operations procedure. Confirm the AWS account,
region, exact resource identifiers, dependencies, backups, and recovery plan.
```

Examples matched by this rule include `aws s3 rb s3://example-protected-bucket --force`, `aws --profile example-admin cloudformation delete-stack --stack-name example-stack`, and `aws ec2 terminate-instances --instance-ids i-0123456789abcdef0`. These are matching examples, not commands to run for validation. Read-only commands such as `aws sts get-caller-identity` and `aws ec2 describe-instances` do not match this rule.

The patterns inspect shell command text, not the contents of scripts, SDK calls, aliases, or every equivalent arrangement of AWS options. They do not cover all AWS services or non-shell tools. Add rules for the actual actions/resources your tools expose, and enforce cloud-side least privilege with AWS IAM and, where applicable, organization service control policies. YCoding guardrails do not replace those controls. Use synthetic matcher tests rather than deleting real cloud resources to test a rule.

### Guardrail approval notification

If a review is still pending at the 500 ms checkpoint, the terminal can send **Guardrail approval needed**. **Status only** is the default. **Include text** may add the matching Session title. The [terminal alert settings](./configuration.md#clitui-configuration) control whether the alert sounds and whether the unfocused terminal receives a notification. Resolving the review first suppresses the alert.

## Provider usage

The provider-usage service is read-only and best effort. Standard reads serve the prepared publication. `refresh: true` requests preparation without bypassing the [configured provider interval](./configuration.md#provider-usage-reporting). The background worker checks loaded Locations even when Usage is closed; its 60-second maintenance wake is not the provider fetch interval. Published snapshots (`provider_quota_snapshot`) and available window samples (`provider_quota_sample`, excluding `local_spend`, `unsupported`, and email-shaped profiles) are persisted in redb and staged into the DuckDB analytics mirror so startup hydrates the trailing one-hour forecast window (bounded to 2048 recent samples). A refresh failure never blocks Session startup or model execution, and the last valid snapshot stays readable as `stale` until revoked or expired.

The Session footer's **usage** action and `<leader>Shift+U` open the dedicated Usage screen; `<leader>u` remains Undo. Escape or **back** returns to the Session with its draft intact, and `r` or **refresh** reloads statistics and quotas. It is not a command-palette item. Overview, Models, Daily, Hourly, Monthly, Sessions, Projects, Stats, and Agents show retained usage across all Sessions in the local backend. The Usage view renders provider-reported quotas, with one section per available configured provider in the current Location, including connected providers not selected by any Session. A provider with several stored credential profiles renders one section per profile, named by its stored profile name. YCoding local Today spend sections appear after all provider quota sections. Account-level percentages are never combined. Backend statistics describe retained records, not complete historical invoices. See [runtime report controls](./runtime.md#telemetry).

Usage reports distinguish no token evidence from partial coverage and an explicitly reported zero. Scope totals include retained data; a historical recorded estimate can still appear when its token coverage is unknown. Missing or partial token telemetry cannot create a new price, even on a zero-rate model. See [Usage statistics](./runtime.md#usage-statistics-prompt-costs-and-forecasts).

```text
Provider Usage
Claude Max  live
Session       ███████░░░ 68% used
All models    ██░░░░░░░░ 24% used
Extra usage   $38.00 left
Codex Pro  app-server
Weekly        ███░░░░░░░ 31% used
Spark weekly  █░░░░░░░░░ 7% used
```

Percentage windows show stable ten-cell progress bars, reset times, freshness, and source stability. Claude Pro/Max and ChatGPT Plus/Pro are included in the safe provider label only when the account source reports the tier; YCoding does not infer a tier from missing quota categories. Claude session, all-model, model-specific, and extra-usage windows and Codex weekly, Spark, credit, and additional named windows render only when reported. Percentages below 70% use normal styling, 70–89% use warning styling, and 90% or above use error styling. Providers without a supported quota path or usable credential are hidden. Unauthorized and failed providers remain visible with their status and safe message. A failed request retains a prior snapshot as stale and surfaces a partial-refresh warning.

Named quota profiles remain visible even when only one profile is configured. Local quota alerts name the provider, profile, and affected window; remote notifications keep generic copy. The Usage view lists accounts independently of the Session's selected model. The single-provider usage API defaults to the provider's active profile, not the Session's bound profile. Compare the named account and each relevant window: an exhausted Claude subscription or model window blocks requests even when another account or window has capacity. A rejected unified response remains exhausted until its reported reset or a later response for that window; a best-effort OAuth poll cannot clear it.

### Quota evidence and next steps

The prepared quota forecast shows each provider and window separately. A carried Claude response window keeps its own source and observation time even when a later response reports a different window or the snapshot also contains OAuth data. A bound, exhausted Claude response window remains **Exhausted** until its reported reset; it does not show a forecast ETA or pace verdict. The details advise waiting for the reported reset, or checking the provider's quota or balance before retrying when exhaustion has no reported reset.

An **Estimated** run-out or a whole-window pace verdict is a projection, not proof of a rejected request. Allow for changes in consumption and check current quota before relying on an estimate. Stale, unbound, or insufficient history cannot establish an account-specific forecast. A local CLI snapshot with unknown account provenance is not attributed to a saved profile. These reads and recommendations do not select profiles, change fallback order, or authorize paid routes.

To diagnose a stopped request, compare the Session's typed failure with the matching provider, profile, and window in Usage. A `provider.quota` failure reports quota exhaustion from that request. A rate limit, interrupted stream, user cancellation, or runtime restart is not quota evidence by itself. [Model incidents](../specs/model-incidents.md) record fallback transitions and their reason; a transition alone does not prove the target was dispatched or succeeded. A route using a provider-managed agent can omit quota and interruption details that its client does not report.

Operational counts separate completed refresh attempts from reads, and the settlement of actually dispatched fallback requests from their routing decision. Fallbacks initiated by `provider.quota` are counted separately from other causes. Counts carry a fixed outcome, including cancellation for a cancelled fallback, and no Session, model, account, or request key. They do not reconstruct outcomes lost to a runtime crash.

Unknown quota values render as `Not reported`; unreported report values render as `Unknown` rather than a bare placeholder, and an empty activity period reads `No usage yet`. Displayed report costs are catalog/provider estimates, not provider bills; missing prices remain unreported and never become a bare `$0.00` (a partial cost shows its known subtotal qualified `incomplete`, `$0.00 · incomplete` when nothing is priced), and aggregates include cost and provenance when any request is priced.

### Sources


| Provider | Source | Stability |
| --- | --- | --- |
| OpenRouter | Current-key spend, optional account credits and balance with the configured key, capped-key limit | stable provider API |
| OpenAI API | Organization usage and cost endpoints for an explicitly marked admin credential | stable provider API |
| Claude subscription | Unified response headers from normal Claude Code requests | observed live state |
| Claude subscription | OAuth usage snapshot for cold start and model-specific buckets | best-effort provider-internal API |
| Codex / Spark | Configured Codex app-server `account/rateLimits/read` | official local client contract |
| Codex / Spark | ChatGPT OAuth backend usage fallback | best-effort provider-internal API |
| Antigravity (ACP route) | Signed-in official CLI `agy usage --json`, run by the refresh worker only | official local client contract |
| Grok subscription | None: xAI publishes no subscription allowance or rate-limit source, so quota stays unreported; per-request token usage comes from the response `usage` | unreported |
| YCoding local Today spend | Retained priced provider requests for available Claude and OpenAI/Codex providers; separate from account quotas and credential profiles | stable local Session records |

Provider results are cached by provider and credential identity. Credentials, account email addresses, key fragments, OAuth tokens, and provider response bodies are not returned through Protocol or rendered in the Usage screen.

### Codex app-server configuration

The optional local Codex app-server runs only when configured globally at startup. Its snapshot is separate from stored ChatGPT OAuth profiles. It never substitutes for a named profile's quota.

```jsonc
{
  "provider_usage": {
    "codex_app_server": {
      "command": "/usr/local/bin/codex",
      "args": ["app-server", "--stdio"],
      "cwd": "/workspace",
      "timeout_ms": 5000
    }
  }
}
```

YCoding executes the command directly with the configured argument array; it does not invoke a shell. Request timeouts are bounded between 100 milliseconds and 30 seconds, response buffering is capped at 1 MiB, and the child process is terminated after the snapshot attempt.

The client performs the app-server sequence `initialize`, `initialized`, then `account/rateLimits/read` (with `excludeResetCreditDetails: true`). When the default and by-ID views report the same window, the client shows one window. Durations come from the report. Additional returned limit IDs are preserved. Spark and future named lanes render separately instead of being collapsed into the general Codex row. Stored ChatGPT OAuth usage inquiries send `OAI-Product-Sku: CODEX` and `originator` (defaulting to `Codex Desktop` unless `CODEX_INTERNAL_ORIGINATOR_OVERRIDE` is set).

## Public API

Session guardrails use these v5 operations:

```text
session.guardrail.status          sessionID
session.guardrail.request.list    sessionID
session.guardrail.request.reply   sessionID, requestID, payload { reply }
```

The reply body uses the public union `once | always | reject`; `always` records the reviewed rule IDs and any shell command scope for the root Session family.

Provider usage uses these v5 operations:

```text
providerUsage.list
providerUsage.get                 providerID
providerUsage.forecast            localScope
```

`list` and `get` accept the query field `refresh: true` and an optional Location. The list enumerates the current Location's available configured providers independently of Session/model selection, respecting disabled providers and provider policy. Provider refreshes run independently with concurrency bounded to four. The operations return normalized snapshots; provider authentication or refresh failures are represented by each snapshot's status rather than discarding other providers or failing coding Sessions. `forecast` only reads the prepared publication; `localScope` selects the scope of local consumption rates, not a different account quota inventory.
