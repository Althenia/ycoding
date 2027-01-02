import { describe, expect, test } from "bun:test"
import { DOC_GROUPS, DOC_INDEX, DOC_PAGES, PUBLIC_DOC_PATHS, docsByGroup, findDocPage, sectionId, slugifyHeading } from "./registry"

// Canonical public routes from the approved information architecture.
const APPROVED_DOC_ROUTES = [
  "/docs/getting-started",
  "/docs/installation",
  "/docs/quickstart",
  "/docs/usage",
  "/docs/usage/tui",
  "/docs/usage/cli",
  "/docs/usage/remote",
  "/docs/usage/sessions",
  "/docs/configuration",
  "/docs/configuration/agents",
  "/docs/configuration/models",
  "/docs/configuration/providers",
  "/docs/configuration/plugins",
  "/docs/configuration/mcp",
  "/docs/configuration/goal",
  "/docs/configuration/autonomous",
  "/docs/configuration/guardrails",
  "/docs/configuration/notifications",
  "/docs/configuration/permissions",
  "/docs/configuration/tools",
  "/docs/configuration/appearance",
  "/docs/troubleshooting",
] as const

// Engineering documents that must never be published as public pages.
const INTERNAL_DOC_SLUGS = [
  "architecture",
  "runtime",
  "repository-resources",
  "provider-efficiency",
  "computer-use",
  "browser-extension",
  "memory",
  "guardrails-and-provider-usage",
  "ycoding-migration",
  "tui-redesign-backlog",
  "okf",
  "releases",
  "README",
] as const

describe("public docs allowlist", () => {
  test("documents indefinite required answers without advertising a question expiry setting", () => {
    const page = JSON.stringify(findDocPage("configuration"))
    expect(page.includes("question_timeout_seconds")).toBe(false)
    expect(page.includes("no elapsed-time expiry")).toBe(true)
    expect(page.includes("not restored after a server restart")).toBe(true)
  })

  test("usage guidance distinguishes measured rates, causal costs, retained coverage and quota warm-up", () => {
    const section = findDocPage("usage/sessions")?.sections.find((section) => section.heading === "Usage, prompt costs, and forecasts")
    const text = section?.blocks.flatMap((block) => block.kind === "paragraph" || block.kind === "callout" ? [block.text] : []).join(" ") ?? ""
    for (const required of ["provider default at request time", "selected effort", "median and p90", "Weighted throughput", "≈", "already-started requests keep their owner", "inclusive rows overlap", "Missing prices", "one-hour horizon", "15-minute half-life", "No increase observed does not mean unlimited"])
      expect(text).toContain(required)
    expect(text).not.toMatch(/usage_anchor|usageAnchor|session_provider_request|credential IDs|CREATE TABLE/)
  })

  test("documents selectable providers without advertising retired providers for new work", () => {
    const section = findDocPage("configuration/providers")?.sections.find((section) => section.heading === "Provider choices")
    const text = section?.blocks.flatMap((block) => block.kind === "paragraph" ? [block.text] : []).join(" ") ?? ""
    expect(text).toContain("OpenAI, Claude, OpenRouter, Grok, and Custom OpenAI-compatible Endpoint in that order")
    for (const term of ["Subscription (OAuth)", "ycoding api model.list", "grok-4.7", "low", "medium", "high", "xhigh"]) expect(text).toContain(term)
    expect(text).toContain("device authorization flow")
    expect(text).toContain("provider authorization")
    expect(text).toContain("does not establish account entitlement or pricing")
    expect(text).not.toContain("sign-in and inference are unavailable")
    expect(text).toContain("can no longer be selected for new work remain in stored credentials and Session history")
    expect(JSON.stringify(findDocPage("configuration/providers"))).not.toMatch(/antigravity|\bmuse\b/i)
  })

  test("publishes exactly the approved routes", () => {
    expect([...PUBLIC_DOC_PATHS].sort()).toEqual([...APPROVED_DOC_ROUTES].sort())
    expect(DOC_PAGES.map((page) => `/docs/${page.slug}`).sort()).toEqual([...APPROVED_DOC_ROUTES].sort())
  })

  test("exposes no engineering document as a public page", () => {
    for (const slug of INTERNAL_DOC_SLUGS) {
      expect(findDocPage(slug)).toBeUndefined()
      expect(findDocPage(slug.toLowerCase())).toBeUndefined()
    }
  })

  test("resolves approved slugs and rejects unknown ones", () => {
    expect(findDocPage("usage/tui")?.title.length).toBeGreaterThan(0)
    expect(findDocPage("configuration/guardrails")?.title.length).toBeGreaterThan(0)
    expect(findDocPage("usage/terminal")).toBeUndefined()
    expect(findDocPage("configuration/secrets")).toBeUndefined()
    expect(findDocPage("")).toBeUndefined()
  })
})

describe("documentation index", () => {
  test("documents ordinary shell resource limits without a shell queue", () => {
    const resource = findDocPage("configuration/tools")?.sections.find((section) => section.heading === "Resource limits")
    const rows = resource?.blocks.flatMap((block) => block.kind === "table" ? block.rows : []) ?? []
    expect(rows.find((row) => row[0] === "`shell_memory_limit_mb`")?.[3]).toContain("overrides it per call")
    expect(rows.find((row) => row[0] === "`sandbox`")?.[3]).toContain("isolation")
    const items = resource?.blocks.flatMap((block) => block.kind === "list" ? block.items : []) ?? []
    expect(items.find((item) => item.includes("`background: true`"))).toContain("foreground by default")
    expect(JSON.stringify(DOC_PAGES)).not.toContain("shell_queue")
  })

  test("describes release installation without claiming a signature", () => {
    const install = DOC_INDEX.sections.flatMap((section) =>
      section.blocks.flatMap((block) => (block.kind === "steps" ? block.items : [])),
    ).find((step) => step.title === "Install")
    expect(install?.text).toBe("Install a checksum-verified release build, or run from a checkout with a current Bun release.")
  })

  test("describes every group and links the configuration domains", () => {
    expect(DOC_INDEX.slug).toBe("")
    expect(DOC_INDEX.sections.length).toBeGreaterThan(0)
    const linked = DOC_INDEX.sections.flatMap((section) =>
      section.blocks.flatMap((block) => (block.kind === "cards" ? block.items.map((item) => item.href) : [])),
    )
    const configurationDomains = DOC_PAGES.filter((page) => page.group === "Configuration")
      .map((page) => `/docs/${page.slug}`)
      .filter((href) => href !== "/docs/configuration")
    for (const href of configurationDomains) expect(linked).toContain(href)
  })
})

describe("remote workspace documentation", () => {
  test("documents native Dots profile setup and backend access without promising external compatibility", () => {
    const section = findDocPage("usage/remote")?.sections.find((section) => section.heading === "Native Dots access")
    expect(section).toBeDefined()
    const setup = section?.blocks.find((block) => block.kind === "code")
    expect(setup?.kind === "code" ? JSON.parse(setup.code) : undefined).toEqual({ dots: { enabled: true, profile: "<OpenAI OAuth profile>" } })
    const text = JSON.stringify(section?.blocks)
    for (const required of ["global", "OpenAI OAuth", "project configuration", "every existing and future eligible Session", "off", "Dots connection", "Connect", "Disconnect", "Computer", "Profile", "Configuration", "Access", "Transport", "revision", "unknown", "not replayed", "admitted work"]) expect(text).toContain(required)
    for (const retired of ["Choose family access", "Enable Dots access", "Disable Dots access", "Children inherit", "native-created roots"]) expect(text).not.toContain(retired)
    expect(text).toContain("YCoding keeps execution and authorization")
    for (const limitation of ["not promise strict Codex policy equivalence", "no Codex-enforced OS sandbox", "sole authority", "overrides unset", "recorded working directory", "stored summary projection is complete", "not that the original execution succeeded", "live execution status uses canonical events"]) expect(text).toContain(limitation)
    for (const projection of ["actual user and assistant messages", "omit internal system/synthetic/compaction records", "without relabeling", "stored Session history unchanged"]) expect(text).toContain(projection)
    for (const unsupported of ["Codex-compatible", "full compatibility", "bypass", "sandbox override"]) expect(text).not.toContain(unsupported)
  })

  test("published usage pages retire incoming MCP commands and retain browser Remote and outbound MCP", () => {
    const retired = ["Connect an MCP client", "Relay MCP", "ycoding remote mcp", "/api/mcp/", "local_app_", "local.app.", "artifact_demo", "artifact.demo", "/dots", "dots_send", "dots_pause", "dots_resume"]
    expect(DOC_PAGES.filter((page) => retired.some((token) => JSON.stringify(page).includes(token))).map((page) => page.slug)).toEqual([])
    const remote = JSON.stringify(findDocPage("usage/remote"))
    for (const command of ["ycoding remote enroll", "ycoding remote connect", "ycoding remote disconnect", "ycoding remote status"]) expect(remote).toContain(command)
    const mcp = JSON.stringify(findDocPage("configuration/mcp"))
    expect(mcp).toContain("MCP servers add external tools")
    expect(mcp).toContain("mcp.servers")
  })

  test("explains how to open Session panels and find prompt receipts", () => {
    const remote = JSON.stringify(findDocPage("usage/remote")?.sections)
    expect(remote).toContain("Both panels start closed")
    expect(remote).toContain("On a phone, open Panels")
    expect(remote).toContain("Inspector")
    for (const slug of ["usage/tui", "usage/remote"]) {
      expect(JSON.stringify(findDocPage(slug)?.sections)).toContain("below your message")
    }
  })

  test("explains the terminal finder, defaults and the scope of Escape", () => {
    const text = JSON.stringify(findDocPage("usage/tui")?.sections)
    for (const term of ["F2", "All screens", "F3", "F4", "F5", "F6", "Meetings", "Shift+F6", "F11", "ctrl+x, then /", "/commands", "foreground run"]) expect(text).toContain(term)
    expect(text).toContain('"ctrl+x, then Shift+Q","Manage queued prompts."')
    expect(text).toContain('"ctrl+x, then q","Exit the application."')
    expect(text).not.toContain("Leader+q")
    expect(text).not.toContain("b / c / q")
    expect(text).not.toContain("press F6 to search Sessions")
    expect(text).not.toContain("compaction notices")
  })

  test("documents Focus navigation, distinguishes creation from detail, and keeps Session links device-scoped", () => {
    const remote = findDocPage("usage/remote")
    const text = JSON.stringify(remote?.sections)
    expect(text).toContain("Sessions (/remote/sessions), Usage (/remote/usage), and Settings (/remote/settings)")
    expect(text).toContain("New session at /remote")
    expect(text).toContain("Session switcher")
    expect(text).toContain("Choose Board, Focus, or Timeline")
    expect(text).not.toContain("sidebar button")
    expect(text).toContain("/remote/session?session_id=<id>&device_id=<id>")
    expect(text).toContain("with optional &notice_id=<id>")
    expect(text).toContain("unknown, revoked, or offline device is reported unavailable, with no fallback to another machine")
    expect(text).not.toContain("four named icon destinations")
    expect(text).not.toContain("the Session opens in Conversation")
  })

  test("distinguishes the browser tool display cap from device truncation", () => {
    const remote = findDocPage("usage/remote")
    const conversation = remote?.sections.flatMap((section) =>
      section.blocks.flatMap((block) => (block.kind === "table" ? block.rows : [])),
    ).find((row) => row[0] === "Session")
    expect(conversation?.[1]).toContain("first 4,000 characters")
    expect(conversation?.[1]).toContain("device truncation")
  })
})

describe("structured decision documentation", () => {
  test("documents helper model precedence and estimated confidence", () => {
    const tools = findDocPage("configuration/tools")
    const text = JSON.stringify(tools?.sections)
    expect(text).toContain("ycoding.tool.decision")
    expect(text).toContain("agents.decision.model")
    expect(text).toContain("efficiency.helper_models.decision")
    expect(text).not.toContain("min_confidence")
    expect(text).toContain("uncalibrated")
    expect(text).toContain("subscription")
    const example = tools?.sections.flatMap((section) => section.blocks)
      .find((block) => block.kind === "code" && block.label === "Decision helper model")
    expect(example?.kind).toBe("code")
    if (example?.kind !== "code") throw new Error("Decision helper model example is missing")
    expect(Bun.JSONC.parse(example.code)).toEqual({
      efficiency: { helper_models: { decision: "openai/gpt-6-luna-fast#medium" } },
    })
    expect(JSON.stringify(findDocPage("configuration/models")?.sections)).toContain(".decision")
    expect(JSON.stringify(findDocPage("configuration/agents")?.sections)).toContain("`decision`")
  })

  test("documents explicit judgments, runtime grading and the Auto model default", () => {
    const tools = findDocPage("configuration/tools")
    const text = JSON.stringify(tools?.sections)
    expect(text).toContain("Agent judgments use `decision`")
    expect(text).toContain("review box while deferred")
    expect(text).not.toContain("/guardrail-decision")
    expect(text).toContain("Answers Auto uses a valid explicit default or unique Recommended option first")
    expect(text).toContain("using the Session model or `agents.auto.model` override")
    expect(text).toContain("uncertain answers stay open")
    expect(text).not.toContain("auto_answer")
    expect(text).not.toContain("decide_reviews: true (default false)")
    expect(text).toContain("permission ceilings")
    expect(text).toContain("owner choices")
    expect(text).toContain("insufficient evidence")
    expect(text).toContain("refusal")
    expect(text).toContain("authorized")
    expect(text).toContain("keep-current")
    const example = tools?.sections.flatMap((section) => section.blocks)
      .find((block) => block.kind === "code" && block.label === "Explicit decision request")
    expect(example?.kind).toBe("code")
    if (example?.kind !== "code") throw new Error("Explicit decision request example is missing")
    expect(Bun.JSONC.parse(example.code)).toMatchObject({ provider: "agent", request: {
      state: expect.any(Object), questions: [
        { type: "choice", name: "route", choices: [{ value: "keep-current", description: expect.any(String) }, { value: "change", description: expect.any(String) }] },
        { type: "predicate", name: "ready", instructions: expect.any(String) },
      ],
    } })
    expect(JSON.stringify(findDocPage("configuration/goal")?.sections)).toContain("explicit goal")
    expect(JSON.stringify(findDocPage("configuration/guardrails")?.sections)).toContain("Guardrails Auto approves every review regardless of defer")
    const rejected = findDocPage("configuration")?.sections.flatMap((section) => section.blocks)
      .find((block) => block.kind === "code" && block.label === "Rejected keys")
    expect(rejected?.kind === "code" ? rejected.code : "").toContain("decisions")
  })

  test("documents guardrails as configuration rules with the startup defaults and no built-in tiers", () => {
    const guardrails = JSON.stringify(findDocPage("configuration/guardrails")?.sections)
    for (const rule of ["destructive-git", "force-push", "destructive-sql", "home-root-deletion", "`allow` | `ask` | `deny`", "enabled: false", "~/.ycoding/config/guardrails/", "Allow for this Session", "while deferred", "case-sensitive", "Guardrails Auto"])
      expect(guardrails).toContain(rule)
    for (const removed of ["standard.review", "standard.catastrophic", "outside-repo", "outside the repository", "atastrophic", "hard_review", "Hard review", "hard review", "decide_reviews", "decide_hard_reviews", "hard_review_expiry_minutes", "profile", "guardrail-decision", "YOLO", "0.95"])
      expect(guardrails).not.toContain(removed)
  })

  test("guardrail documentation lists the remaining settings, the default rules and the three replies", () => {
    const blocks = findDocPage("configuration/guardrails")?.sections.flatMap((section) => section.blocks) ?? []
    const defaults = blocks.find((block) => block.kind === "table" && block.head[0] === "File")
    expect(defaults?.kind === "table" ? defaults.rows.map((row) => [row[1], row[2]]) : undefined).toEqual([
      ["`destructive-git`", "`ask`"], ["`force-push`", "`ask`"], ["`destructive-sql`", "`ask`"], ["`home-root-deletion`", "`deny`"],
    ])
    const escalation = blocks.find((block) => block.kind === "paragraph" && block.text.startsWith("An explicit decision-tool grade"))
    expect(escalation?.kind === "paragraph" ? escalation.text : "").toContain("does not grant permission or prove completion")
    expect(escalation?.kind === "paragraph" ? escalation.text : "").toContain("prompts and commands do not end it")
    const settings = blocks.find((block) => block.kind === "table" && block.head[0] === "Field" && block.head[1] === "Type")
    expect(settings?.kind === "table" ? settings.rows.map((row) => row[0]) : undefined).toEqual([
      "`guardrails.enabled`", "`guardrails.max_concurrent_shells`", "`guardrails.shell_wait_seconds`", "`guardrails.max_concurrent_subagents`", "`guardrails.max_pending_reviews`",
    ])
    const replies = blocks.find((block) => block.kind === "table" && block.head[0] === "Choice")
    expect(replies?.kind === "table" ? replies.rows.map((row) => row[1]) : undefined).toEqual(["`reject`", "`once`", "`always`"])
    const options = findDocPage("configuration")?.sections.flatMap((section) => section.blocks) ?? []
    const answer = options.flatMap((block) => (block.kind === "table" ? block.rows : [])).find((row) => row[0] === "`auto_answer`")
    expect(answer).toBeUndefined()
  })

  test("the Autonomous page documents the independent settings and replacement approval commands", () => {
    const page = findDocPage("configuration/autonomous")
    expect(page?.title).toBe("Autonomous mode")
    expect(findDocPage("configuration/yolo")).toBeUndefined()
    const text = JSON.stringify(page?.sections)
    for (const required of ["`permissions`", "`guardrails`", "`answers`", "Manual", "Approve for me", "Auto", "approve_for_me", "Approval chip", "command palette", "`/always-ask`", "`/approve-for-me`", "`/auto`", "`/sandbox`", "Sandboxed", "Full Access", "session.autonomy.set", "`1`, `2`, `3`", "Permissions settle every `ask` request once", "the unique `Recommended` option", "local Manual never cancels inherited authority"]) expect(text).toContain(required)
    for (const removed of ["`/autonomous`", "/auto-permission", "/auto-guardrail", "/auto-answer", "--yolo", "--auto-", "autoPermission", "autoAnswer", "YOLO", "yolo", "yolo_accepted_at", "risk acceptance"]) expect(text).not.toContain(removed)
    for (const slug of ["usage/tui", "usage/cli", "usage/remote", "usage/sessions", "configuration", "configuration/guardrails", "configuration/permissions", "configuration/tools", "getting-started"]) {
      const body = JSON.stringify(findDocPage(slug)?.sections)
      for (const removed of ["`/autonomous`", "/auto-permission", "/auto-guardrail", "/auto-answer", "/sleep", "/wake", "--yolo", "--auto-permission", "autoPermission", "autoGuardrail", "autoAnswer", "YOLO", "yolo"]) expect(body).not.toContain(removed)
    }
  })

  test("current usage docs name the Autonomous modes and describe no hard-review tier", () => {
    const remote = findDocPage("usage/remote")
    const control = remote?.sections.flatMap((section) => section.blocks).find((block) => block.kind === "table" && block.head[0] === "Autonomy control")
    expect(control?.kind === "table" ? control.rows.map((row) => row[0]) : undefined).toEqual(["Always Ask", "Approve for me", "Auto", "Sandboxed / Full Access", "Goal"])
    for (const slug of ["usage/tui", "usage/cli", "usage/remote", "configuration/autonomous", "configuration/guardrails", "configuration/tools"]) {
      const text = JSON.stringify(findDocPage(slug)?.sections)
      expect(text).not.toContain("unless /sleep delegates")
      expect(text).not.toContain("when /sleep is on")
      expect(text).not.toMatch(/YOLO [0-9]/)
      expect(text).not.toContain("0.95")
      expect(text).not.toContain("Ask first")
      expect(text).not.toContain("Allow tools")
      expect(text).not.toContain("Tools + reviews")
      expect(text).not.toContain("auto_answer")
      expect(text).not.toMatch(/hard review|hard-review|Hard guardrail|catastrophic/i)
    }
  })
})

describe("remote recovery documentation", () => {
  test("documents saved enablement, bounded recovery, safe disable, and manual repair", () => {
    const recovery = findDocPage("usage/remote")?.sections.find((section) => section.heading === "Connection recovery")
    const text = JSON.stringify(recovery?.blocks ?? [])
    expect(text).toContain("connecting")
    expect(text).toContain("1, 2, 4, 8, 16")
    expect(text).toContain("30 seconds")
    expect(text).toContain("authentication")
    expect(text).toContain("pending enable")
    expect(text).toContain("late")
    expect(text).toContain("off and then on")
    expect(text).toContain("ycoding remote status")
    expect(text).toContain("ycoding update")
    const help = JSON.stringify(findDocPage("troubleshooting")?.sections)
    expect(help).toContain("automatically")
    expect(help).toContain("connecting")
    expect(help).toContain("rejected credentials")
    expect(help).toContain("off and then on")
  })
})

describe("page structure", () => {
  test("installation advice does not point to retired release downloads", () => {
    expect(JSON.stringify(DOC_PAGES)).not.toMatch(/\b(?:v?0\.12\.\d+|0\.13\.1)\b/)
  })

  test("the installation guide selects Rust on a new install and preserves existing Bun data", () => {
    const page = findDocPage("installation")
    const install = page?.sections.find((section) => section.heading === "Install on Apple Silicon")
    const requirements = page?.sections.find((section) => section.heading === "Requirements")
    expect(requirements?.blocks.find((block) => block.kind === "table")?.rows.map((row) => row[1])).toEqual(["darwin-arm64"])
    expect(JSON.stringify(requirements?.blocks)).toContain("Apple Silicon")
    expect(JSON.stringify(page?.sections)).not.toContain("YCODING_VERSION=0.12.2")
    expect(install?.blocks).toContainEqual(expect.objectContaining({
      kind: "paragraph", text: expect.stringMatching(/newest stable Rust release and stops if none is available/),
    }))
    const update = page?.sections.find((section) => section.heading === "Update an installation")
    const warning = update?.blocks.find((block) => block.kind === "callout" && block.title === "Keep an existing Bun installation")
    expect(warning).toMatchObject({ kind: "callout", text: expect.stringMatching(/refuses to replace an existing Bun executable.*keep your existing installation/) })
    expect(update?.blocks).toEqual(expect.arrayContaining([
      expect.objectContaining({ kind: "code", code: "ycoding update --version 0.1.0" }),
      expect.objectContaining({ kind: "code", code: "sh install.sh --replace-bun" }),
      expect.objectContaining({ kind: "paragraph", text: expect.stringMatching(/core\.redb.*leaves Bun's SQLite database on disk.*does not import/) }),
    ]))
    expect(JSON.stringify(page?.sections)).toContain("YCoding Interaction.app")
    expect(JSON.stringify(install?.blocks)).toContain("~/Applications/YCoding Desktop.app")
    expect(JSON.stringify(install?.blocks)).toContain("--cli-only")
    expect(JSON.stringify(update?.blocks)).toContain("Settings → Updates")
    expect(JSON.stringify(page?.sections)).not.toContain("YCoding Computer Use.app")
  })

  test("getting started identifies the canonical Web workspace and legacy bookmarks", () => {
    const blocks = findDocPage("getting-started")?.sections.flatMap(({ blocks }) => blocks) ?? []
    expect(blocks).toEqual(expect.arrayContaining([
      expect.objectContaining({ kind: "paragraph", text: expect.stringMatching(/`\/remote`.*enrolled device running the Rust runtime.*`\/remote\/rust`.*same workspace/) }),
    ]))
  })

  test("documents the saved manual keep-awake preference separately from Session holds", () => {
    for (const slug of ["configuration", "usage/remote"]) {
      const text = JSON.stringify(findDocPage(slug)?.sections)
      expect(text).toMatch(/manual.*until you turn it off/)
      expect(text).toMatch(/no manual hold while YCoding is stopped/)
      expect(text).toMatch(/restores the manual choice at startup/)
      expect(text).toMatch(/deferred Session.*restore their.*holds/i)
    }
  })

  test("documents native plugin selection and process extensions separately from Bun modules", () => {
    const text = JSON.stringify(findDocPage("configuration/plugins")?.sections)
    expect(text).toContain("ycoding.tool.websearch")
    expect(text).toContain("process extensions")
    expect(text).toContain("`extensions`")
    expect(text).toMatch(/JavaScript and TypeScript.*npm packages.*Bun 0\.12\.x/)
    expect(text).not.toContain(".ycoding/plugins/project.ts")
  })

  test("the remote guide describes family-finished and attention categories", () => {
    const section = findDocPage("usage/remote")?.sections.find((entry) => entry.heading === "Notifications and availability")
    const text = JSON.stringify(section?.blocks)
    expect(section?.blocks.flatMap((block) => block.kind === "table" ? block.rows.map((row) => row[0]) : [])).toEqual(["Work finished", "Needs your attention", "Machine offline", "Quota pace"])
    expect(section?.blocks.flatMap((block) => block.kind === "table" ? block.rows.map((row) => row[1]) : [])).toEqual([
      "Get notified after the agent declares its requested work finished and verified, its final reply settles, and no input, subagent, shell or goal work remains pending. An ordinary reply or idle status alone does not trigger an alert. Reconnecting does not repeat an accepted completion.",
      "Get notified when a Session needs your decision, a guardrail blocks an action, a run fails, or a background-work result is lost. Lost results are identified separately from requests for your input. Each Session keeps one unread stored attention notice. While it stays unread, the Session alerts again on that notice only when it needs something different or at least 10 minutes after its last alert. A later run clears failure attention.",
      "Get notified when a paired machine stays disconnected from the relay for 40 seconds, so a routine reconnect raises no alert. An open workspace alerts for its selected machine, and Push to this device alerts a closed browser or app; each browser shows one System alert per outage. A browser-only relay disconnect does not establish that the machine is offline.",
      "Get notified when a provider quota is almost out or on pace to run out before it resets.",
    ])
    expect(text).toContain("System switch also decides whether Push to this device")
    expect(text).not.toContain("stops running")
  })
  test("configuration pages describe local attention without a removed remote notification tool", () => {
    expect(JSON.stringify(DOC_PAGES.filter((page) => page.group === "Configuration"))).not.toMatch(/ntfy/i)
    expect(findDocPage("configuration/notifications")?.sections.some((section) => section.heading === "Terminal attention")).toBe(true)
  })
  test("notification help keeps the three clients’ privacy defaults and speaker controls distinct", () => {
    const notices = findDocPage("configuration/notifications")
    const section = (title: string) => JSON.stringify(notices?.sections.find((item) => item.heading === title)?.blocks)
    const terminal = section("Terminal attention")
    for (const name of ["needs_input", "task_complete", "task_failed", "cue", "show_session_title"]) expect(terminal).toContain(`attention.${name}`)
    expect(terminal).toContain("Status only")
    expect(terminal).toContain("Include text")
    const mac = section("Mac app")
    expect(mac).toContain("Status only")
    expect(mac).toContain("Title + status")
    expect(mac).toContain("Request access")
    const web = section("Web app")
    expect(web).toContain("Session title and status")
    expect(web).toContain("Hide details")
    expect(web).toContain("closed")
    const remote = JSON.stringify(findDocPage("usage/remote")?.sections)
    for (const text of ["Attention sound", "Task failed", "Output device", "System default", "without opening the microphone"]) expect(remote).toContain(text)
  })

  test("both Web guides explain which alert details this browser saves and what happens if the choice cannot be read", () => {
    for (const slug of ["configuration/notifications", "usage/remote"]) {
      const page = JSON.stringify(findDocPage(slug)?.sections)
      expect(page).toContain("all YCoding tabs in this browser")
      expect(page).toContain("Only Settings saves")
      expect(page).toContain("no personal data or notifications")
      expect(page).toMatch(/invalid or unreadable.{0,50}generic alert/)
      expect(page).toContain("signed-in account")
      expect(page).toContain("two seconds")
      expect(page).toContain("sign out or switch accounts")
    }
  })

  test("gives every page a group, description, and content", () => {
    const slugs = new Set<string>()
    for (const page of DOC_PAGES) {
      expect(DOC_GROUPS).toContain(page.group)
      expect(page.title.length).toBeGreaterThan(0)
      expect(page.description.length).toBeGreaterThan(20)
      expect(page.sections.length).toBeGreaterThan(0)
      expect(slugs.has(page.slug)).toBe(false)
      slugs.add(page.slug)
    }
  })

  test("groups every page under exactly one navigation group", () => {
    const grouped = docsByGroup()
    expect(grouped.map((entry) => entry.group)).toEqual([...DOC_GROUPS])
    const counted = grouped.reduce((total, entry) => total + entry.pages.length, 0)
    expect(counted).toBe(DOC_PAGES.length)
  })

  test("gives every section a unique, non-empty heading id", () => {
    for (const page of DOC_PAGES) {
      const ids = page.sections.map((_, index) => sectionId(page, index))
      expect(ids.every((id) => id.length > 0)).toBe(true)
      expect(new Set(ids).size).toBe(ids.length)
      for (const [index, section] of page.sections.entries()) {
        expect(section.heading.trim().length).toBeGreaterThan(0)
        expect(section.blocks.length).toBeGreaterThan(0)
        expect(sectionId(page, index)).toBe(slugifyHeading(section.heading))
      }
    }
  })

  test("resolves every related link", () => {
    for (const page of DOC_PAGES) {
      const related = page.sections.flatMap((section) =>
        section.blocks.flatMap((block) => (block.kind === "related" ? block.slugs : [])),
      )
      for (const slug of related) expect(findDocPage(slug)).toBeDefined()
    }
  })

  test("references code fences with a language or file label", () => {
    for (const page of DOC_PAGES) {
      const code = page.sections.flatMap((section) =>
        section.blocks.filter((block) => block.kind === "code"),
      ) as readonly { language?: string; code: string }[]
      for (const block of code) {
        expect(block.code.trim().length).toBeGreaterThan(0)
        expect(block.language?.length ?? 0).toBeGreaterThan(0)
      }
    }
  })
})

describe("slugifyHeading", () => {
  test("produces stable anchors from headings", () => {
    expect(slugifyHeading("What it controls")).toBe("what-it-controls")
    expect(slugifyHeading("Permissions, guardrails & approval")).toBe("permissions-guardrails-approval")
    expect(slugifyHeading("  Autonomous mode  ")).toBe("autonomous-mode")
  })
})
