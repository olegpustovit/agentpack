// Prototype only (branch proto/metro, never merge): runs the real UI with no gateway.
// The data is tests/helpers.ts mockAPI itself, driven through a fake Playwright page.
import type { Page } from "@playwright/test"
import blobImage from "../tests/fixtures/blank-terminal.png?inline"
import transcript from "../../testdata/acp/full.jsonl?raw"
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
  { id: "pip", name: "Pip", seed: 7, traits: { color: "tomato", body: "puff", eyes: "big", mouth: "smile", motion: "stable" }, harness: "claude", model: "Opus 5.5", instructions: "Review before you write. Keep diffs small.", project: "alpha" },
  { id: "honey", name: "Honey", seed: 12, traits: { color: "sun", body: "bear", eyes: "wide", mouth: "smile", motion: "stable" }, harness: "codex", model: "GPT-6.2 Sol", instructions: "Write release notes and docs in plain English.", project: "" },
  { id: "orbie", name: "Orbie", seed: 64, traits: { color: "violet", body: "orbit", eyes: "sleepy", mouth: "smile", motion: "floaty" }, harness: "claude", model: "Sonnet 5.5", instructions: "Run the checks overnight and report only failures.", project: "" },
], Object.fromEntries(chats.flatMap((row, index) => index % 4 === 0 ? [[row.id, ["pip", "honey", "orbie"][(index / 4) % 3]!]] : [])))

const select = (id: string, name: string, currentValue: string, options: string[][]) =>
  ({ type: "select", id, name, currentValue, options: options.map(([value, label]) => ({ value, name: label })) })

// Same overrides as the review captures, on top of the shared fixtures.
function override(url: URL, method: string): Reply | undefined {
  const path = url.pathname
  if (method !== "GET") return
  if (path === "/api/sessions") {
    const node = url.searchParams.get("node")
    return { json: node ? chats.filter((row) => "node_id" in row && row.node_id === node) : chats }
  }
  if (path === "/api/usage") {
    const hour = Math.floor(Date.now() / 3_600_000) * 3600
    // A week with a shape, over three projects.
    return { json: { hourly: [3, 7, 4, 9, 6, 2, 5].map((size, day) => ({
      hour: hour - ((new Date().getDay() + 6) % 7 - day) * 86_400, node_id: "gateway", harness: "claude", folder_id: ["agentpack", "artifacts", "deck"][day % 3], model: "",
      turns: 3, sessions: 1, input_tokens: size * 30_000, output_tokens: size * 11_000,
      cache_read_tokens: 0, cache_write_tokens: 0, cost_micros: 0, agent_ms: 0,
    })), sessions: ["agentpack", "artifacts", "deck"].map((name) => ({ node_id: "gateway", folder_id: name, directory: "/work/" + name })), samples: [] } }
  }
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
