import { readFileSync } from "node:fs"
import { expect, type Page, type WebSocketRoute } from "@playwright/test"

export const conversationImage = readFileSync(new URL("./fixtures/blank-terminal.png", import.meta.url))

// Shared by the gateway specs. Later page.route() calls in a test override these defaults.
export const identity = { node: { id: "gateway", name: "Gateway machine", os: "linux", version: "0" }, auth: "password", tailscale_user: "" }

const launched = "2026-10-26T10:30:00Z"
const started = new Date(Date.now() - 2 * 60 * 60 * 1000).toISOString()

export const session = {
  id: "local-one",
  directory: "/work/my-project",
  harness: "claude",
  mode: "default",
  state: { interactive: true, running: true, restarting: false, shared_input: true, responder: 42, rows: 24, columns: 80, exit_code: 0 },
  started_at: started,
  last_used: started,
}
export const second = { ...session, id: "local-two", directory: "/work/another-project", harness: "codex" }

// Recent folder as /api/projects returns it. Each launch is one harness that ran in the folder.
export function projectRow(directory: string, launches: { harness: string; mode?: string }[] = [{ harness: "codex" }], overrides: Record<string, unknown> = {}) {
  return {
    directory,
    name: directory.split("/").pop(),
    folder_id: `folder-${directory}`,
    available: true,
    unavailable_reason: "",
    last_used: launched,
    launches: launches.map((launch) => ({ harness: launch.harness, mode: launch.mode ?? "default", last_used: launched })),
    packages: [],
    mcp: [],
    modes: [],
    error: "",
    ...overrides,
  }
}

// Audit fixture: 3 machines (this one plus two peers), 4 projects each, 3 harnesses per project.
export const fleetNodes = [
  { id: "peer-1", name: "Build server", online: true },
  { id: "peer-2", name: "oracle-vm", online: true },
]
export const fleetHarnesses = ["claude", "codex", "cursor"]
const fleetProjectNames = ["alpha", "beta", "gamma", "delta"]

function fleetRoot(machine: string) {
  return machine === "local" ? "/work" : "/srv"
}

export function fleetProjects(machine: string) {
  return fleetProjectNames.map((name) => projectRow(`${fleetRoot(machine)}/${name}`, fleetHarnesses.map((harness) => ({ harness }))))
}

export function fleetSessions(machine: string) {
  return fleetProjectNames.flatMap((name) =>
    fleetHarnesses.map((harness) => ({ ...session, id: `${machine}-${name}-${harness}`, node_id: machine === "local" ? identity.node.id : machine, reachable: true, directory: `${fleetRoot(machine)}/${name}`, harness, state: { ...session.state, shared_input: false } })),
  )
}

export const machineInfo = {
  version: "0.9.2", os: "linux", arch: "arm64", cores: 8, memory: 31 * 1024 ** 3, disk_free: 120 * 1024 ** 3, disk_total: 200 * 1024 ** 3,
  agents: [
    { harness: "claude", installed: true, version: "2.1.140" },
    { harness: "codex", installed: true, version: "0.161.0" },
    { harness: "grok", installed: true, version: "0.2.14" },
    { harness: "cursor", installed: false },
  ],
}

// Legacy mockAPI shape: routes the API, records every request, and returns the record.
// `fleet` switches the list endpoints to the audit fixture; `node` selects the machine in each reply.
export async function mockAPI(page: Page, { authenticated = true, unclaimed = false, fleet = false, passthrough = [] }: { authenticated?: boolean; unclaimed?: boolean; fleet?: boolean; passthrough?: string[] } = {}) {
  const requests: { method: string; path: string; query: URLSearchParams; body: unknown }[] = []
  let loggedIn = authenticated
  let claimNeeded = unclaimed
  await page.route((url) => url.pathname.startsWith("/api/") && !passthrough.includes(url.pathname), async (route) => {
    const req = route.request()
    const url = new URL(req.url())
    const body = req.method() === "GET" ? undefined : req.postDataJSON()
    requests.push({ method: req.method(), path: url.pathname, query: url.searchParams, body })
    const machine = url.searchParams.get("node") ?? "local"
    let data: unknown = {}
    if (url.pathname === "/api/config") data = { ui_build_id: "test-build" }
    else if (url.pathname === "/api/status") data = { claimed: !claimNeeded, legacy: false, email: loggedIn ? "owner@example.com" : "", authenticated: loggedIn }
    else if (url.pathname === "/api/login") loggedIn = true
    else if (url.pathname === "/api/claim") {
      expect(body).toMatchObject({ email: "owner@example.com", password: "a-long-test-password" })
      claimNeeded = false
      loggedIn = true
    } else if (url.pathname === "/api/identity") data = identity
    else if (url.pathname === "/api/nodes") data = fleet ? fleetNodes : []
    else if (url.pathname === "/api/library/drafts") data = []
    else if (url.pathname === "/api/library/replication/peers") data = { peers: [], contacts: {} }
    else if (url.pathname === "/api/events") return route.abort()
    else if (url.pathname === "/api/sessions") {
      const list = fleet ? (machine === "local" ? ["local", ...fleetNodes.map((node) => node.id)].flatMap(fleetSessions) : fleetSessions(machine)) : [session, second]
      data = req.method() === "POST" ? { ...session, ...body, id: "created" } : list
    } else if (url.pathname === "/api/projects") data = fleet ? fleetProjects(machine) : [projectRow("/work/previous", [{ harness: "codex" }])]
    else if (url.pathname === "/api/projects/files") data = { files: [], truncated: false }
    else if (url.pathname === "/api/projects/artifacts") data = { directory: url.searchParams.get("directory") ?? "", items: [], extracted: [], extraction: { allowed: false } }
    else if (url.pathname === "/api/projects/artifacts/extract") {
      data = body?.preview_digest
        ? { id: "pkg-1", module: "library/pkg-1", name: body?.name ?? "", revision: "rev-1", spec: "library/pkg-1", changed: true, extracted: true }
        : { preview_digest: "preview-1", paths: [], package_name: body?.name ?? "", definition: "folded", modes: [] }
    } else if (url.pathname === "/api/projects/artifacts/put-back") {
      data = body?.preview_digest ? { restored: true, paths: [] } : { preview_digest: "put-back-1" }
    } else if (url.pathname === "/api/library/catalog") data = { items: [], sources: [] }
    else if (url.pathname === "/api/folders/found") data = []
    else if (url.pathname === "/api/github/accounts") data = { accounts: [] }
    else if (url.pathname === "/api/folders") {
      const path = url.searchParams.get("path")
      const listing = (directory: string, parent: string, entries: unknown[]) => ({
        path: directory, parent, row: projectRow(directory, [], { last_used: "" }), entries, truncated: false,
      })
      if (path === "~/") data = listing("/home/viewer", "/home", [{ name: "projects", hidden: false, pack: false }])
      else if (path === "~/projects/") data = listing("/home/viewer/projects", "/home/viewer", [])
      else return route.fulfill({ status: 404, body: "Folder not found." })
    } else if (url.pathname === "/api/packages") data = req.method() === "POST" ? {} : [{ module: "github.com/acme/tools", commit: "abcd1234" }]
    else if (url.pathname === "/api/settings") data = { running: true, platform: "linux", sharing_enabled: true, allowed_peers: ["tag:server"] }
    else if (url.pathname === "/api/logs/issues") data = []
    else if (url.pathname === "/api/mcp/credentials") data = { credentials: [{ id: "vault-env", label: "OpenAI", kind: "env", status: "connected", names: ["API_KEY"] }] }
    else if (url.pathname === "/api/projects/apps") data = { source: "folded", apps: [], env: [] }
    else if (url.pathname === "/api/settings/sharing") data = { sharing_enabled: body?.enabled }
    else if (url.pathname === "/api/topology") data = { self: { id: "gateway", name: "Gateway machine", os: "linux", relay: "" }, peers: [] }
    else if (url.pathname === "/api/library/packages") {
      data = req.method() === "POST"
        ? { id: "pkg-1", module: "library/pkg-1", name: body?.name ?? "", revision: "rev-1", spec: "library/pkg-1", changed: true }
        : []
    }
    else if (url.pathname === "/api/library/agentpacks") data = []
    else if (url.pathname === "/api/limits") {
      data = { limits: [{ harness: "codex", state: "available", source: "codex app-server account/rateLimits/read", observed_at: new Date().toISOString(), windows: [{ id: "codex/primary", label: "Codex 5h", used_percent: 28, remaining_percent: 72, reset_at: "2026-10-30T16:10:00Z" }] }, { harness: "grok", state: "error", source: "grok agent stdio x.ai/billing", observed_at: new Date().toISOString(), error: "grok billing: authentication required", windows: [] }] }
    } else if (url.pathname === "/api/usage") data = { hourly: [], sessions: [], samples: [] }
    else if (url.pathname === "/api/machine") data = machineInfo
    else if (url.pathname.includes("/conversation")) {
      if (url.pathname.endsWith("/config-options")) return route.fulfill({ json: [] })
      if (req.method() === "GET" && !url.pathname.includes("/blobs/")) return route.fulfill({ body: "", contentType: "application/x-ndjson" })
      if (url.pathname.includes("/blobs/")) return route.fulfill({ body: conversationImage, contentType: "image/png" })
      return route.fulfill({ json: {} })
    } else if (url.pathname === "/api/agent-sessions") data = { sessions: [] }
    // --- /api/crew mocks (personal agents) ---
    else if (url.pathname === "/api/crew/agents") data = { agents: [] }
    else if (url.pathname === "/api/crew/threads") data = { threads: [] }
    else if (url.pathname === "/api/crew/memories") data = { memories: [] }
    else if (url.pathname === "/api/crew/wakes") data = { wakes: [] }
    // --- end /api/crew mocks ---
    await route.fulfill({ json: data })
  })
  return requests
}

// Legacy attachTerminal shape: answers every terminal socket and records the client's messages.
export async function attachTerminal(page: Page, { terminalState = {}, holdReplay = false, initialQuery = "" }: { terminalState?: Record<string, unknown>; holdReplay?: boolean; initialQuery?: string } = {}) {
  const sockets: WebSocketRoute[] = []
  const controls = Object.assign<(string | Buffer)[], { sockets: WebSocketRoute[] }>([], { sockets })
  await page.routeWebSocket("**/api/sessions/*/terminal*", (ws) => {
    sockets.push(ws)
    ws.send(JSON.stringify({ type: "attached", attachment: 42, state: { ...session.state, shared_input: true, responder: 42, ...terminalState } }))
    ws.send(Buffer.from(`READY\r\n${initialQuery}`))
    if (!holdReplay && terminalState.shared_input !== false) ws.send(JSON.stringify({ type: "replay_complete" }))
    ws.onMessage((message) => {
      controls.push(message)
    })
  })
  return controls
}

// Shift keeps the shortcut working when a terminal has focus, where Ctrl+K alone is the shell's kill-line.
export async function openPalette(page: Page) {
  await page.keyboard.press("ControlOrMeta+Shift+K")
  const search = page.getByRole("combobox", { name: "Search sessions and commands" })
  await expect(search).toBeVisible()
  return search
}

export function newChatPicker(page: Page, name: "Project" | "Agent" | "Machine" | "Branch") {
  return page.getByRole("form", { name: "New chat" }).getByRole("button", { name: new RegExp("^" + name + ":") })
}

export async function setNewChatTransport(page: Page, transport: "terminal" | "chat") {
  await newChatPicker(page, "Agent").click()
  await page.getByRole("dialog", { name: "Agent", exact: true })
    .getByRole("button", { name: transport === "terminal" ? "Open in a terminal instead" : "Open as a chat instead" }).click()
}

export async function pickNewChatProject(page: Page, name: string | RegExp) {
  await newChatPicker(page, "Project").click()
  await page.getByRole("dialog", { name: "Project", exact: true }).getByRole("button", { name, exact: true }).click()
}


export type MockAppInstance = { run_id?: string; state: string; port?: number; url?: string; started_at?: number; exit_code?: number; error_code?: string; trace_id?: string; directory?: string; branch?: string; own?: boolean }
export type MockProjectApp = { name: string; run?: string; prepare?: string[]; cwd?: string; url_path?: string; port?: number; instance?: MockAppInstance; instances?: MockAppInstance[] }
export type MockProjectEnv = { name: string; secret?: boolean; optional?: boolean; bound?: boolean; value?: string }
export type ProjectAppsStore = {
  directory: string
  worktree?: { directory: string; branch: string }
  source?: "folded" | "repo" | "snapshot"
  apps: MockProjectApp[]
  env: MockProjectEnv[]
  logs: Record<string, string>
  stream: Record<string, string[]>
  missing?: boolean
}

export const defaultProjectApps = (directory: string): ProjectAppsStore => ({
  directory,
  source: "folded",
  apps: [{
    name: "web",
    run: "bun run dev",
    instance: { run_id: "r-web", state: "stopped" },
    instances: [{
      directory: "/work/my-project-wt",
      branch: "feature",
      state: "running",
      run_id: "r-feature",
      url: "http://localhost:41010/",
      own: false,
    }],
  }],
  env: [{ name: "API_KEY", secret: true, bound: false }],
  logs: { web: "Run: bun run dev\n" },
  stream: { web: ["Ready on port 4000\n"] },
})

export async function routeProjectApps(page: Page, store: ProjectAppsStore) {
  await page.addInitScript(() => {
    class LogFeed extends EventTarget {
      static readonly CLOSED = 2
      static readonly OPEN = 1
      static readonly CONNECTING = 0
      readyState = LogFeed.CONNECTING
      onopen?: () => void
      live = false
      constructor(url: string | URL) {
        super()
        const target = new URL(url, location.origin)
        if (!target.pathname.includes("/api/projects/apps/") || !target.pathname.endsWith("/logs") || target.searchParams.get("follow") !== "1") return
        this.live = true
        const name = decodeURIComponent(target.pathname.split("/").at(-2) ?? "")
        queueMicrotask(() => {
          this.readyState = LogFeed.OPEN
          this.onopen?.()
          const tail = (window as unknown as { __appLogs?: Record<string, string> }).__appLogs?.[name] ?? ""
          const extra = (window as unknown as { __appStream?: Record<string, string[]> }).__appStream?.[name] ?? []
          for (const chunk of [tail, ...extra]) {
            if (chunk) this.dispatchEvent(new MessageEvent("line", { data: chunk }))
          }
        })
      }
      close() { this.readyState = LogFeed.CLOSED }
    }
    const Native = window.EventSource
    const Wrapped = function (url: string | URL, init?: EventSourceInit) {
      const feed = new LogFeed(url)
      if (feed.live) return feed as unknown as EventSource
      return new Native(url, init)
    } as unknown as typeof EventSource
    Object.assign(Wrapped, { CONNECTING: Native.CONNECTING, OPEN: Native.OPEN, CLOSED: Native.CLOSED })
    window.EventSource = Wrapped
  })
  await page.addInitScript((payload) => {
    const data = payload as { logs: Record<string, string>; stream: Record<string, string[]> }
    ;(window as unknown as { __appLogs: Record<string, string> }).__appLogs = data.logs
    ;(window as unknown as { __appStream: Record<string, string[]> }).__appStream = data.stream
  }, { logs: store.logs, stream: store.stream })

  const reply = (directory: string) => {
    const apps = store.apps.map((app) => {
      const instance = app.instance ?? { state: "stopped" }
      const copies = (app.instances ?? []).map((copy) => ({ ...copy, own: copy.directory === directory }))
      const ownCopy = copies.find((copy) => copy.own)
      return {
        ...app,
        instance: directory === store.directory ? instance : (ownCopy ?? instance),
        instances: directory === store.directory
          ? [{ ...instance, directory: store.directory, branch: "main", own: true }, ...copies.filter((copy) => !copy.own)]
          : copies,
      }
    })
    return { source: store.source ?? "folded", apps, env: store.env }
  }

  await page.route("**/api/projects/apps**", async (route) => {
    const req = route.request()
    const url = new URL(req.url())
    if (store.missing) return route.fulfill({ status: 404, body: "not found" })
    const directory = String(url.searchParams.get("directory") ?? req.postDataJSON()?.directory ?? store.directory)
    const nameMatch = /^\/api\/projects\/apps\/([^/]+)(?:\/(start|stop|logs))?$/.exec(url.pathname)
    const name = nameMatch ? decodeURIComponent(nameMatch[1]!) : ""
    const action = nameMatch?.[2]
    if (url.pathname === "/api/projects/apps" && req.method() === "GET") return route.fulfill({ json: reply(directory) })
    if (action === "logs") {
      if (url.searchParams.get("follow") === "1") return route.fulfill({ status: 204, body: "" })
      return route.fulfill({ json: { text: store.logs[name] ?? "", truncated: false } })
    }
    const app = store.apps.find((row) => row.name === name)
    if (req.method() === "PUT") {
      const spec = req.postDataJSON()?.app
      store.apps = store.apps.filter((row) => row.name !== name)
      if (spec) store.apps.push({ ...spec, name, instance: app?.instance })
      store.apps.sort((a, b) => a.name.localeCompare(b.name))
      return route.fulfill({ json: { name, saved: Boolean(spec) } })
    }
    if (action === "stop" && app?.instance) {
      app.instance.state = "stopped"
      app.instance.url = undefined
      const copy = app.instances?.find((row) => row.directory === directory)
      if (copy) { copy.state = "stopped"; copy.url = undefined }
      return route.fulfill({ json: { run_id: app.instance.run_id, state: "stopped" } })
    }
    if (action === "start" && app) {
      const target = directory === store.directory ? (app.instance ??= { state: "stopped" }) : (app.instances ?? []).find((row) => row.directory === directory)
      if (target) {
        Object.assign(target, { state: "running", run_id: "r-live", url: "http://localhost:4000/", started_at: Date.now() })
        if (directory === store.directory && app.instance) app.instance.run_id = "r-live"
      }
      return route.fulfill({ status: 202, json: { run_id: target?.run_id, state: "running", url: target?.url } })
    }
    return route.fulfill({ json: {} })
  })
  await page.route("**/api/projects/app-env/**", async (route) => {
    if (store.missing) return route.fulfill({ status: 404, body: "not found" })
    const req = route.request()
    const url = new URL(req.url())
    const name = decodeURIComponent(/^\/api\/projects\/app-env\/([^/]+)/.exec(url.pathname)?.[1] ?? "")
    if (url.pathname.endsWith("/binding")) {
      const row = store.env.find((item) => item.name === name)
      if (row) row.bound = Boolean(req.postDataJSON()?.credential_id)
      return route.fulfill({ json: { name, bound: Boolean(row?.bound) } })
    }
    const entry = req.postDataJSON()?.entry
    store.env = store.env.filter((row) => row.name !== name)
    if (entry) store.env.push({ name, ...entry, ...(entry.secret ? { bound: false } : {}) })
    store.env.sort((a, b) => a.name.localeCompare(b.name))
    return route.fulfill({ json: { name, removed: !entry } })
  })
}
