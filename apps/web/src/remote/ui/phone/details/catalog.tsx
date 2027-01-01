import { batch, createEffect, createMemo, createSignal, For, Match, on, onCleanup, Show, Switch } from "solid-js"
import { catalogKey, modelDisplayName, type ModelOption } from "../../../catalog"
import { forgetPreferredModel, readPreferredModel } from "../../../preferences"
import { contextWindowDisplay, modelLabel, type ModelRefView, type SkillPair } from "../../../projection"
import { runtimeName, useAgentSettings } from "../../agent-settings"
import { defaultVariantForModel, effortLabel, filterModelOptions, modelSelection, modelSelectionKey, modelSpeeds, nextMessageModel, optionsForTrigger, orderedModelOptions, orderedVariants, pickModelOption, profileForModel, sameModel, variantsForModel, type ModelPickerOption } from "../../composer-logic"
import { useComposerMemory } from "../../composer-memory"
import { resolveSkillSourceLabel } from "../../skill-conflict-model"
import { createReadOnlyProviderAuthController } from "../../management-pages"
import { createSkillsSessionController, filterPluginCatalog, filterSkills, flattenProviderAccounts, groupProviders, providerLine, skillLine, skillSourceLabel, type SkillFilterMode } from "../../management-pages-model"
import type { ProviderAuthState } from "../../../provider-auth"
import type { PhoneProps } from "../contract"
import { PhoneButton, PhoneNotice, PhoneRow, PhoneSection } from "../controls"
import { useDraftMention } from "./mention"
import { PageList } from "./paging"
import { Code, Confirm, NeedChat, Pick, Search, SwitchRow, useDetail } from "./shared"

const modelID = (model: Pick<ModelRefView, "providerID" | "id">) => JSON.stringify([model.providerID, model.id])

export function useCatalog(phone: PhoneProps) {
  const detail = useDetail(phone)
  const store = detail.remote.store
  const target = createMemo(() => {
    const owner = phone.catalogTarget
    if (!owner || phone.target.sessionID && (!("sessionID" in owner) || phone.target.sessionID !== owner.sessionID)) return undefined
    if ("sessionID" in owner && detail.session()?.id !== owner.sessionID) return undefined
    return owner
  })
  const source = createMemo(() => target() ? detail.state().catalogs[catalogKey(target()!)] : undefined)
  const catalog = createMemo(() => source()?.status === "ready" ? source() : undefined)
  const owner = createMemo(() => modelSelectionKey(target(), detail.state().activeDeviceID, detail.state().generation))
  const ready = () => !!target() && detail.online() && !!catalog() && (!("sessionID" in target()!) || detail.current())
  const reload = () => {
    const current = target()
    if (current && detail.online()) void store.loadCatalog(current, { refresh: true })
  }
  const held = (kind: "agent" | "skill" | "model") => detail.state().mutations.findLast(item => item.kind === kind && item.sessionID === detail.session()?.id && item.state !== "failed")
  const failure = (kind: "agent" | "skill" | "model") => detail.state().mutations.findLast(item => item.kind === kind && item.sessionID === detail.session()?.id)?.detail
  return { phone, detail, store, owner, source, target, catalog, reload, ready, held, failure }
}

type Data = ReturnType<typeof useCatalog>
type Page = { data: Data }

export function CatalogStatus(props: Page) {
  const data = props.data
  const feedback = () => {
    if (!data.target()) return "Choose a workspace or a chat on this machine to read its catalog."
    if (!data.detail.online()) return data.catalog() ? "Offline · last reported catalog." : "Reconnect to the selected machine."
    const entry = data.source()
    if (!entry || entry.status === "loading") return "Reading the catalog…"
    if (entry.status === "unsupported") return "Update YCoding on this machine to read its catalog."
    if (entry.status === "error") return entry.message ?? "The catalog could not be read."
    if (!data.ready()) return "Waiting for the current chat to reconnect."
    return undefined
  }
  return <div aria-busy={data.detail.online() && !!data.target() && (!data.source() || data.source()?.status === "loading")}>
    <Show when={feedback()}>{word => <PhoneNotice error={data.source()?.status === "error"}>{word()}</PhoneNotice>}</Show>
    <Show when={!data.target()} fallback={<Show when={data.source()?.status === "error" || data.source()?.status === "ready"}>
      <PhoneRow title="Refresh catalog" icon="refresh" disabled={!data.detail.online()} onClick={data.reload}/>
    </Show>}><PhoneRow title="Choose a workspace" icon="folder" popup onClick={() => data.phone.showSheet("spaces")}/></Show>
    <Show when={!data.detail.online()}><PhoneRow title="Choose a machine" icon="devices" onClick={() => data.phone.go("machines")}/></Show>
  </div>
}

function Models(props: Page) {
  const data = props.data
  const phone = data.phone
  const detail = data.detail
  const memory = useComposerMemory()
  const binding = () => phone.binding?.key === data.owner() ? phone.binding : undefined
  const models = () => data.catalog()?.models ?? []
  const sessionID = createMemo(() => {
    const target = data.target()
    return target && "sessionID" in target ? target.sessionID : undefined
  })
  const modelKey = () => sessionID() ? data.owner() : memory.scope(data.target())
  const draftModel = () => memory.models[0]()[modelKey() ?? ""]
  const selection = createMemo(() => modelSelection(models(), binding()?.selected()))
  const active = () => selection().model
  const [query, search] = createSignal("")
  const [resetting, setResetting] = createSignal(false)
  const writable = () => data.ready() && !!binding() && !resetting() && !data.held("model") && !memory.submitting().has(memory.scope(data.target()))
  const auto = () => !draftModel() && (sessionID() ? !detail.session()?.model : !readPreferredModel())
  const reset = async () => {
    const key = modelKey()
    if (!key || !writable() || auto()) return
    const id = sessionID()
    const owns = detail.ticket()
    const original = draftModel()
    const forced = memory.forced[0]()[key]
    const owner = data.owner()
    setResetting(true)
    const ok = id ? await data.store.switchModel(undefined) : forgetPreferredModel()
    if (ok && owner === data.owner() && memory.models[0]()[key] === original && memory.forced[0]()[key] === forced) {
      batch(() => {
        memory.models[1](current => { const next = { ...current }; delete next[key]; return next })
        memory.forced[1](current => { const next = { ...current }; delete next[key]; return next })
      })
    }
    if (!owns()) return
    setResetting(false)
    phone.notify(ok ? "Automatic model selection restored." : id ? data.failure("model") ?? "The machine did not confirm Auto. Your choice was kept." : "This browser could not save Auto.", !ok)
  }
  const ordered = createMemo(() => orderedModelOptions(models(), binding()?.recent() ?? [], active()).filter(item => !phone.target.itemID || item.providerID === phone.target.itemID))
  const grouped = createMemo(() => filterModelOptions(ordered(), active(), query()))
  const requested = createMemo(() => phone.target.itemID ?? (active() ? modelID(active()!) : undefined))
  const option = createMemo(() => models().find(item => modelID(item) === requested()))
  const selected = () => option() && active() && modelID(active()!) === requested() ? active() : undefined
  const [profileChoice, setProfile] = createSignal<string>()
  const initialProfile = () => phone.id === "variants" && option() ? profileForModel(models(), active(), option()!) : selected()?.profile
  const profile = () => (profileChoice() ?? phone.target.revision ?? initialProfile()) || undefined
  const reference = (item: ModelOption, variant?: string): ModelRefView => {
    const name = profile()
    return { providerID: item.providerID, id: item.id, ...(name ? { profile: name } : {}), ...(variant === undefined ? {} : { variant }) }
  }
  const base = createMemo(() => {
    const item = option()
    if (!item) return undefined
    const chosen = profile()
    const remembered = binding()?.rememberedVariant(item, chosen)
    return reference(item, defaultVariantForModel(item, chosen, remembered ?? selected()?.variant))
  })
  const speed = createMemo(() => modelSpeeds(models(), base()))
  const variants = createMemo(() => orderedVariants(variantsForModel(option(), profile())))
  const modelEnabled = (item: ModelRefView) => writable() && !modelSelection(models(), item).blocked
  const choose = (item: ModelRefView) => {
    const bound = binding()
    if (!bound || !modelEnabled(item)) return
    const session = detail.session()
    batch(() => {
      bound.choose(item)
      if (!session || session.id !== sessionID() || !sameModel(bound.selected(), item)) return
      memory.forced[1](values => {
        if (item.profile && sameModel(item, nextMessageModel(session, data.catalog()))) {
          const revision = detail.state().confirmedModelSwitches?.[session.id]?.revision ?? 0
          return { ...values, [bound.key]: { revision } }
        }
        if (!values[bound.key]) return values
        const next = { ...values }
        delete next[bound.key]
        return next
      })
    })
    if (!sameModel(bound.selected(), item)) return
    phone.notify(`Next message · ${modelLabel(item)}`)
  }
  const selectedOption = (item: ModelPickerOption) => {
    const next = pickModelOption(models(), item, active(), binding()?.rememberedVariant)
    if (next) phone.go("variants", { itemID: modelID(next), revision: next.profile, sessionID: sessionID() })
  }
  const context = createMemo(() => contextWindowDisplay(detail.view(), base()))
  const detailTitle = () => option() ? modelDisplayName(models(), option()!) : "Choose a model"
  const choices = () => [
    ...(option()?.enabled !== false || !option()?.profiles?.length ? [{ id: "", label: "Provider default" }] : []),
    ...(option()?.profiles ?? []).map(item => ({ id: item.name, label: `${item.name}${item.active ? " · active" : ""}` })),
  ]
  const requiresProfile = () => !choices().some(row => row.id === (profile() ?? ""))
  return <>
    <Switch>
      <Match when={phone.id === "setmodels"}>
        <PhoneRow title="Default model" icon="cpu" value={modelLabel(active()) ?? "Auto"} onClick={() => phone.go("models")}/>
        <PhoneRow title="Reasoning" icon="run" value={active()?.variant ? effortLabel(active()!.variant!) : "Default"} onClick={() => phone.go("variants")}/>
        <PhoneRow title="Provider profile" icon="user" value={active()?.profile ?? "Provider default"} onClick={() => phone.go("profile")}/>
        <PhoneRow title="Providers" icon="server" onClick={() => phone.go("providers")}/>
        <PhoneRow title="Quotas" icon="usage" onClick={() => phone.go("quota")}/>
      </Match>
      <Match when={phone.id === "models"}>
        <p class="pd-prose">Choose a model for the next turn.</p>
        <Search label="Search models and providers" value={query()} onChange={search}/>
        <PhoneRow title="Auto" value={data.ready() && auto() ? "Selected" : undefined} detail={sessionID() ? "Use this Session’s automatic selection" : "Use the default for new chats"} icon="sparkles" disabled={!writable() || auto()} onClick={() => void reset()}/>
        <PageList items={grouped()} fallback={data.catalog() && <PhoneNotice>No matching models.</PhoneNotice>}>{item => {
          const ref = item.recentSelection ?? item
          const rowProfile = () => profileForModel(models(), active(), item)
          const chosen = () => !!active() && modelID(active()!) === modelID(ref) && rowProfile() === active()?.profile
          return <PhoneRow title={modelDisplayName(models(), item)} value={item.providerName ?? item.providerID} detail={[rowProfile(), chosen() ? "Selected" : undefined].filter(Boolean).join(" · ") || undefined} icon={chosen() ? "check" : "file"} tone={chosen() ? "accent" : "muted"} onClick={() => selectedOption(item)}/>
        }}</PageList>
        <Show when={phone.target.itemID}><PhoneRow title="All providers" icon="list" onClick={() => phone.go("models")}/></Show>
        <PhoneRow title="Provider registry" value="Manage" icon="server" onClick={() => phone.go("providers")}/>
      </Match>
      <Match when={phone.id === "variants" || phone.id === "profile"}>
        <Show when={option()} fallback={<><Show when={data.catalog()}><PhoneNotice>{phone.target.itemID ? "This model is not in the current catalog." : "No model selected yet."}</PhoneNotice></Show><PhoneRow title="Choose a model" icon="cpu" onClick={() => phone.go("models")}/></>}>{item => <>
          <p class="pd-prose">{item().providerName ?? item().providerID} · {detailTitle()}</p>
          <Show when={item().profiles?.length || profile()}>
            <Pick title="Profile" options={[...(requiresProfile() ? [{ id: profile() ?? "", label: profile() ? `Unavailable: ${profile()}` : "Choose a profile", disabled: true }] : []), ...choices()]} value={profile() ?? ""} onChange={setProfile}/>
          </Show>
          <Show when={phone.id === "profile"} fallback={<>
            <PhoneSection title="Reasoning effort"/>
            <For each={variants()} fallback={<PhoneNotice>{requiresProfile() ? "Select an available profile." : "No effort choices reported for this selection."}</PhoneNotice>}>{variant => <PhoneRow title={effortLabel(variant)} value={selected()?.variant === variant && selected()?.profile === profile() ? "Selected" : undefined} icon="file" disabled={!base() || !modelEnabled({ ...base()!, variant })} onClick={() => choose({ ...base()!, variant })}/>}</For>
            <Show when={speed() && speed()!.options.length > 1}>
              <PhoneSection title="Speed"/>
              <For each={speed()?.options}>{row => {
                const candidate = () => reference(row.model, defaultVariantForModel(row.model, profile(), base()?.variant))
                return <PhoneRow title={row.label} icon="zap" value={active() && modelID(active()!) === modelID(row.model) && active()?.profile === profile() ? "Selected" : undefined} disabled={!modelEnabled(candidate())} onClick={() => {
                  const next = candidate()
                  choose(next)
                  if (next.id !== item().id) phone.go("variants", { itemID: modelID(next), revision: next.profile ?? "", sessionID: sessionID() })
                }}/>
              }}</For>
            </Show>
            <PhoneRow title="Model profile" icon="user" onClick={() => phone.go("profile", { itemID: requested(), revision: profile() ?? "", sessionID: sessionID() })}/>
          </>}>
            <PhoneRow title="Model" value={detailTitle()} icon="file" onClick={() => phone.go("models")}/>
            <PhoneRow title="Effort" value={base()?.variant ?? "Default"} icon="file" onClick={() => phone.go("variants", { itemID: requested(), revision: profile() ?? "", sessionID: sessionID() })}/>
            <PhoneRow title="Context" icon="usage" value={context()?.tokens ?? "No token reading"} onClick={() => phone.go("context", { sessionID: sessionID() })}/>
            <PhoneRow title="Available quota" value="View" icon="usage" onClick={() => phone.go("quota", { itemID: item().providerID, revision: profile() })}/>
          </Show>
          <Show when={base()}>{value => <>
            <PhoneButton disabled={!modelEnabled(value())} onClick={() => choose(value())}>Use {detailTitle()}{value().variant ? ` · ${effortLabel(value().variant!)}` : ""}</PhoneButton>
            <Show when={value().variant && modelEnabled(reference(item()))}><PhoneRow title="Use default effort" icon="reset" onClick={() => choose(reference(item()))}/></Show>
            <Show when={modelSelection(models(), value()).warning}>{text => <PhoneNotice>{text()}</PhoneNotice>}</Show>
          </>}</Show>
        </>}</Show>
      </Match>
    </Switch>
    <Show when={selection().warning}>{text => <PhoneNotice error>{text()}</PhoneNotice>}</Show>
    <Show when={data.held("model")}>{held => <PhoneNotice error={held().state === "unknown"}>{held().detail ?? "Waiting for the model change…"}</PhoneNotice>}</Show>
    <CatalogStatus data={data}/>
  </>
}

function Providers(props: Page) {
  const data = props.data
  const phone = data.phone
  const detail = data.detail
  const [auth, setAuth] = createSignal<ProviderAuthState>({ phase: "loading", integrations: [] })
  const owner = createReadOnlyProviderAuthController({
    scope: detail.remote.scope, target: data.target, connectionKind: () => detail.state().connection.kind, transportKind: () => detail.state().transport.kind,
    request: (scope, operation, input) => data.store.link.request(scope, operation, { input }), changed: setAuth,
  })
  createEffect(on([data.owner, detail.online], owner.sync))
  onCleanup(owner.dispose)
  const [term, filter] = createSignal("")
  const rows = createMemo(() => groupProviders(auth().integrations, data.catalog()))
  const visible = createMemo(() => rows().filter(row => `${row.name} ${row.id} ${row.methods.join(" ")}`.toLowerCase().includes(term().toLowerCase().trim())))
  const accounts = createMemo(() => flattenProviderAccounts(auth().integrations))
  const provider = createMemo(() => rows().find(row => (row.integrationID ?? row.id) === phone.target.itemID))
  const canConnect = () => data.target() && detail.online() && auth().phase !== "sending"
  const manage = (event: MouseEvent) => {
    const target = data.target()
    if (target && canConnect() && event.currentTarget instanceof HTMLElement) phone.connect(target, event.currentTarget)
  }
  return <div aria-busy={detail.online() && !!data.target() && (auth().phase === "loading" || auth().phase === "sending")}>
    <Show when={phone.id === "providers"} fallback={<>
      <p class="pd-prose">Choose the provider and profile.</p>
      <Show when={provider()} fallback={<Show when={phone.target.itemID && auth().phase === "ready"}><PhoneNotice>The selected provider is not listed. Choose another integration.</PhoneNotice></Show>}>{item => <>
        <PhoneSection title={item().name}/>
        <p class="pd-prose">{item().methods.join(" · ") || "Configure credentials on the connected machine."}</p>
        <For each={item().integration?.providers ?? [item().id]}>{providerID => <PhoneRow title="Models" icon="cpu" value={providerID} onClick={() => phone.go("models", { itemID: providerID })}/>}</For>
        <PageList items={accounts().filter(row => row.integrationID === item().integrationID)}>{row => <>
          <PhoneRow title={row.profileName} value={row.state} detail={`${row.kind}${row.active ? " · default" : ""}`} icon="user"/>
          <Show when={row.canRefresh}><PhoneRow title={`Refresh ${row.profileName}`} icon="refresh" disabled={auth().phase !== "ready" || !detail.online()} onClick={() => owner.refreshProfile(row.integrationID, row.profileName)}/></Show>
        </>}</PageList>
      </>}</Show>
      <PhoneRow title="Choose provider" icon="list" value="Registry" onClick={() => phone.go("providers")}/>
      <PhoneRow title="Sign in" icon="key" value="Choose method" disabled={!canConnect()} popup onClick={manage}/>
      <PhoneRow title="Manual code" icon="code" value="Provider setup" disabled={!canConnect()} popup onClick={manage}/>
      <PhoneRow title="Add MCP server" icon="server" onClick={() => phone.go("mcp", { itemID: "add" })}/>
      <PhoneRow title="Permissions" icon="shield" value="Review" onClick={() => phone.go("setprivacy")}/>
    </>}>
      <p class="pd-prose">Profiles and available models</p>
      <Search label="Search providers" value={term()} onChange={filter}/>
      <PageList items={visible()} fallback={auth().phase === "ready" && <PhoneNotice>No matching providers.</PhoneNotice>}>{item => <PhoneRow title={item.name} detail={item.integration ? providerLine(item) : `${item.modelCount} models · account not reported`} value={item.connected ? "Connected" : item.methods.length ? "Connect" : "Setup"} icon="file" valueTone={item.connected ? "success" : undefined} onClick={() => phone.go("connect", { itemID: item.integrationID ?? item.id })}/>}</PageList>
      <PhoneRow title="Connect provider" icon="plus" disabled={!canConnect()} popup onClick={manage}/>
    </Show>
    <Show when={auth().phase === "loading" || auth().phase === "sending"}><PhoneNotice>Reading provider profiles…</PhoneNotice></Show>
    <Show when={auth().message}>{label => <PhoneNotice error={auth().phase !== "ready"}>{label()}</PhoneNotice>}</Show>
    <PhoneRow title="Refresh provider profiles" icon="refresh" disabled={!canConnect() || auth().phase === "loading"} onClick={owner.reload}/>
    <CatalogStatus data={data}/>
  </div>
}

function Agents(props: Page) {
  const data = props.data
  const phone = data.phone
  const memory = useComposerMemory()
  const detail = data.detail
  const [pending, setPending] = createSignal(false)
  const [term, filter] = createSignal("")
  const key = () => memory.scope(data.target())
  const agent = () => memory.context(key()).agent ?? detail.view()?.agent ?? detail.session()?.agent
  const listed = createMemo(() => data.catalog()?.agents.filter(item => !item.hidden) ?? [])
  const choices = createMemo(() => listed().filter(item => item.mode !== "subagent"))
  const chosen = createMemo(() => listed().find(item => item.id === phone.target.itemID))
  const visible = createMemo(() => listed().filter(item => `${item.id} ${item.name} ${item.description ?? ""}`.toLowerCase().includes(term().trim().toLowerCase())))
  const insert = useDraftMention(phone)
  const mention = (id: string) => {
    if (!writable() || chosen()?.id !== id) return
    const option = optionsForTrigger("@", id, data.catalog(), []).find(row => row.kind === "agent" && row.value === id)
    if (option) insert(option)
  }
  const writable = () => data.ready() && !pending() && !data.held("agent") && !memory.submitting().has(key())
  const choose = async (id: string) => {
    const target = data.target()
    if (!target || !writable() || !choices().some(item => item.id === id) || agent() === id) return
    const scoped = key()
    if ("workspaceID" in target) {
      memory.update(scoped, { agent: id })
      phone.notify(`${id} selected for the new chat.`)
      return
    }
    const owns = detail.ticket()
    const old = memory.context(scoped).agent
    setPending(true)
    const ok = await data.store.switchAgent(id)
    if (!owns()) return
    setPending(false)
    if (ok && old === memory.context(scoped).agent) memory.update(scoped, { agent: undefined })
    phone.notify(ok ? `Switched to ${id}.` : data.failure("agent") ?? "The agent change was not confirmed.", !ok)
  }
  return <Show when={phone.id === "setagents"} fallback={<>
    <Show when={chosen()} fallback={<>
      <Show when={phone.target.itemID && data.catalog()}><PhoneNotice>This agent is no longer in the catalog. Choose an available role.</PhoneNotice></Show>
      <p class="pd-prose">Choose a role for {detail.session() ? "this session" : "the new chat"}.</p>
      <Search label="Search agents" value={term()} onChange={filter}/>
      <PageList items={visible()} fallback={data.catalog() && <PhoneNotice>No matching agents.</PhoneNotice>}>{row => <PhoneRow title={row.name} detail={row.description ?? row.id} value={row.mode === "subagent" ? "Subagent" : agent() === row.id ? "Active" : undefined} icon={agent() === row.id ? "check" : "file"} tone={agent() === row.id ? "accent" : "muted"} onClick={() => phone.go("agents", { itemID: row.id, sessionID: detail.session()?.id })}/>}</PageList>
    </>}>{row => <>
      <article class="pd-fact"><strong>{row().name}</strong>{row().id} · {row().mode === "all" ? "Primary and subagent" : row().mode === "subagent" ? "Subagent only" : "Primary"}<p>{row().description}</p><p>{modelLabel(row().model)}</p></article>
      <Show when={row().mode !== "subagent"}>
        <PhoneButton disabled={!writable() || agent() === row().id} busy={pending()} onClick={() => void choose(row().id)}>{agent() === row().id ? "Active" : `Use ${row().name}`}</PhoneButton>
      </Show>
      <Show when={row().mode !== "primary" && row().id !== "btw"}><PhoneRow title="Mention in draft" detail="Send the message from the composer when ready." icon="at" disabled={!writable()} onClick={() => mention(row().id)}/></Show>
      <Show when={row().id === "btw"}><PhoneRow title="Side conversation" icon="chat" onClick={() => phone.go("btw", { sessionID: detail.session()?.id })}/></Show>
      <PhoneRow title="All agents" icon="team" onClick={() => phone.go("agents")}/>
    </>}</Show>
    <Show when={data.held("agent")}>{held => <PhoneNotice>{held().detail ?? "Waiting for the agent change…"}</PhoneNotice>}</Show>
    <PhoneRow title="Manage agents" value="Settings" icon="settings" onClick={() => phone.go("setagents")}/>
    <CatalogStatus data={data}/>
  </>}>
    <AgentDefaults data={data} choices={choices()} agent={agent()}/>
  </Show>
}

function AgentDefaults(props: Page & { choices: NonNullable<ReturnType<Data["catalog"]>>["agents"]; agent?: string }) {
      const data = props.data
      const phone = data.phone
      const settings = useAgentSettings()
      const options = createMemo(() => {
        const current = settings.status()?.defaultAgent
        return [...(current && !props.choices.some(item => item.id === current) ? [{ id: current, label: current, disabled: true }] : []), ...props.choices.map(row => ({ id: row.id, label: row.name }))]
      })
      return <div aria-busy={settings.reading() || settings.saving()}>
        <p class="pd-prose">New Sessions on this machine · {runtimeName(settings.status()?.runtime)}</p>
        <Show when={settings.status()} fallback={<PhoneNotice>{settings.reading() ? "Reading agent defaults…" : "Agent defaults not reported. Reconnect to this machine or reopen Settings."}</PhoneNotice>}>{status => <>
          <Pick title="Default role" options={options()} value={status().defaultAgent} disabled={settings.saving() || !data.ready()} onChange={defaultAgent => void settings.save({ defaultAgent })}/>
          <SwitchRow title="Skills" value={status().skills} disabled={settings.saving()} onChange={skills => void settings.save({ skills })}/>
          <SwitchRow title="Memory" value={status().memory} disabled={settings.saving()} onChange={memory => void settings.save({ memory })}/>
        </>}</Show>
        <Show when={settings.failure()}>{label => <PhoneNotice error>{label()}</PhoneNotice>}</Show>
        <PhoneRow title="Session agent" value={props.agent} icon="user" onClick={() => phone.go("agents")}/>
        <PhoneRow title="Installed skills" value={data.catalog()?.skills.length.toLocaleString()} icon="sparkles" onClick={() => phone.go("skills")}/>
        <PhoneRow title="Recall" icon="bookmark" onClick={() => phone.go("recall")}/>
        <CatalogStatus data={data}/>
      </div>
}

function Skills(props: Page) {
  const data = props.data
  const phone = data.phone
  const insert = useDraftMention(phone)
  const detail = data.detail
  const [query, search] = createSignal("")
  const [mode, setMode] = createSignal<SkillFilterMode>("all")
  const [review, request] = createSignal<{ pair: SkillPair; index: 0 | 1; revision: number; owner?: string }>()
  const [pending, setPending] = createSignal(false)
  const [instructions, reveal] = createSignal(false)
  const revision = () => detail.view()?.skillRevision ?? 0
  const scope = createMemo(() => {
    const device = detail.remote.scope()
    const sessionID = detail.view()?.id
    if (device && sessionID && detail.current() && detail.view()?.scope !== "standalone") return { ...device, sessionID }
    return undefined
  }, undefined, { equals: (a, b) => a?.deviceID === b?.deviceID && a?.generation === b?.generation && a?.sessionID === b?.sessionID })
  const canChange = () => data.ready() && !!scope() && !data.held("skill") && !pending()
  const state = createSkillsSessionController({ scope, skillRevision: revision, canActivate: canChange, readSessionSkills: data.store.readSessionSkills, activateSkill: data.store.activateSkill })
  const choose = (id: string) => phone.go("skill", { itemID: id, sessionID: detail.session()?.id, revision: data.owner() })
  const rows = createMemo(() => filterSkills(data.catalog(), state.sessionSkills(), query(), mode()))
  const selected = () => rows().find(row => row.id === phone.target.itemID)
  const active = () => state.sessionSkills()?.active.find(row => row.id === phone.target.itemID)
  const pairs = () => state.sessionSkills()?.conflicts ?? []
  const valid = () => {
    const choice = review()
    return choice && pairs().includes(choice.pair) && choice.owner === data.owner() && choice.revision === revision() && !!scope() ? choice : undefined
  }
  const resolve = async () => {
    const choice = valid()
    const owner = scope()
    if (!choice || !owner || !canChange() || state.activating()) return
    const owns = detail.ticket()
    setPending(true)
    const current = await data.store.readSkillConflicts(owner, AbortSignal.timeout(10_000)).catch(() => undefined)
    if (!owns()) return
    const samePair = current?.some(pair => pair.every((item, i) => item.id === choice.pair[i]?.id && item.activationMessageID === choice.pair[i]?.activationMessageID))
    if (choice !== valid() || !samePair || !detail.current()) {
      request(undefined)
      setPending(false)
      state.refresh()
      phone.notify("Active instructions changed or could not be confirmed. Review them again.", true)
      return
    }
    const winner = choice.pair[choice.index].id
    const loser = choice.pair[choice.index === 0 ? 1 : 0].id
    const result = await data.store.resolveSkillConflict(owner, winner, loser)
    if (!owns()) return
    setPending(false)
    request(undefined)
    phone.notify(result.message, result.status !== "ok")
    state.refresh()
  }
  const blocked = () => !canChange() || state.activating()
  const open = () => phone.go("sessionSkills", { sessionID: detail.session()?.id })
  const filtered = () => state.sessionSkills()?.active.filter(item => `${item.id} ${item.name}`.toLowerCase().includes(query().toLowerCase().trim())) ?? []
  return <div aria-busy={!!scope() && !state.sessionSkills() && !state.sessionSkillsError()}>
    <Switch>
      <Match when={phone.id === "sessionSkills"}>
        <Show when={scope()} fallback={<NeedChat phone={phone} reason={detail.view()?.scope === "standalone" ? "Choose a workspace chat to load skills." : "Open a connected chat to read its active instructions."}/>}>
          <p class="pd-prose">Active instructions for this session</p>
          <Search label="Find active skills" value={query()} onChange={search}/>
          <PageList items={filtered()} fallback={state.sessionSkills() && <PhoneNotice>No matching active skills.</PhoneNotice>}>{row => <PhoneRow title={row.name} detail={row.id} value="Loaded" icon="file" onClick={() => choose(row.id)}/>}</PageList>
          <Show when={pairs().length}>
            <PhoneSection title="Conflicts"/>
            <PageList items={pairs()} size={5}>{pair => <article class="pd-fact">
              <strong>Choose one set of instructions for this chat</strong>
              <For each={[0, 1] as const}>{index => <>
                <PhoneRow title={pair[index].name} value={resolveSkillSourceLabel(pair[index], data.catalog()?.skills).label} detail={pair[index].id} onClick={() => choose(pair[index].id)}/>
                <PhoneButton tone="secondary" disabled={blocked()} onClick={() => request({ pair, index, revision: revision(), owner: data.owner() })}>Keep {pair[index].id}</PhoneButton>
              </>}</For>
              <Show when={valid()?.pair === pair ? valid() : undefined}>{choice => <Confirm title="Apply this choice?" submit="Keep skill" disabled={blocked()} busy={pending()} onCancel={() => request(undefined)} onConfirm={() => void resolve()}>
                Keep {pair[choice().index].id} and deactivate {pair[choice().index === 0 ? 1 : 0].id} for {detail.session()?.title}.
              </Confirm>}</Show>
            </article>}</PageList>
          </Show>
          <Show when={review() && !valid()}><PhoneNotice>The selection changed. Review the current pair.</PhoneNotice></Show>
        </Show>
        <PhoneRow title="All skills" icon="list" onClick={() => phone.go("skills")}/>
      </Match>
      <Match when={phone.id === "skill" && !!(selected() || active()) && (!phone.target.revision || phone.target.revision === data.owner())}>
        <article class="pd-fact" data-note><strong>{selected()?.name ?? active()?.name}</strong>{selected()?.description}<p>{phone.target.itemID}</p></article>
        <PhoneRow title="Activation" value={active() ? "Active" : selected()?.autoinvoke === true ? "Automatic" : selected()?.autoinvoke === false ? "Manual" : "No activation rule"} icon="sparkles"/>
        <PhoneRow title="Scope" value={selected()?.scope ?? "Scope unknown"} icon="folder"/>
        <PhoneRow title="Inspect source" icon="file" value={skillSourceLabel(selected()?.source) ?? "Details"} onClick={() => reveal(value => !value)}/>
        <Show when={instructions()}>
          <Show when={active()} fallback={<PhoneNotice>Full instructions are only reported for active skills. Inspect the skill on the connected machine.</PhoneNotice>}>{item => <>
            <Code title={item().name} text={item().content}/>
            <PhoneRow title="Open activation" icon="chat" onClick={() => { const id = scope()?.sessionID; if (id) phone.openSession(id, item().activationMessageID) }}/>
          </>}</Show>
        </Show>
        <Show when={selected()}>{skill => <>
          <PhoneRow title="Use in draft" value="Insert" icon="plus" disabled={!data.ready()} onClick={() => { if (data.ready() && selected()?.id === skill().id) insert({ kind: "skill", value: skill().id, label: skill().name }) }}/>
          <Show when={!active() && state.sessionSkills()}><PhoneButton disabled={blocked()} onClick={() => { if (!blocked() && !active()) void state.activate(skill().id) }}>Activate in this Session</PhoneButton></Show>
        </>}</Show>
        <PhoneRow title="Session skills" icon="list" value={selected()?.conflict ? "Review conflict" : undefined} onClick={open}/>
      </Match>
      <Match when={phone.id === "skills" || phone.id === "skill"}>
        <p class="pd-prose">{phone.id === "skill" ? phone.target.itemID ? "This skill is no longer available for this target. Choose a current skill." : "Choose a skill to see its instructions." : "Repository and global tools"}</p>
        <Search label="Search skills" value={query()} onChange={search}/>
        <Pick title="Show" value={mode()} options={[{ id: "all", label: "All skills" }, { id: "active", label: "Active" }, { id: "slash", label: "Slash commands" }, { id: "conflicts", label: "Conflicts" }]} onChange={setMode}/>
        <PageList items={rows()} fallback={data.catalog() && <PhoneNotice>No matching skills.</PhoneNotice>}>{row => <PhoneRow title={row.name} detail={skillLine(row)} value={row.scope} icon="file" onClick={() => choose(row.id)}/>}</PageList>
        <PhoneRow title="Session skills" icon="file" value={state.sessionSkills()?.active.length.toLocaleString()} onClick={open}/>
      </Match>
    </Switch>
    <Show when={scope()}>
      <Show when={!state.sessionSkills() && !state.sessionSkillsError()}><PhoneNotice>Reading active skills…</PhoneNotice></Show>
      <Show when={state.sessionSkillsError()}>{text => <PhoneNotice error>{text()}</PhoneNotice>}</Show>
      <Show when={state.activationStatus() || data.held("skill")}><PhoneNotice>{data.held("skill")?.detail ?? state.activationStatus()}</PhoneNotice></Show>
      <PhoneRow title="Refresh active skills" icon="refresh" disabled={pending() || state.activating()} onClick={state.refresh}/>
    </Show>
    <CatalogStatus data={data}/>
  </div>
}

function Plugins(props: Page) {
  const data = props.data
  const [query, search] = createSignal("")
  const [open, select] = createSignal<string>()
  const items = createMemo(() => filterPluginCatalog(data.catalog(), query()))
  return <>
    <p class="pd-prose">Runtime extensions</p>
    <Search label="Search plugins and tools" value={query()} onChange={search}/>
    <PageList items={items()} fallback={data.catalog() && <PhoneNotice>{data.catalog()?.plugins ? "No matching plugins." : "The machine did not report a plugin catalog."}</PhoneNotice>}>{row => <>
      <PhoneRow title={row.id} value={row.kind ?? "Details"} icon="file" onClick={() => select(value => value === row.key ? undefined : row.key)}/>
      <Show when={row.key === open()}>
        <PageList items={row.tools ?? []} fallback={<PhoneNotice>{row.tools ? "This plugin reports no tools." : "Tools not reported."}</PhoneNotice>}>{tool => <p class="pd-fact">{tool}</p>}</PageList>
      </Show>
    </>}</PageList>
    <PhoneRow title="Add integration" value="Connect" icon="plug" onClick={() => data.phone.go("connect")}/>
    <PhoneRow title="MCP servers" icon="server" onClick={() => data.phone.go("mcp")}/>
    <PhoneRow title="Browser tools" icon="globe" onClick={() => data.phone.go("browser")}/>
    <PhoneRow title="Integration settings" icon="settings" onClick={() => data.phone.go("setintegrations")}/>
    <p class="pd-detail">Install or remove a plugin on the machine that runs YCoding.</p>
    <CatalogStatus data={data}/>
  </>
}

export function Catalog(props: PhoneProps) {
  const data = useCatalog(props)
  switch (props.id) {
    case "models": case "setmodels": case "profile": case "variants": return <Models data={data}/>
    case "providers": case "connect": return <Providers data={data}/>
    case "agents": case "setagents": return <Agents data={data}/>
    case "skills": case "skill": case "sessionSkills": return <Skills data={data}/>
    case "plugins": return <Plugins data={data}/>
    default: return null
  }
}
