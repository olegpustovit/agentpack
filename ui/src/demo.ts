// Prototype only (branch proto/metro, never merge): runs the real UI with no gateway.
// The data is tests/helpers.ts mockAPI itself, driven through a fake Playwright page.
import type { Page } from "@playwright/test"
import blobImage from "../tests/fixtures/blank-terminal.png?inline"
import transcript from "../../testdata/acp/full.jsonl?raw"
import { CREW } from "./features/crew/squish"
import { seedCrew } from "./features/crew/store"
import { fleetNodes, fleetSessions, mockAPI, session } from "../tests/helpers"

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

// Personal agents (crew lane): three seeded, some chats started with them.
seedCrew([
  // The lab's own Pip, Honey and Orbie: same seeds and traits.
  { id: "pip", name: "Pip", seed: 7, traits: CREW[0]!, harness: "claude", model: "Opus 5.5", instructions: "Review before you write. Keep diffs small.", project: "alpha" },
  { id: "honey", name: "Honey", seed: 12, traits: CREW[1]!, harness: "codex", model: "GPT-6.2 Sol", instructions: "Write release notes and docs in plain English.", project: "" },
  { id: "orbie", name: "Orbie", seed: 64, traits: CREW[6]!, harness: "claude", model: "Sonnet 5.5", instructions: "Run the checks overnight and report only failures.", project: "" },
], Object.fromEntries(chats.flatMap((row, index) => index % 4 === 0 ? [[row.id, ["pip", "honey", "orbie"][(index / 4) % 3]!]] : [])))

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

// Same overrides as the review captures, on top of the shared fixtures.
function override(url: URL, method: string): Reply | undefined {
  const path = url.pathname
  if (method !== "GET") return
  if (path === "/api/sessions") {
    const node = url.searchParams.get("node")
    return { json: node ? chats.filter((row) => "node_id" in row && row.node_id === node) : chats }
  }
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
  if (path.endsWith("/conversation")) return { body: transcript, contentType: "application/x-ndjson" }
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
  const replaced = override(url, method)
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
