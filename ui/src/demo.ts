// Prototype only (branch proto/metro, never merge): runs the real UI with no gateway.
// The data is tests/helpers.ts mockAPI itself, driven through a fake Playwright page.
import type { Page } from "@playwright/test"
import blobImage from "../tests/fixtures/blank-terminal.png?inline"
import transcript from "../../testdata/acp/full.jsonl?raw"
import { CREW } from "./features/crew/squish"
import { assignChat, seedCrew, seedMemory, type CrewAgent, type Memory, type Wake } from "./features/crew/store"
import { getThreads, onThreads, seedThreads, updateThread } from "./features/threads/store"
import { fleetNodes, fleetProjects, fleetSessions, identity, machineInfo, mockAPI, session } from "../tests/helpers"

function memoryStorage(): Storage {
  const data: Record<string, string> = {}
  // Methods are non-enumerable so Object.keys(storage) lists only the saved keys, as the real one does.
  return Object.defineProperties(data, {
    getItem: { value: (key: string) => (Object.hasOwn(data, key) ? data[key] : null) },
    setItem: { value: (key: string, value: unknown) => { data[key] = String(value) } },
    removeItem: { value: (key: string) => { delete data[key] } },
    clear: { value: () => { for (const key of Object.keys(data)) delete data[key] } },
    key: { value: (index: number) => Object.keys(data)[index] ?? null },
    length: { get: () => Object.keys(data).length },
  }) as unknown as Storage
}
for (const name of ["localStorage", "sessionStorage"])
  Object.defineProperty(window, name, { configurable: true, value: memoryStorage() })
// persist.ts already treats a throwing IndexedDB as blocked.
Object.defineProperty(window, "indexedDB", { configurable: true, value: undefined })
// A sandboxed frame throws on access, so the app must not see it at all.
delete (Navigator.prototype as { serviceWorker?: unknown }).serviceWorker
navigator.sendBeacon = () => true

// Never connects: events and terminals stay quiet.
class Silent extends EventTarget {
  readyState = 0
  binaryType = "blob"
  close() {}
  send() {}
}
Object.assign(window, { EventSource: Silent, WebSocket: Silent })

// The artifact sandbox has no allow-forms, so a native submit never fires. Raise the event by hand.
const submit = (form: HTMLFormElement, submitter?: HTMLElement) =>
  form.dispatchEvent(new SubmitEvent("submit", { bubbles: true, cancelable: true, submitter }))
HTMLFormElement.prototype.requestSubmit = function (submitter) { submit(this, submitter ?? undefined) }
window.addEventListener("click", (event) => {
  const button = (event.target as Element).closest?.("button")
  if (event.defaultPrevented || button?.type !== "submit" || !button.form) return
  event.preventDefault()
  submit(button.form, button)
})

type Reply = { json?: unknown; body?: BodyInit; contentType?: string; status?: number }
type Route = {
  request(): { url(): string; method(): string; postDataJSON(): unknown }
  fulfill(reply: Reply): Promise<void>
  abort(): Promise<void>
}
let handle: (route: Route) => Promise<void>
void mockAPI({ route: async (_: string, handler: typeof handle) => { handle = handler } } as unknown as Page, { fleet: true })

const tasks = [
  "Fix the reattach replay after a gateway restart", "Gateway compression for peer proxy", "Rename the lock file fields",
  "Why does the Safari app lose focus?", "Add a Windows installer check", "Trim startup time for Codex", "Usage chart shows yesterday twice",
  "Review the replication field policies", "Draft release notes for dev.80",
]
const chats = [session, ...["local", ...fleetNodes.map((node) => node.id)].flatMap(fleetSessions)]
  .map((row, index) => ({
    ...row, transport: "acp",
    title: tasks[index % tasks.length],
    conversation_state: row.id === "local-one" || row.id.endsWith("alpha-claude") && index < 2 ? "needs_you" : index % 11 === 2 ? "working" : "idle",
    last_used: new Date(Date.now() - index * index * 600_000).toISOString(),
  }))

// Open with #/?noagents for the app of someone who has no agents.
const noAgents = location.hash.includes("noagents")

// Personal agents (crew lane): three seeded, some chats started with them.
if (!noAgents) seedCrew(CREW_SEEDS(), { "local-one": "pip" })

// The builds the agents' threads started.
const builds = [
  { chat: 1, agent: "pip", title: "Cut the v0.14.7 changelog", state: "working" },
  { chat: 3, agent: "pip", title: "Check installers on Windows", state: "idle" },
  { chat: 5, agent: "pip", title: "Port the Galley tokens to the app", state: "working" },
].map(({ chat, agent, title, state }) => {
  const row = chats[chat]!
  row.title = title
  row.conversation_state = state
  row.harness = "claude"
  return { id: row.id, agent }
})

// The changelog build fans out: two subagents and one agentpack helper chat, its second level.
const lead = chats[1]!
Object.assign(lead, { subagents: [{ id: "sub-commits", title: "Read the commits since v0.14.6", state: "running" }, { id: "sub-notes", title: "Group the fixes by area", state: "running" }] })
const helper = chats[8]!
Object.assign(helper, { parent_id: lead.id, title: "Run the release checks on Windows", conversation_state: "working", harness: "codex", closed_at: undefined, state: { ...helper.state, running: true } })
const fanOut = (title: string) => [
  { kind: "prompt", payload: { text: { text: title } } },
  { kind: "agent_message_chunk", payload: { text: { text: "Splitting this: two helpers read and group the commits, a Codex helper runs the release checks." } } },
  { kind: "subagent_update", payload: { sessionUpdate: "subagent_update", sessionId: "sub-commits", title: "Read the commits since v0.14.6", capabilities: { cancel: {} }, state: { state: "running" } } },
  { kind: "tool_call", payload: { sessionUpdate: "tool_call", toolCallId: "t-commits", title: "Task: Read the commits since v0.14.6", kind: "think", status: "in_progress", content: [{ type: "session", sessionId: "sub-commits" }] } },
  { kind: "subagent_update", payload: { sessionUpdate: "subagent_update", sessionId: "sub-notes", title: "Group the fixes by area", capabilities: { cancel: {} }, state: { state: "running" } } },
  { kind: "tool_call", payload: { sessionUpdate: "tool_call", toolCallId: "t-notes", title: "Task: Group the fixes by area", kind: "think", status: "in_progress", content: [{ type: "session", sessionId: "sub-notes" }] } },
  { kind: "tool_call", payload: { sessionUpdate: "tool_call", toolCallId: "t-helper", title: "run_helper", kind: "other", status: "completed", rawOutput: { session_id: helper.id } } },
  { kind: "agent_message_chunk", payload: { _subagent: "sub-commits", text: { text: "Reading 41 commits." } } },
  { kind: "tool_call", payload: { _subagent: "sub-commits", sessionUpdate: "tool_call", toolCallId: "t-log", title: "git log v0.14.6..HEAD", kind: "execute", status: "in_progress" } },
  { kind: "agent_message_chunk", payload: { _subagent: "sub-notes", text: { text: "Grouping fixes into sync, installers and the web UI." } } },
]

const said = (by: string | undefined, text: string) => ({ kind: by ? "agent_message_chunk" : "user_message_chunk", data: { by, text: { text } } })
const build = (index: number) => ({ kind: "build", data: { sessionId: builds[index]!.id } })
const hours = (n: number) => Date.now() - n * 3_600_000
const thread = (id: string, title: string, agents: string[], at: number, items: { kind: string; data: unknown }[]) =>
  ({ id, title, agents, at, items: items.map((item, index) => ({ ...item, seq: index + 1 })) })

if (!noAgents) {
  for (const { id, agent } of builds) assignChat(id, agent)
  seedThreads([
    thread("weekly-release", "Weekly release", ["pip", "honey"], hours(0.2), [
      said(undefined, "Ship v0.14.7 this week. Pip takes the code, Honey writes the notes."),
      said("pip", "I'm starting two builds: the changelog here, and an installer check on Windows."),
      build(0),
      build(1),
      said("pip", "Windows passes. The installer writes to `~/.local/bin` and leaves PATH alone."),
      said("honey", "Draft notes are ready: install commands first, then four fixes and one change to peer sync."),
      said(undefined, "Keep the sync line short."),
      said("honey", "Done. It now reads: “Peers pair on first contact.” Publishing is all that's left."),
      // Agents never run commands: publishing is a build, and Pip's charter says builds = ask.
      { kind: "permission", data: { by: "pip", scope: "agentpack on Gateway machine · Claude · done when every machine shows Synced", requestId: "publish", tool: "start_build", summary: "Publish v0.14.7 and roll it out", options: [{ id: "deny", label: "Not now", kind: "reject_once" }, { id: "allow", label: "Start", kind: "allow_once" }] } },
    ]),
    thread("galley", "Plan the Galley rollout", ["pip"], hours(1), [
      said(undefined, "Plan the Galley rollout. Nothing may get slower."),
      said("pip", "Three steps: tokens, then the chat, then System. Each ships on its own."),
      said(undefined, "Start with tokens."),
      said("pip", "On it. The size budget stays at 30 KB of CSS."),
      build(2),
      said("pip", "Colour and type are ported. Next is spacing."),
    ]),
    thread("inbox", "Inbox triage", ["orbie"], hours(19), [
      said(undefined, "Go through last night's check failures."),
      said("orbie", "Seven reports, two causes."),
      said("orbie", "Five are one flaky peer pull on kyiv-grid. Two are an expired Cursor sign-in."),
      said(undefined, "Retry the pull and remind me about Cursor."),
      said("orbie", "The retry passed."),
      said("orbie", "Cursor still needs you to sign in under System. Nothing else is open."),
    ]),
  ])
}

const select = (id: string, name: string, currentValue: string, options: string[][]) =>
  ({ type: "select", id, name, currentValue, options: options.map(([value, label]) => ({ value, name: label })) })

// Hourly rows for whatever window is asked, with a working-day shape; deterministic per hour.
// It fills days still to come too, so a demo opened on a Monday does not show one bar.
function usage(from: number, to: number) {
  const projects = ["agentpack", "artifacts", "deck"]
  // harness, share of the work, USD per million output tokens (-1: reports no cost)
  const agents: [string, number, number][] = [["claude", 10, 25], ["codex", 6, -1], ["cursor", 3, -1], ["grok", 1.4, 6]]
  const hourly = []
  for (let hour = Math.ceil(from / 3600) * 3600; hour < to; hour += 3600) {
    const at = new Date(hour * 1000)
    const awake = at.getHours() >= 9 && at.getHours() < 24 ? 1 : 0
    const day = [0.4, 0.8, 1, 0.7, 1.3, 0.9, 0.35][at.getDay()]!
    for (const [i, [harness, weight, price]] of agents.entries()) {
      const noise = Math.abs(Math.sin(hour / 3600 * (i + 2) * 12.9898))
      if (!awake || noise < 0.45) continue
      const output = Math.round(weight * day * noise * 2600)
      hourly.push({
        hour, node_id: "gateway", harness, folder_id: projects[(at.getDate() + i * (at.getHours() > 17 ? 2 : 0)) % 3]!, model: "",
        turns: 3, sessions: 1, input_tokens: output * 3, output_tokens: output, cache_read_tokens: 0, cache_write_tokens: 0,
        cost_micros: price < 0 ? -1 : output * price, agent_ms: 0,
      })
    }
  }
  return { hourly, sessions: projects.map((name) => ({ node_id: "gateway", folder_id: name, directory: "/work/" + name })), samples: [] }
}

function limits() {
  const after = (hours: number) => new Date(Date.now() + hours * 3_600_000).toISOString()
  const one = (harness: string, label: string, left: number, resetHours: number, days: number) => ({
    harness, state: "available", observed_at: new Date().toISOString(),
    windows: [{ id: harness, label, remaining_percent: left, used_percent: 100 - left, reset_at: after(resetHours), duration_seconds: days * 86_400 }],
  })
  return [one("claude", "Weekly", 64, 76, 7), one("codex", "5-hour", 14, 2.2, 5 / 24), one("cursor", "Monthly", 41, 290, 30), one("grok", "Weekly", 88, 120, 7)]
}

// Closed chats, found by Find.
const older = ["Windows installer signs with the old certificate", "Windows installer leaves a stale PATH entry", "Move the pairing code to the Machines page", "Cache GitHub tag lists"]
  .map((title, index) => ({
    ...session, id: `older-${index}`, node_id: "gateway", reachable: true, transport: "acp", title, directory: "/work/alpha", harness: index % 2 ? "codex" : "claude",
    conversation_state: "idle", last_used: new Date(Date.now() - 864e5 * (9 + index * 6)).toISOString(), closed_at: new Date(Date.now() - 864e5 * (8 + index * 6)).toISOString(),
    state: { ...session.state, running: false },
  }))

// What this visit changed: answers per chat, and the first message of each chat started here.
const answers: Record<string, { kind: string; payload: unknown }[]> = {}
const started: Record<string, string> = {}

function conversation(id: string) {
  // A closed chat asks nothing: its title and one reply.
  const first = started[id] ?? older.find((chat) => chat.id === id)?.title
  // A build an agent started tells its own title's story, in the state its row shows.
  const own = builds.some((row) => row.id === id) ? chats.find((chat) => chat.id === id) : undefined
  if (own) return (own === lead ? fanOut(own.title ?? "") : [
    { kind: "prompt", payload: { text: { text: own.title } } },
    { kind: "agent_message_chunk", payload: { text: { text: own.conversation_state === "working" ? "Reading the project, then I'll make the change and run the checks." : "Done. The installer passes on Windows and leaves PATH alone." } } },
    ...(own.conversation_state === "working"
      ? [{ kind: "tool_call", payload: { toolCallId: "w1", title: "Read CHANGELOG.md", kind: "read", status: "in_progress" } }]
      : [{ kind: "turn_end", payload: { status: "completed" } }]),
  ]).map((entry, index) => JSON.stringify({ seq: index + 1, ts: Date.now() - 60_000 + index * 1000, ...entry })).join("\n") + "\n"
  // The fixture's clock starts at zero, which reads as a turn running for decades.
  // An agent waits at its request, so the two requests end the log.
  const asks = (line: string) => /"kind":"(permission_request|elicitation)"/.test(line)
  const lines = transcript.trim().split("\n")
  const base = first === undefined ? [...lines.filter((line) => !asks(line)), ...lines.filter(asks)].map((line, index) => {
    const entry = JSON.parse(line) as { ts: number }
    return JSON.stringify({ ...entry, seq: index + 1, ts: Date.now() - 120_000 + index * 1000 })
  }) : [
    { seq: 1, ts: Date.now(), kind: "user_message_chunk", payload: { text: { text: first } } },
    { seq: 2, ts: Date.now(), kind: "agent_message_chunk", payload: { text: { text: id in started ? "On it. I'll read the project first." : "Done." } } },
  ].map((entry) => JSON.stringify(entry))
  const added = (answers[id] ?? []).map((entry, index) => JSON.stringify({ seq: 100 + index, ts: Date.now(), ...entry }))
  return [...base, ...added].join("\n") + "\n"
}

// The fixture asks twice: one permission, one question.
function settle(id: string) {
  const row = chats.find((chat) => chat.id === id)
  if (row && (answers[id]?.length ?? 0) >= 2) row.conversation_state = "idle"
}

function answerThread(id: string, requestId: string, optionId: string) {
  picks[id] = [requestId, optionId]
  updateThread(id, (row) => ({ ...row, items: row.items.map((item) => item.kind === "permission" && (item.data as { requestId: string }).requestId === requestId
    ? { ...item, data: { ...(item.data as object), resolved: true, result: { optionId } } } : item) }))
}

// Answers last as long as the tab, reloads included; a sandboxed frame has no storage, but keeps its name.
const picks: Record<string, [string, string]> = {}
const remember = () => { window.name = JSON.stringify({ answers, picks }) }
try {
  const saved = JSON.parse(window.name) as { answers: typeof answers; picks: typeof picks }
  Object.assign(answers, saved.answers)
  for (const id of Object.keys(answers)) settle(id)
  for (const [id, [request, option]] of Object.entries(saved.picks)) answerThread(id, request, option)
} catch {
  // A first visit has nothing saved.
}

// The event stream is silent here, so a change refetches what shows it.
const changed = () => setTimeout(() => void import("./router").then(({ queryClient }) => queryClient.invalidateQueries()), 50)

function post(url: URL, body: Record<string, string>): Reply | undefined {
  const cancel = /^\/api\/sessions\/([^/]+)\/conversation\/cancel$/.exec(url.pathname)
  if (cancel) {
    const row = chats.find((chat) => chat.id === decodeURIComponent(cancel[1]!))
    if (row) row.conversation_state = "idle"
    changed()
    return { json: {} }
  }
  const inThread = /^\/api\/sessions\/([^/]+)\/conversation\/(permission|prompt)$/.exec(url.pathname)
  const thread = inThread && getThreads().find((row) => row.id === decodeURIComponent(inThread[1]!))
  if (inThread && thread) {
    if (inThread[2] === "permission") answerThread(thread.id, body.request_id!, body.option_id!)
    else updateThread(thread.id, (row) => ({ ...row, at: Date.now(), items: [...row.items, { ...said(undefined, body.text!), seq: row.items.length + 1 }] }))
    remember()
    return { json: {} }
  }
  const answered = /^\/api\/sessions\/([^/]+)\/conversation\/(permission|elicitation)$/.exec(url.pathname)
  if (answered) {
    const id = decodeURIComponent(answered[1]!)
    const done = (answers[id] ??= [])
    done.push(answered[2] === "permission"
      ? { kind: "permission_result", payload: { requestId: body.request_id, optionId: body.option_id } }
      : { kind: "elicitation_result", payload: { elicitationId: body.elicitation_id, value: body.value } })
    settle(id)
    remember()
    changed()
    return { json: {} }
  }
  if (url.pathname !== "/api/sessions") return
  const id = body.id || `new-${chats.length}`
  // A personal agent's instructions lead the message; the title is the person's own words.
  const first = body.first_message ?? ""
  const row = {
    ...session, id, node_id: url.searchParams.get("node") ?? "gateway", reachable: true, directory: body.directory!, harness: body.harness!,
    transport: body.transport ?? "acp", title: first.split("\n\n").at(-1) || "New chat", conversation_state: "idle", last_used: new Date().toISOString(),
  }
  started[id] = first.split("\n\n").at(-1)!
  chats.unshift(row)
  changed()
  return { json: row }
}

// Same overrides as the review captures, on top of the shared fixtures.
function override(url: URL, method: string, body: () => Record<string, string>): Reply | undefined {
  const path = url.pathname
  if (method === "POST") return post(url, body())
  if (method !== "GET") return
  const one = /^\/api\/sessions\/([^/]+)$/.exec(path)
  if (one) {
    const row = [...chats, ...older].find((chat) => chat.id === decodeURIComponent(one[1]!))
    if (row) return { json: row }
  }
  if (path === "/api/sessions") {
    if (url.searchParams.get("history")) return { json: { sessions: older, next: "" } }
    const node = url.searchParams.get("node")
    return { json: node ? chats.filter((row) => "node_id" in row && row.node_id === node) : chats }
  }
  if (path === "/api/identity") return { json: { ...identity, node: { ...identity.node, version: "0.14.6" } } }
  if (path === "/api/machine") return { json: { ...machineInfo, version: "0.14.6" } }
  // One healthy project with packages; Build server is in the mesh, oracle-vm is still to add.
  if (path === "/api/projects") {
    const node = url.searchParams.get("node")
    return { json: fleetProjects(node ?? "local").map((row) => row.name !== "alpha" ? row : { ...row, packages: [
      { module: "github.com/obra/superpowers", name: "superpowers", kind: "plugin", direct: true, commit: "4a1f9c2e" },
      { module: "github.com/anthropics/skills", name: "frontend-design", kind: "skill", direct: true, commit: "9b07d511" },
    ] }) }
  }
  if (path === "/api/nodes") return { json: fleetNodes.map((node) => ({ ...node, version: "0.14.6" })) }
  if (path === "/api/library/replication/peers") return { json: { peers: [{ node: "peer-1", mesh: true }], contacts: { "peer-1": { reachable: true, at: new Date().toISOString(), last_sync: new Date().toISOString() } } } }
  if (path === "/api/usage") return { json: usage(Number(url.searchParams.get("from")), Number(url.searchParams.get("to"))) }
  if (path === "/api/limits") return { json: { limits: limits() } }
  const issue = { fingerprint: "f1", title: "Peer pull timed out", status: "open", count: 14, first_seen: new Date(Date.now() - 864e5 * 3).toISOString(), last_seen: new Date(Date.now() - 36e5).toISOString(), counts: [{ node_id: "gateway", count: 14, last_version: "0.14.6" }] }
  if (path === "/api/logs/issues") return { json: [issue] }
  if (path === "/api/logs/issues/f1") return { json: issue }
  if (path === "/api/agents/shared") return { json: { agents: [{ harness: "cursor", state: "expired" }] } }
  if (path.endsWith("/conversation/config-options")) return { json: [
    select("mode", "Permissions", "manual", [["manual", "Manual"], ["acceptEdits", "Accept edits"], ["plan", "Plan"], ["bypass", "Bypass"]]),
    select("model", "Model", "opus", [["opus", "Opus 5.5"], ["sonnet", "Sonnet 5.5"], ["haiku", "Haiku 5.5"]]),
    select("effort", "Effort", "high", [["low", "Low"], ["medium", "Medium"], ["high", "High"]]),
  ] }
  if (path.endsWith("/conversation")) return { body: conversation(decodeURIComponent(path.split("/")[3]!)), contentType: "application/x-ndjson" }
}

// <img> does not go through fetch, so chat attachments are swapped for the fixture image.
new MutationObserver(() => {
  for (const img of document.querySelectorAll<HTMLImageElement>('img[src*="/blobs/"]')) img.src = blobImage
}).observe(document, { subtree: true, childList: true, attributes: true, attributeFilter: ["src"] })

const realFetch = window.fetch.bind(window)
window.fetch = async (input, init) => {
  const request = input instanceof Request ? input : undefined
  const url = new URL(request?.url ?? String(input), "https://demo.invalid")
  if (!url.pathname.startsWith("/api/")) return realFetch(input, init)
  const method = (init?.method ?? request?.method ?? "GET").toUpperCase()
  const respond = ({ json, body, contentType, status = 200 }: Reply) =>
    new Response(json === undefined ? body : JSON.stringify(json), {
      status, headers: { "content-type": contentType ?? "application/json" },
    })
  const replaced = override(url, method, () => { try { return JSON.parse(String(init?.body)) } catch { return {} } })
  if (replaced) return respond(replaced)
  return new Promise<Response>((resolve, reject) => {
    void handle({
      request: () => ({
        url: () => url.href,
        method: () => method,
        postDataJSON: () => { try { return JSON.parse(String(init?.body)) } catch { return {} } },
      }),
      fulfill: async (reply) => resolve(respond(reply)),
      abort: async () => reject(new TypeError("Failed to fetch")),
    })
  })
}

// v6 agent seeds
// A function declaration so the call above can reach it.
function CREW_SEEDS(): CrewAgent[] {
  const here = "Gateway machine"
  return [
    // The lab's own Pip, Honey and Orbie: same seeds and traits.
    { id: "pip", name: "Pip", seed: 7, traits: CREW[0]!, harness: "claude", model: "Opus 5.5", instructions: "Review before you write. Keep diffs small.",
      job: "Ships agentpack releases", brings: ["Cutting a version", "Installer and deploy breakage", "Rollout to your machines"], passes: "Release notes to Honey, red CI to Orbie",
      done: "Every machine shows Synced on the new version", projects: [{ name: "agentpack", machines: [here, "Build server"] }], builds: "ask", max: 2, connectors: ["GitHub"], budget: 60, used: 23 },
    { id: "honey", name: "Honey", seed: 12, traits: CREW[1]!, harness: "codex", model: "GPT-6.2 Sol", instructions: "Write release notes and docs in plain English.",
      job: "Writes release notes and docs", brings: ["Release notes drafts", "Docs that drifted from the code"], passes: "Code changes to Pip",
      done: "Draft is in the thread for you to read", projects: [{ name: "agentpack", machines: [here] }], builds: "never", max: 1, connectors: ["GitHub", "Notion"], budget: 30, used: 6 },
    { id: "orbie", name: "Orbie", seed: 64, traits: CREW[6]!, harness: "claude", model: "Sonnet 5.5", instructions: "Run the checks overnight and report only failures.",
      job: "Watches CI overnight and reports failures", brings: ["Red CI", "Flaky tests", "Expired sign-ins"], passes: "Fixes to Pip",
      done: "Each failure has a cause or a retry result", projects: [{ name: "agentpack", machines: ["Build server"] }], builds: "ask", max: 1, connectors: ["GitHub", "Linear"], budget: 40, used: 31 },
  ]
}

if (!noAgents) {
  const fact = (id: string, scope: Memory["scope"], of: string, text: string, rest: Partial<Memory> = {}): Memory =>
    ({ id, scope, of, text, stated: true, from: "weekly-release", age: "3 d", used: 4, status: "active", ...rest })
  seedMemory([
    fact("m1", "owner", "", "Answer in plain English, shortest first.", { pinned: true, used: 41, age: "26 d", from: "galley" }),
    fact("m2", "owner", "", "Never publish a release without asking.", { pinned: true, used: 12, age: "12 d" }),
    fact("m3", "owner", "", "Quiet hours are 23:00 to 08:00 Kyiv time.", { stated: false, used: 2, age: "5 d", from: "inbox" }),
    fact("m4", "owner", "", "Prefer one summary in the morning over messages overnight.", { stated: false, status: "proposed", used: 0, age: "19 h", from: "inbox" }),
    fact("m5", "agent", "pip", "Ship to machines locally, not through GitHub.", { pinned: true, used: 9 }),
    fact("m6", "agent", "pip", "Run installer checks on Windows before tagging.", { pinned: true, used: 3, age: "2 h" }),
    fact("m7", "agent", "pip", "kyiv-win-1 is updated through PowerShell over OpenSSH.", { stated: false, used: 5 }),
    fact("m8", "project", "agentpack", "The CSS budget is 30 KB gzip and is never raised.", { from: "galley", used: 7, age: "1 h" }),
    fact("m9-old", "project", "agentpack", "Releases are published from GitHub Actions.", { status: "superseded", age: "40 d" }),
    fact("m9", "project", "agentpack", "Releases are built locally with make local-release.", { replaces: "m9-old", age: "9 d", used: 6 }),
    fact("m10", "project", "agentpack", "A release page starts with the install commands.", { status: "proposed", stated: false, used: 0, age: "12 min" }),
    fact("m11", "thread", "weekly-release", "Keep the sync line in the notes short.", { used: 1, age: "20 min" }),
    fact("m12", "thread", "inbox", "The Cursor sign-in has expired; remind me.", { used: 2, age: "19 h", from: "inbox" }),
  ], [
    { id: "w1", agent: "pip", kind: "build finished", when: "in agentpack", thread: "weekly-release", next: "when one ends", last: "40 min ago, ok", on: true },
    { id: "w2", agent: "orbie", kind: "CI", when: "agentpack dev turns red", thread: "inbox", next: "check in 3 min", last: "19 h ago, ok", on: true },
    { id: "w3", agent: "orbie", kind: "schedule", when: "daily 07:00", thread: "inbox", next: "07:00", last: "yesterday, failed", on: false, failures: 3 },
  ] satisfies Wake[])
}

// v6 thread seeds: context, memory, handoffs and wakes for two threads.
type Seed = { kind: string; data: unknown }
const postOf = (item: { data?: unknown }) => (item.data as { text?: { text?: string } }).text?.text ?? ""
// Inserts rows after the post whose text starts with `after` ("" = at the top), then renumbers.
const weave = (items: Seed[], rows: [string, Seed][]) =>
  [...rows.filter(([after]) => !after).map(([, row]) => row), ...items.flatMap((item) => [item, ...rows.filter(([after]) => after && postOf(item).startsWith(after)).map(([, row]) => row)])]
    .map((item, index) => ({ ...item, seq: index + 1 }))
const startOf = (items: { seq?: number; data?: unknown }[], text: string) => items.find((item) => postOf(item).startsWith(text))?.seq ?? 1
if (!noAgents) {
  updateThread("weekly-release", (row) => {
    const items = weave(row.items as Seed[], [
      ["Windows passes", { kind: "handoff", data: { from: "pip", to: "honey", objective: "Write the notes", state: "done", messages: [
        { by: "pip", text: "Notes for v0.14.7 from the changelog build. Done when the install commands lead." },
        { by: "honey", text: "Draft is in docs/release/v0.14.7.md." },
      ] } }],
      ["Draft notes are ready", { kind: "memory-used", data: { ids: ["install", "plain", "tag"] } }],
      ["Keep the sync line", { kind: "memory", data: { by: "pip", id: "short" } }],
      ["Done. It now reads", { kind: "memory", data: { by: "honey", id: "friday" } }],
    ])
    return {
      ...row, items,
      memories: [
        { id: "install", text: "Release notes begin with the install commands.", scope: "project", source: "you, 12 Nov" },
        { id: "plain", text: "Write for users in plain English.", scope: "all agents", source: "you, 3 Oct" },
        { id: "tag", text: "Install URLs pin the release tag.", scope: "project", source: "you, 20 Nov" },
        { id: "short", text: "Keep peer-sync lines to one sentence.", scope: "project", source: "this thread" },
        { id: "friday", text: "Releases go out on Fridays.", scope: "project", source: "inferred here", proposed: true },
      ],
      context: {
        pip: {
          size: 200_000, used: { [startOf(items, "I'm starting")]: 82_400 },
          memories: ["install", "short"], start: 1, results: [],
        },
        honey: { memories: ["install", "plain", "tag"], start: startOf(items, "Draft notes"),
          summary: "Ship v0.14.7. Pip owns the code, Honey the notes. Windows installer passes.", results: [{ name: "Cut the v0.14.7 changelog", tokens: 1_200, seq: startOf(items, "I'm starting") + 1 }] },
      },
    }
  })
  updateThread("inbox", (row) => ({
    ...row,
    items: weave(row.items as Seed[], [
      ["", { kind: "trigger", data: { trigger: "nightly 09:00" } }],
      ["Five are one flaky", { kind: "memory-used", data: { ids: ["failures"] } }],
    ]),
    memories: [{ id: "failures", text: "Report only failures from the overnight checks.", scope: "Orbie", source: "you, 1 Dec" }],
    context: { orbie: { size: 200_000, used: { 3: 18_200, 7: 24_600 }, memories: ["failures"], start: 1, results: [] } },
  }))
}

// "Start" on Pip's request: the build takes the card's place and works. Also replays an answer kept across reloads.
function startPublish() {
  const thread = getThreads().find((row) => row.id === "weekly-release")
  const allowed = (item: { data?: unknown }) => (item.data as { requestId?: string; result?: { optionId?: string } }).requestId === "publish" && (item.data as { result?: { optionId?: string } }).result?.optionId === "allow"
  if (!thread?.items.some(allowed)) return
  const id = "build-publish"
  const title = "Publish v0.14.7 and roll it out"
  started[id] = title
  chats.unshift({ ...chats.find((chat) => chat.id === builds[0]!.id)!, id, title, conversation_state: "working", subagents: [], last_used: new Date().toISOString() } as (typeof chats)[number])
  assignChat(id, "pip")
  updateThread(thread.id, (row) => ({ ...row, at: Date.now(), items: row.items.map((item) => (allowed(item) ? { kind: "build", seq: item.seq, data: { sessionId: id } } : item)) }))
  changed()
}
onThreads(startPublish)
startPublish()
