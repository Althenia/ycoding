import { createSignal } from "solid-js"
import { render } from "solid-js/web"
import { TranscriptNavigation } from "../src/remote/ui/transcript-nav"
import { RemoteProvider } from "../src/remote/context"
import { createRemoteStore } from "../src/remote/store"
import { createRemoteHttp } from "../src/remote/http"
import { applyLogEvents, type RemoteMessageView, type SessionView } from "../src/remote/projection"
import "../src/styles/tokens.css"
import "../src/styles/base.css"
import "../src/styles/remote.css"
import "../src/remote/ui/transcript-fixture.css"

const count = 120
const [messages, setMessages] = createSignal<readonly RemoteMessageView[]>(Array.from({ length: count }, (_, index): RemoteMessageView => index % 2 === 0
  ? { kind: "user", id: `msg_${index}`, text: `MSG-${index} ${"prompt words ".repeat(6 + (index % 5) * 4)}`, state: "consumed", created: (index + 1) * 100 }
  : { kind: "assistant", id: `msg_${index}`, agent: "god", parts: [{ kind: "text", ordinal: 0, text: `MSG-${index} ${"reply words ".repeat(20 + (index % 7) * 15)}` }], model: { providerID: "anthropic", id: "claude-opus-5-5" }, created: (index + 1) * 100, completed: (index + 1) * 100 + 10 }))
const store = createRemoteStore({
  http: createRemoteHttp({ fetch: Object.assign(async () => new Response(null, { status: 401 }), { preconnect: () => {} }) }),
  createTransport: () => { throw new Error("unused") },
})
Object.assign(window, { insert: (from: number, total: number) => {
  const events = Array.from({ length: total }, (_, index) => ({ id: `evt_${index}`, type: "session.recall.recorded", created: (from + index + 1) * 100 + 50, data: { sessionID: "ses_a", key: `row_${index}`, trigger: "prompt", methods: ["bm25"], outcome: "injected", items: [{ kind: "memory", id: `facts/${index}`, stage: "injected", method: "bm25", reason: "seeded", source: { id: "seed", revision: "1" } }], elapsedMs: 3, injectedTokens: 12 } }))
  const next = applyLogEvents({ id: "ses_a", messages: messages() } as unknown as SessionView, events)
  setMessages(next.messages)
  return next.messages.length
} })
render(() => <RemoteProvider createStore={() => store}><main class="transcript-fixture workspace__main" style="height:100vh"><div class="workspace__scroll"><TranscriptNavigation messages={messages} /></div></main></RemoteProvider>, document.getElementById("app")!)
