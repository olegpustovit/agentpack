import { expect, test, type Page } from "@playwright/test"
import { fleetNodes, mockAPI, session } from "./helpers"

type MockAgent = {
  id: string
  name: string
  seed: number
  traits: Record<string, unknown>
  harness: string
  model: string
  instructions: string
  job: string
  handles: string[]
  hands_off: string
  done_when: string
  builds: "never" | "ask" | "auto"
  builds_max: number
  projects: { project_key: string; machines: string[] }[]
  exclude_projects?: string[]
  exclude_machines?: string[]
  connectors: string[]
  rev: number
}

type MockItem = {
  id: string
  seq: number
  at: string
  author_kind: "owner" | "agent" | "system"
  author_id: string
  kind: string
  body: Record<string, unknown>
  to: string[]
  reply_to?: number
  op_id?: string
  turn_id?: string
}

type MockThread = {
  id: string
  title: string
  lead: string
  project_key: string
  members: string[]
  asks: number
  asking_agent?: string
  working: boolean
  last_turn?: string
  builds: { session_id: string; agent_id?: string }[]
  rev: number
  created_at: string
  updated_at: string
  last_item?: { seq: number; at: string; author_kind: "owner" | "agent" | "system"; author_id: string; kind: string; text?: string }
}

type MockMemory = {
  id: string
  scope: "owner" | "agent" | "project" | "thread"
  scope_id: string
  kind: "preference" | "fact" | "decision" | "lesson"
  text: string
  stated: boolean
  status: "proposed" | "active" | "unsure" | "superseded" | "forgotten"
  pinned: boolean
  author: string
  source_thread?: string
  recorded_at: string
}

const pip: MockAgent = {
  id: "pip",
  name: "Pip",
  seed: 7,
  traits: {},
  harness: "claude",
  model: "Opus 5.5",
  instructions: "Review before you write. Keep diffs small.",
  job: "Ships agentpack releases",
  handles: ["Cutting a version", "Rollout to your machines"],
  hands_off: "Release notes to Honey",
  done_when: "Every machine shows Synced",
  builds: "ask",
  builds_max: 2,
  projects: [{ project_key: "github.com/acme/agentpack", machines: ["gateway"] }],
  connectors: [],
  rev: 1,
}

test("Crew connects a server and grants it only after the owner turns it on", async ({ page }) => {
  await mockCrew(page, { agents: [pip, { ...pip, id: "honey", name: "Honey" }] })
  const moneybag = { id: "mcpc-moneybag", label: "Moneybag", kind: "header", match: "https://moneybag.example/mcp", status: "connected" }
  let connected = false
  let saved = { ...pip }
  await page.route("**/api/library/catalog?*", (route) => route.fulfill({ json: {
    items: [{ kind: "mcp", name: "Moneybag", publisher: "Fixture", server: { name: "moneybag", type: "http", url: moneybag.match } }],
  } }))
  await page.route("**/api/mcp/credentials", async (route) => {
    if (route.request().method() === "POST") {
      expect(route.request().postDataJSON()).toEqual({ kind: "header", label: "Moneybag", url: moneybag.match, values: { Authorization: "Bearer fixture" } })
      connected = true
      return route.fulfill({ json: moneybag })
    }
    return route.fulfill({ json: { credentials: connected ? [moneybag] : [] } })
  })
  await page.route("**/api/crew/agents", (route) => route.fulfill({ json: { agents: [saved, { ...pip, id: "honey", name: "Honey" }] } }))
  await page.route("**/api/crew/agents/pip", (route) => {
    expect(route.request().method()).toBe("PATCH")
    const body = route.request().postDataJSON()
    expect(body.rev).toBe(saved.rev)
    saved = { ...saved, connectors: body.connectors, rev: saved.rev + 1 }
    return route.fulfill({ json: saved })
  })
  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto("/agents/crew/pip")
  const access = page.getByRole("region", { name: "MCP access" })
  await access.getByRole("button", { name: "Connect server" }).click()
  const dialog = page.getByRole("dialog", { name: "Add connection" })
  await dialog.getByLabel("Find a server in the MCP Registry").fill("moneybag")
  await dialog.getByRole("button", { name: "Moneybag · Fixture" }).click()
  await expect(dialog.getByLabel("Server URL")).toHaveValue(moneybag.match)
  await dialog.getByText("Token header", { exact: true }).click()
  await dialog.getByLabel("Value", { exact: true }).fill("Bearer fixture")
  await dialog.getByRole("button", { name: "Save", exact: true }).click()
  const toggle = access.getByRole("switch", { name: "Moneybag" })
  await expect(toggle).not.toBeChecked()
  expect(saved.connectors).toEqual([])
  await toggle.click()
  await expect.poll(() => saved.connectors).toEqual([moneybag.id])
  await page.reload()
  await expect(toggle).toBeChecked()
  await page.goto("/agents/crew/honey")
  await expect(toggle).not.toBeChecked()
  await page.goto("/agents/crew/pip")
  await toggle.click()
  await expect.poll(() => saved.connectors).toEqual([])
})

test("Crew replaces the current progress line during a turn and clears it when the live update ends", async ({ page }) => {
  const now = new Date().toISOString()
  let step = "Connecting to the VM"
  await mockCrew(page, {
    agents: [pip],
    threads: [{ id: "live", title: "Fleet check", lead: "pip", project_key: "", members: ["pip"], asks: 0, working: true, builds: [], rev: 1, created_at: now, updated_at: now }],
  })
  await page.route("**/api/crew/threads/live/items?*", (route) => route.fulfill({ json: {
    items: [], high_water: 0, turns: [{ id: "turn", agent_id: "pip", started_at: now, status: "running" }],
  } }))
  await page.route("**/api/crew/threads/live/progress", (route) => step
    ? route.fulfill({ json: { turn_id: "turn", text: step } })
    : route.fulfill({ status: 204 }))
  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto("/agents/t/live")
  const status = page.locator('[data-slot="thread-working"]')
  await expect(status).toContainText("Pip · Connecting to the VM")
  step = "Checking the service logs for the last successful restart on the backup machine"
  await expect(status).toContainText(step)
  await expect(status.getByText(step, { exact: false })).toHaveCSS("overflow-wrap", "anywhere")
  await expect(status.getByText("Connecting to the VM")).toHaveCount(0)
  step = ""
  await expect(status).toContainText("Pip is working")
})

test("Crew faces act out each thread's state in the sidebar and the Working line, and hold still under reduced motion", async ({ page }) => {
  const now = new Date().toISOString()
  let step = "Searching the web for Slovak winters"
  const thread = (id: string, title: string, extra: object) => ({ id, title, lead: "pip", project_key: "", members: ["pip"], asks: 0, working: false, builds: [], rev: 1, created_at: now, updated_at: now, ...extra })
  await mockCrew(page, {
    agents: [pip, honey],
    threads: [thread("live", "Fleet check", { working: true }), thread("ask", "Release notes", { members: ["honey"], lead: "honey", asks: 1, asking_agent: "honey" }),
      thread("broke", "Invoice cleanup", { last_turn: "failed" }), thread("pair", "Mesh flake", { members: ["pip", "honey"] })],
  })
  await page.route("**/api/crew/threads/live/items?*", (route) => route.fulfill({ json: {
    items: [], high_water: 0, turns: [{ id: "turn", agent_id: "pip", started_at: now, status: "running" }],
  } }))
  await page.route("**/api/crew/threads/live/progress", (route) => route.fulfill({ json: { turn_id: "turn", text: step } }))
  await page.emulateMedia({ reducedMotion: "no-preference" })
  await page.clock.install()
  await page.goto("/agents/t/live")
  const status = page.locator('[data-slot="thread-working"]')
  const working = status.locator(".ch")
  const row = (title: string) => page.getByRole("navigation", { name: "Threads" }).getByRole("link", { name: new RegExp(title) })
  await expect(status).toContainText("Pip · " + step)
  await expect(status.locator(".progress-line")).toHaveCount(0)
  await expect(working).toHaveClass(/scan/)
  await expect(working.locator(".body")).toHaveCSS("animation-name", "scan")
  await expect(working).toHaveCSS("width", "32px")
  await expect(row("Fleet check").locator(".ch")).toHaveClass(/scan/)
  await expect(row("Fleet check")).toContainText("Pip · " + step)
  await expect(row("Fleet check")).toHaveCSS("min-height", "60px")
  await expect(row("Fleet check").locator(".ch")).toHaveCSS("width", "44px")
  await expect(row("Release notes").locator(".ch")).toHaveAttribute("data-s", "needs")
  await expect(row("Invoice cleanup").locator(".ch")).toHaveClass(/down fail/)
  await expect(row("Invoice cleanup").getByText("failed", { exact: true })).toHaveClass(/danger/)
  await expect(row("Mesh flake").locator(".ch")).toHaveCount(2)
  step = "Thinking"
  await page.clock.runFor(2_100)
  await expect(working).toHaveAttribute("data-s", "working")
  await expect(working).not.toHaveClass(/scan/)
  await expect(working.locator(".body")).toHaveCSS("animation-name", "knead")
  step = "Found 6 sources"
  await page.clock.runFor(2_100)
  await expect(working).toHaveAttribute("data-s", "done")
  await expect(working).toHaveClass(/poke/)
  await expect(working.locator(".body")).toHaveCSS("animation-name", "jelly")
  await expect(row("Invoice cleanup").locator(".body")).toHaveCSS("animation-name", "shake")
  // Idle faces in a list only blink; a working one kneads.
  await expect(row("Mesh flake").locator(".ch").first().locator(".body")).toHaveCSS("animation-name", "none")
  await page.emulateMedia({ reducedMotion: "reduce" })
  step = "Reading shmu.sk"
  await page.clock.runFor(2_100)
  await expect(working).toHaveClass(/scan/)
  await expect(working.locator(".body")).toHaveCSS("animation-name", "none")
  await expect(status.locator(".step-sweep")).not.toHaveCSS("color", "rgba(0, 0, 0, 0)")
  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto("/agents")
  await expect(row("Fleet check")).toHaveCSS("min-height", "72px")
  await expect(row("Fleet check").locator(".ch")).toHaveCSS("width", "52px")
})

const honey: MockAgent = {
  id: "honey",
  name: "Honey",
  seed: 12,
  traits: {},
  harness: "codex",
  model: "GPT-6.2 Sol",
  instructions: "Write release notes and docs in plain English.",
  job: "Writes release notes and docs",
  handles: ["Release notes drafts"],
  hands_off: "Code changes to Pip",
  done_when: "Draft is in the thread",
  builds: "never",
  builds_max: 1,
  projects: [{ project_key: "github.com/acme/agentpack", machines: ["gateway"] }],
  connectors: [],
  rev: 1,
}

async function mockCrew(page: Page, initial: {
  agents?: MockAgent[]
  threads?: MockThread[]
  items?: Record<string, MockItem[]>
  memories?: MockMemory[]
  receipts?: Record<string, unknown>
  postStatus?: number
  createGate?: Promise<void>
} = {}) {
  await mockAPI(page)
  const agents = [...(initial.agents ?? [])]
  const threads = [...(initial.threads ?? [])]
  const items: Record<string, MockItem[]> = Object.fromEntries(
    Object.entries(initial.items ?? {}).map(([k, v]) => [k, [...v]]),
  )
  const memories = [...(initial.memories ?? [])]
  const receipts = initial.receipts ?? {}
  const calls: { method: string; path: string; body: unknown }[] = []

  await page.route("**/api/crew/**", async (route) => {
    const req = route.request()
    const url = new URL(req.url())
    const method = req.method()
    const body = method === "GET" || method === "DELETE" ? undefined : req.postDataJSON()
    calls.push({ method, path: url.pathname, body })

    if (url.pathname === "/api/crew/agents") {
      if (method === "GET") return route.fulfill({ json: { agents } })
      if (method === "POST") {
        const input = body as Partial<MockAgent>
        const created: MockAgent = {
          id: "moss-1",
          name: input.name || "Moss",
          seed: input.seed ?? 1,
          traits: input.traits ?? {},
          harness: input.harness ?? "",
          model: input.model ?? "",
          instructions: input.instructions ?? "",
          job: input.job ?? "",
          handles: input.handles ?? [],
          hands_off: input.hands_off ?? "",
          done_when: input.done_when ?? "",
          builds: input.builds ?? "ask",
          builds_max: input.builds_max ?? 1,
          projects: input.projects ?? [],
          connectors: input.connectors ?? [],
          rev: 1,
        }
        agents.push(created)
        return route.fulfill({ json: created })
      }
    }

    if (url.pathname === "/api/crew/threads") {
      if (method === "GET") return route.fulfill({ json: { threads } })
      if (method === "POST") {
        await initial.createGate
        const input = body as { title?: string; agents?: string[]; lead?: string }
        const now = new Date().toISOString()
        const id = `thread-${threads.length + 1}`
        const members = input.agents ?? []
        const created: MockThread = {
          id,
          title: input.title ?? "New thread",
          lead: input.lead ?? members[0] ?? "",
          project_key: "",
          members,
          asks: 0,
          working: false,
          builds: [],
          rev: 1,
          created_at: now,
          updated_at: now,
        }
        threads.unshift(created)
        items[id] = []
        return route.fulfill({ json: created })
      }
    }

    const threadMatch = /^\/api\/crew\/threads\/([^/]+)$/.exec(url.pathname)
    if (threadMatch) {
      const id = decodeURIComponent(threadMatch[1]!)
      const found = threads.find((t) => t.id === id)
      if (!found) return route.fulfill({ status: 404, json: { error: "not found" } })
      if (method === "GET") return route.fulfill({ json: found })
      if (method === "DELETE") {
        const idx = threads.indexOf(found)
        if (idx >= 0) threads.splice(idx, 1)
        return route.fulfill({ status: 204 })
      }
    }

    const itemsMatch = /^\/api\/crew\/threads\/([^/]+)\/items$/.exec(url.pathname)
    if (itemsMatch) {
      const id = decodeURIComponent(itemsMatch[1]!)
      const list = (items[id] ??= [])
      if (method === "GET") {
        return route.fulfill({ json: { items: list, high_water: list.at(-1)?.seq ?? 0 } })
      }
      if (method === "POST") {
        if (initial.postStatus === 503) {
          return route.fulfill({ status: 503, headers: { "X-Agentpack-Trace": "crew-write-trace" }, json: { error: "thread_offline" } })
        }
        const input = body as { op_id?: string; text: string; images?: unknown[]; to?: string[]; reply_to?: number }
        const existing = input.op_id ? list.find((item) => item.op_id === input.op_id) : undefined
        if (existing) return route.fulfill({ json: { item: existing } })
        const seq = (list.at(-1)?.seq ?? 0) + 1
        const created: MockItem = {
          id: `item-${seq}`,
          seq,
          at: new Date().toISOString(),
          author_kind: "owner",
          author_id: "owner",
          kind: "message",
          body: { text: input.text, images: input.images },
          to: input.to ?? [],
          reply_to: input.reply_to,
          op_id: input.op_id,
        }
        list.push(created)
        const thread = threads.find((t) => t.id === id)
        if (thread) {
          thread.updated_at = created.at
          thread.last_item = { seq, at: created.at, author_kind: "owner", author_id: "owner", kind: "message", text: input.text }
        }
        return route.fulfill({ json: { item: created, turn: { id: `turn-${seq}`, agent_id: input.to?.[0] ?? thread?.lead ?? "pip", trigger_seq: seq, status: "queued" } } })
      }
    }

    const answerMatch = /^\/api\/crew\/threads\/([^/]+)\/items\/(\d+)\/answer$/.exec(url.pathname)
    if (answerMatch && method === "POST") {
      const id = decodeURIComponent(answerMatch[1]!)
      const seq = Number(answerMatch[2]!)
      const input = body as { op_id?: string; value: string }
      const list = (items[id] ??= [])
      const nextSeq = (list.at(-1)?.seq ?? seq) + 1
      list.push({
        id: `ans-${nextSeq}`,
        seq: nextSeq,
        at: new Date().toISOString(),
        author_kind: "owner",
        author_id: "owner",
        kind: "answer",
        body: { value: input.value, reply_to: seq },
        to: [],
        reply_to: seq,
        op_id: input.op_id,
      })
      const thread = threads.find((t) => t.id === id)
      if (thread) thread.asks = Math.max(0, thread.asks - 1)
      return route.fulfill({ json: { ok: true } })
    }

    const receiptMatch = /^\/api\/crew\/threads\/([^/]+)\/turns\/([^/]+)\/receipt$/.exec(url.pathname)
    if (receiptMatch && method === "GET") {
      const turnId = decodeURIComponent(receiptMatch[2]!)
      const found = receipts[turnId]
      if (!found) return route.fulfill({ status: 404, json: { error: "not found" } })
      return route.fulfill({ json: found })
    }

    if (url.pathname === "/api/crew/memories" && method === "GET") {
      return route.fulfill({ json: { memories } })
    }

    const memMatch = /^\/api\/crew\/memories\/([^/]+)$/.exec(url.pathname)
    if (memMatch && method === "PATCH") {
      const id = decodeURIComponent(memMatch[1]!)
      const input = body as { op: string; text?: string }
      const mem = memories.find((m) => m.id === id)
      if (!mem) return route.fulfill({ status: 404, json: { error: "not found" } })
      if (input.op === "approve") mem.status = "active"
      if (input.op === "dismiss") memories.splice(memories.indexOf(mem), 1)
      if (input.op === "forget") { mem.status = "forgotten"; mem.pinned = false }
      if (input.op === "pin") mem.pinned = true
      if (input.op === "unpin") mem.pinned = false
      return route.fulfill({ json: mem })
    }

    if (url.pathname === "/api/crew/wakes" && method === "GET") {
      return route.fulfill({ json: { wakes: [] } })
    }

    return route.fulfill({ status: 404, json: { error: "not found" } })
  })

  return { calls, agents, threads, items, memories }
}

test("older gateway (404) hides Agents and Crew, showing Build only", async ({ page }) => {
  await mockAPI(page)
  await page.route("**/api/crew/**", (route) => route.fulfill({ status: 404, json: { error: "not found" } }))
  await page.goto("/")
  await expect(page).toHaveURL(/\/sessions$/)
  await expect(page.getByRole("heading", { name: "Build" })).toBeVisible()
  await expect(page.getByRole("link", { name: "Agents" })).toHaveCount(0)
  await expect(page.getByRole("link", { name: "Crew" })).toHaveCount(0)
  await page.goto("/agents/crew")
  await expect(page).toHaveURL(/\/sessions$/)
})

test("no agents hides Agents tab but keeps Crew to create the first agent", async ({ page }) => {
  const crew = await mockCrew(page)
  await page.goto("/")
  await expect(page).toHaveURL(/\/sessions$/)
  await expect(page.getByRole("heading", { name: "Build" })).toBeVisible()
  await expect(page.getByRole("link", { name: "Agents" })).toHaveCount(0)

  await page.getByRole("link", { name: "Crew" }).click()
  await expect(page.getByRole("heading", { name: "Crew" })).toBeVisible()
  await page.getByRole("link", { name: "New agent" }).click()
  const job = page.getByRole("textbox", { name: "What should it do?" })
  await expect(job).toBeFocused()
  await page.getByRole("textbox", { name: "Name" }).fill("Moss")
  await page.getByRole("spinbutton", { name: "Seed" }).fill("42")
  await page.getByRole("button", { name: "Tell me when main breaks on CI" }).click()
  await expect(job).toHaveValue("Tell me when main breaks on CI")
  await job.press("Enter")

  await expect(page).toHaveURL(/\/agents\/t\/thread-1$/)
  await expect(page.getByLabel("Conversation").getByText("Tell me when main breaks on CI")).toBeVisible()
  await expect(page.getByRole("link", { name: "Agents" })).toBeVisible()
  expect(crew.calls.find((c) => c.method === "POST" && c.path === "/api/crew/agents")?.body).toEqual({
    name: "Moss",
    job: "Tell me when main breaks on CI",
    seed: 42,
    traits: {},
  })
  expect(crew.calls.find((c) => c.path === "/api/crew/threads/thread-1/items" && c.method === "POST")?.body).toMatchObject({
    text: "Tell me when main breaks on CI",
    to: ["moss-1"],
  })

  await page.goto("/agents/crew/moss-1")
  await expect(page.getByRole("definition").filter({ hasText: /^Auto$/ })).toBeVisible()
})

test("start thread and send a message with @mention", async ({ page }) => {
  let release!: () => void
  const createGate = new Promise<void>((resolve) => { release = resolve })
  const crew = await mockCrew(page, { agents: [pip, honey], createGate })
  await page.goto("/agents/new-thread")
  await page.getByRole("button", { name: /Add agent/ }).click()
  await page.getByRole("button", { name: /Honey/ }).click()
  await page.getByRole("textbox", { name: "First message" }).fill("Ship v0.14.7 this week")
  await page.getByRole("button", { name: "Start" }).click()

  await expect(page).toHaveURL(/\/agents\/t\/pending-[a-f0-9]+$/)
  const conversation = page.getByLabel("Conversation")
  await expect(conversation.getByText("Ship v0.14.7 this week", { exact: true })).toBeVisible()
  await expect(conversation.locator('[data-slot="thread-working"]')).toContainText("Starting thread")

  const composer = page.getByRole("textbox", { name: "Message" })
  await composer.fill("@Honey draft the release notes")
  await expect(page.locator('[data-slot="composer-controls"]')).toContainText("To Honey")
  await page.getByRole("button", { name: "Send" }).click()

  await expect(conversation.getByText("@Honey draft the release notes", { exact: true })).toBeVisible()
  release()
  await expect(page).toHaveURL(/\/agents\/t\/thread-1$/)
  await expect(conversation.getByText("@Honey draft the release notes")).toBeVisible()
  const posts = crew.calls.filter((c) => c.method === "POST" && c.path === "/api/crew/threads/thread-1/items")
  expect(posts).toHaveLength(2)
  const mentionPost = posts[1]!.body as { op_id?: string; text?: string; to?: string[] }
  expect(mentionPost.text).toBe("@Honey draft the release notes")
  expect(mentionPost.to).toEqual(["honey"])
  expect(mentionPost.op_id).toMatch(/^[0-9a-f]{32}$/)
})

test("thread row settings open the right agent with name, appearance and build scope controls", async ({ page }) => {
  const now = new Date().toISOString()
  const crew = await mockCrew(page, {
    agents: [pip, honey],
    threads: [{
      id: "weekly", title: "Weekly release", lead: "pip", project_key: "", members: ["pip", "honey"],
      asks: 0, working: false, builds: [], rev: 1, created_at: now, updated_at: now,
    }],
  })
  await page.goto("/agents/t/weekly")
  const row = page.getByRole("navigation", { name: "Threads" }).getByRole("link", { name: /Weekly release/ })
  const menu = page.getByRole("menu", { name: "Context actions" })
  await row.click({ button: "right" })
  await expect(menu.getByRole("menuitem", { name: "Copy link" })).toBeVisible()
  await expect(menu.getByRole("menuitem", { name: "Pip settings…" })).toBeVisible()
  await page.keyboard.press("Escape")
  await expect(row).toBeFocused()
  await row.press("Shift+F10")
  await menu.getByRole("menuitem", { name: "Honey settings…" }).click()
  await expect(page).toHaveURL((url) => url.pathname === "/agents/crew/honey")
  await expect(page.getByRole("textbox", { name: "Name", exact: true })).toHaveValue("Honey")
  await expect(page.getByRole("button", { name: "Shuffle", exact: true })).toBeVisible()

  await page.getByText("More", { exact: true }).click()
  await expect(page.getByText(/^Only agentpack/)).toBeVisible()
  await page.getByRole("button", { name: "Remove agentpack" }).click()
  await expect(page.getByText("All projects and machines")).toBeVisible()
  await page.getByRole("button", { name: /^Exclude a project/ }).click()
  await page.getByRole("dialog", { name: "Exclude a project" }).getByRole("button").first().click()
  const exclusion = page.getByRole("button", { name: /^Remove exclusion / })
  await expect(exclusion).toHaveCount(1)
  await page.getByRole("button", { name: "Save", exact: true }).click()
  await expect.poll(() => crew.calls.find((c) => c.method === "PATCH" && c.path === "/api/crew/agents/honey")?.body)
    .toMatchObject({ projects: [], exclude_projects: [expect.any(String)], exclude_machines: [] })
})

test("approve memory, answer build request, and open turn receipt", async ({ page }) => {
  const now = new Date().toISOString()
  const crew = await mockCrew(page, {
    agents: [pip, honey],
    threads: [{
      id: "weekly",
      title: "Weekly release",
      lead: "pip",
      project_key: "github.com/acme/agentpack",
      members: ["pip", "honey"],
      asks: 1,
      asking_agent: "pip",
      working: false,
      builds: [],
      rev: 1,
      created_at: now,
      updated_at: now,
      last_item: { seq: 4, at: now, author_kind: "agent", author_id: "pip", kind: "build_request", text: "Publish v0.14.7 and roll it out" },
    }],
    items: {
      weekly: [
        { id: "i1", seq: 1, at: now, author_kind: "owner", author_id: "owner", kind: "message", body: { text: "Ship v0.14.7 this week." }, to: ["pip"] },
        { id: "i2", seq: 2, at: now, author_kind: "agent", author_id: "pip", kind: "message", body: { text: "Starting the changelog build." }, to: [], turn_id: "turn-pip-1" },
        { id: "i3", seq: 3, at: now, author_kind: "agent", author_id: "honey", kind: "memory", body: { memory_id: "m-friday", action: "proposed" }, to: [] },
        {
          id: "i4", seq: 4, at: now, author_kind: "agent", author_id: "pip", kind: "build_request",
          body: { project_key: "github.com/acme/agentpack", machine: "gateway", harness: "claude", objective: "Publish v0.14.7 and roll it out", done_when: "every machine shows Synced" },
          to: [],
        },
      ],
    },
    memories: [{
      id: "m-friday",
      scope: "project",
      scope_id: "github.com/acme/agentpack",
      kind: "fact",
      text: "Releases go out on Fridays.",
      stated: false,
      status: "proposed",
      pinned: false,
      author: "honey",
      source_thread: "weekly",
      recorded_at: now,
    }],
    receipts: {
      "turn-pip-1": {
        turn_id: "turn-pip-1",
        agent_id: "pip",
        harness: "claude",
        model: "Opus 5.5",
        instructions: "Review before you write. Keep diffs small.",
        instructions_tokens: 11,
        memories: [{ id: "m-friday", text: "Releases go out on Fridays.", scope: "agentpack", tokens: 8 }],
        memories_tokens: 8,
        not_loaded: [],
        context_start_seq: 1,
        posts_count: 1,
        posts_tokens: 17,
        results: [{ session_id: "s1", name: "Installer check", tokens: 300 }],
        results_tokens: 300,
        usage: { used: 82000, size: 200000, input: 1200, output: 300, cost: null },
      },
    },
  })

  await page.goto("/agents/t/weekly")
  // 1. Approve proposed memory inline.
  await expect(page.getByText("Honey wants to remember: Releases go out on Fridays.")).toBeVisible()
  await page.getByRole("button", { name: "Approve" }).click()
  await expect(page.getByText("Honey will remember: Releases go out on Fridays.")).toBeVisible()
  expect(crew.calls.find((c) => c.method === "PATCH" && c.path === "/api/crew/memories/m-friday")?.body).toEqual({ op: "approve" })

  // 2. Answer build request in the lime dock.
  await expect(page.getByText("Pip wants to start a build")).toBeVisible()
  await expect(page.getByText("Publish v0.14.7 and roll it out")).toBeVisible()
  await page.getByRole("button", { name: "Start" }).click()
  await expect(page.getByText("Allowed: Publish v0.14.7 and roll it out")).toBeVisible()
  const answerCall = crew.calls.find((c) => c.method === "POST" && c.path === "/api/crew/threads/weekly/items/4/answer")
  expect(answerCall?.body).toMatchObject({ value: "start" })
  expect((answerCall?.body as { op_id?: string }).op_id).toMatch(/^[0-9a-f]{32}$/)

  // 3. Open turn receipt in the Context inspector.
  await page.getByRole("button", { name: "Context" }).click()
  const aside = page.getByRole("complementary", { name: "Pip's context" })
  await expect(aside).toBeVisible()
  await expect(aside).toContainText("41% of 200k")
  await expect(aside).toContainText("Review before you write. Keep diffs small.")
  await expect(aside).toContainText("Installer check")
  await expect(page.getByText("Pip's context starts here", { exact: true })).toBeVisible()
})

test("a failed thread start keeps the first message and retries in the transcript", async ({ page }) => {
  const crew = await mockCrew(page, { agents: [pip] })
  await page.route("**/api/crew/threads", (route) => route.request().method() === "POST"
    ? route.fulfill({ status: 503, body: "thread_offline", headers: { "X-Agentpack-Trace": "thread-start-trace" } })
    : route.fallback())
  await page.goto("/agents/new-thread")
  await page.getByRole("textbox", { name: "First message" }).fill("Keep this message")
  await page.getByRole("button", { name: "Start", exact: true }).click()
  const transcript = page.getByLabel("Conversation")
  await expect(transcript.getByText("Keep this message", { exact: true })).toBeVisible()
  await expect(transcript.getByRole("alert")).toContainText("thread-start-trace")
  await page.unroute("**/api/crew/threads")
  await transcript.getByRole("button", { name: "Retry" }).click()
  await expect(page).toHaveURL(/\/agents\/t\/thread-1$/)
  expect(crew.calls.filter((call) => call.method === "POST" && call.path.endsWith("/items"))).toHaveLength(1)
})

test("a thread message carries an attached image to its agent", async ({ page }) => {
  const now = new Date().toISOString()
  const crew = await mockCrew(page, {
    agents: [pip],
    threads: [{ id: "pics", title: "Pictures", lead: "pip", project_key: "", members: ["pip"], asks: 0, working: false, builds: [], rev: 1, created_at: now, updated_at: now }],
    items: { pics: [] },
  })
  const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==", "base64")
  const sha = "b".repeat(64)
  await page.route("**/api/crew/threads/pics/blobs", (route) => route.fulfill({ json: { sha, mime: "image/png" } }))
  await page.route(`**/api/crew/threads/pics/blobs/${sha}`, (route) => route.fulfill({ contentType: "image/png", body: png }))
  await page.goto("/agents/t/pics")
  await page.locator('input[type="file"]').setInputFiles({ name: "shot.png", mimeType: "image/png", buffer: png })
  await page.getByRole("textbox", { name: "Message" }).fill("What is this?")
  await page.getByRole("button", { name: "Send" }).click()

  await expect.poll(() => crew.calls.find((call) => call.method === "POST" && call.path === "/api/crew/threads/pics/items")?.body).toMatchObject({
    text: "What is this?", images: [{ sha, name: "shot.png", mime: "image/png", width: 1, height: 1 }],
  })
  await expect(page.getByLabel("Conversation").getByRole("img", { name: "shot.png" })).toHaveAttribute("src", `/api/crew/threads/pics/blobs/${sha}`)
})

test("a failed send keeps the composer open and replays the same operation on reload", async ({ page }) => {
  const now = new Date().toISOString()
  const fixture = {
    agents: [pip],
    threads: [{
      id: "readonly",
      title: "Read only check",
      lead: "pip",
      project_key: "",
      members: ["pip"],
      asks: 0,
      working: false,
      builds: [],
      rev: 1,
      created_at: now,
      updated_at: now,
    }],
    items: { readonly: [] },
    postStatus: 503,
  }
  const crew = await mockCrew(page, fixture)
  await page.goto("/agents/t/readonly")
  const composer = page.getByRole("textbox", { name: "Message" })
  await composer.fill("Ping")
  await page.getByRole("button", { name: "Send" }).click()
  await expect(composer).toBeEnabled()
  const failure = page.getByLabel("Conversation").getByRole("alert")
  await expect(failure).toContainText("This thread's machine is offline")
  await expect(failure).toContainText("crew-write-trace")
  await expect(failure.getByRole("button", { name: "Retry" })).toBeVisible()
  await composer.fill("Next message draft")
  fixture.postStatus = 200
  await page.reload()
  await expect(composer).toHaveValue("Next message draft")
  await expect(page.getByLabel("Conversation").getByText("Ping", { exact: true })).toBeVisible()
  await expect.poll(() => crew.calls.filter((call) => call.method === "POST" && call.path.endsWith("/items")).map((call) => call.body)).toEqual([
    expect.objectContaining({ text: "Ping", op_id: expect.stringMatching(/^[0-9a-f]{32}$/) }),
    expect.objectContaining({ text: "Ping", op_id: expect.stringMatching(/^[0-9a-f]{32}$/) }),
  ])
  const posts = crew.calls.filter((call) => call.method === "POST" && call.path.endsWith("/items"))
  expect(posts[1]?.body).toEqual(posts[0]?.body)
})

test("@ picks members then ranked sessions, pasted IDs become tags, and tags link in history", async ({ page }) => {
  const now = new Date().toISOString()
  const fixer: MockAgent = { ...honey, id: "fixer", name: "Fixer", seed: 3 }
  const crew = await mockCrew(page, {
    agents: [pip, honey, fixer],
    threads: [{
      id: "refs", title: "References", lead: "pip", project_key: "github.com/acme/agentpack", members: ["pip", "honey", "fixer"],
      asks: 0, working: false, builds: [], rev: 1, created_at: now, updated_at: now,
    }],
    items: { refs: [{ id: "i1", seq: 1, at: now, author_kind: "owner", author_id: "owner", kind: "message", body: { text: "@Honey see [Old work](/sessions/gateway/session-aaa1)" }, to: ["honey"] }] },
  })
  const chat = (id: string, name: string, minutesAgo: number, conversation_state: string) => ({
    id, name, directory: "/work/agentpack", harness: "claude", transport: "acp", conversation_state,
    state: { interactive: true, running: conversation_state !== "idle", restarting: false, shared_input: true, responder: 1, rows: 24, columns: 80, exit_code: 0 },
    started_at: now, last_used: now, last_event_at: new Date(Date.now() - minutesAgo * 60_000).toISOString(),
  })
  await page.route("**/api/sessions", (route) => route.fulfill({ json: [
    chat("session-aaa1", "Fix login", 1, "idle"), chat("session-bbb2", "Fix logout", 30, "working"), chat("session-ccc3", "Docs", 5, "needs_you"),
  ] }))
  await page.goto("/agents/t/refs")

  const conversation = page.getByLabel("Conversation")
  await expect(conversation.getByRole("link", { name: "Old work" })).toHaveAttribute("href", "/sessions/local/session-aaa1")
  await expect(conversation.getByRole("link", { name: "@Honey" })).toHaveAttribute("href", "/agents/crew/honey")

  const composer = page.getByRole("textbox", { name: "Message" })
  await composer.fill("@Fixer check ")
  await composer.pressSequentially("@fi")
  await expect(page.getByRole("option")).toHaveText([/^@Fixer/, /^Fix logout.*working/, /^Fix login/])
  await composer.press("ArrowDown")
  await composer.press("Enter")
  await expect(composer).toHaveValue("@Fixer check [Fix logout](/sessions/gateway/session-bbb2) ")

  await composer.evaluate((field: HTMLTextAreaElement) => {
    const data = new DataTransfer()
    data.setData("text/plain", "and session-ccc3 not session-zzz9")
    field.dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }))
  })
  const tagged = "@Fixer check [Fix logout](/sessions/gateway/session-bbb2) and [Docs](/sessions/gateway/session-ccc3) not session-zzz9"
  await expect(composer).toHaveValue(tagged)
  await composer.press("ControlOrMeta+z")
  await expect(composer).toHaveValue("@Fixer check [Fix logout](/sessions/gateway/session-bbb2) ")
  await composer.press("ControlOrMeta+Shift+z")
  await expect(composer).toHaveValue(tagged)

  await composer.press("Enter")
  await expect(conversation.getByRole("link", { name: "Docs" })).toHaveAttribute("href", "/sessions/local/session-ccc3")
  const post = crew.calls.find((c) => c.method === "POST" && c.path === "/api/crew/threads/refs/items")!.body as { text: string; to?: string[] }
  expect(post).toMatchObject({ text: tagged, to: ["fixer"] })

  await page.reload()
  await expect(conversation.getByRole("link", { name: "Fix logout" })).toHaveAttribute("href", "/sessions/local/session-bbb2")
  await expect(conversation.getByRole("link", { name: "@Fixer" })).toBeVisible()
})

// Regressions: the @ picker lists every Crew agent above sessions, in a thread and in both chat composers.
const fleet: MockAgent = { ...honey, id: "fleet", name: "Fleet observer", seed: 4 }
async function mockReferences(page: Page, builds: MockThread["builds"] = []) {
  const now = new Date().toISOString()
  const crew = await mockCrew(page, {
    agents: [pip, honey, fleet],
    threads: [{
      id: "refs", title: "References", lead: "pip", project_key: "github.com/acme/agentpack", members: ["pip", "honey"],
      asks: 0, working: false, builds, rev: 1, created_at: now, updated_at: now,
    }],
  })
  await page.route("**/api/sessions", (route) => route.request().method() !== "GET" ? route.fallback() : route.fulfill({ json: [
    { ...session, id: "chat-one", name: "Fleet build", transport: "acp", last_event_at: now },
    { ...session, id: "chat-two", name: "Bump deps", transport: "acp", last_event_at: now },
  ] }))
  await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({ body: "", contentType: "application/x-ndjson" }))
  await page.route("**/api/sessions/*/shells", (route) => route.fulfill({ json: [] }))
  return crew
}

// Regression: a Build chat's message that opens with @Agent started a new session instead of reaching the Crew agent.
test("Build session message that opens with @Agent goes to that agent's thread, not into the chat", async ({ page }) => {
  const crew = await mockReferences(page, [{ session_id: "chat-one", agent_id: "honey" }])
  const prompts: string[] = []
  await page.route("**/api/sessions/chat-one/conversation/prompt**", (route) => { prompts.push(route.request().url()); return route.fulfill({ json: { accepted: true } }) })
  await page.goto("/sessions/local/chat-one")
  await page.getByRole("textbox", { name: "Message" }).fill("@Honey please check the deploy")
  await page.keyboard.press("Enter")
  await expect.poll(() => crew.calls.find((c) => c.method === "POST" && c.path === "/api/crew/threads/refs/items")?.body)
    .toMatchObject({
      text: "@Honey please check the deploy\n\nFrom [Fleet build](/sessions/gateway/chat-one)",
      to: ["honey"],
    })
  await expect(page.getByText("Sent to Honey")).toBeVisible()
  expect(prompts).toEqual([])
})

test("thread @ lists a Crew agent outside the thread above sessions; the post goes to one member only", async ({ page }) => {
  await mockReferences(page)
  const posts: unknown[] = []
  page.on("request", (req) => { if (req.method() === "POST" && req.url().endsWith("/api/crew/threads/refs/items")) posts.push(req.postDataJSON()) })
  await page.goto("/agents/t/refs")
  const composer = page.getByRole("textbox", { name: "Message" })
  await composer.pressSequentially("@fleet")
  await expect(page.getByRole("option")).toHaveText([/^@Fleet observer/, /^Fleet build/])
  await composer.press("Enter")
  await expect(composer).toHaveValue("@Fleet observer ")
  // A non-member mention is said out loud and gets nothing; the lead still receives it.
  await expect(page.getByText("· Fleet observer isn't in this thread")).toBeVisible()
  await expect(page.getByRole("button", { name: "To: Pip, lead" })).toBeVisible()
  await composer.pressSequentially("ask @Honey and @Pip")
  await expect(page.getByText("To Honey")).toBeVisible()
  await composer.press("Enter")
  await expect.poll(() => posts.length).toBe(1)
  expect(posts[0]).toMatchObject({ text: "@Fleet observer ask @Honey and @Pip", to: ["honey"] })
})

// Picking a session inserts its tag and sends nothing.
async function pickSessionTag(page: Page, field: ReturnType<Page["getByRole"]>, sends: RegExp) {
  const sent: string[] = []
  page.on("request", (req) => { if (req.method() === "POST" && sends.test(new URL(req.url()).pathname)) sent.push(req.url()) })
  await field.pressSequentially("@b")
  await expect(page.getByRole("option")).toHaveText([/^@Fleet observer/, /^Bump deps/, /^Fleet build/])
  await field.press("ArrowDown")
  await field.press("Enter")
  await expect(field).toHaveValue(/^\[Bump deps\]\(\/sessions\/[\w.:-]+\/chat-two\) $/)
  expect(sent).toEqual([])
}

test("New chat @ lists Crew agents above sessions and inserts a session tag without sending", async ({ page }) => {
  await mockReferences(page)
  await page.goto("/sessions?new=1")
  await pickSessionTag(page, page.getByRole("form", { name: "New chat" }).getByRole("textbox", { name: "First message" }), /^\/api\/sessions$/)
})

test("Build session @ lists Crew agents above sessions and inserts a session tag without sending", async ({ page }) => {
  await mockReferences(page)
  await page.goto("/sessions/local/chat-one")
  await pickSessionTag(page, page.getByRole("textbox", { name: "Message" }), /\/conversation\/prompt$/)
})

// Owner screenshots IMG_2869/2870: a blank band under the phone composer and one Build drawn twice.
test("phone thread pads the home indicator once and draws one card per Build", async ({ page }) => {
  const now = new Date().toISOString()
  // Chromium has no safe areas; give it an iPhone's 34 px home indicator.
  await page.route("**/assets/*.css", async (route) => {
    const response = await route.fetch()
    route.fulfill({ response, body: (await response.text()).replace(/env\(safe-area-inset-bottom[^)]*\)/g, "34px") })
  })
  const long = Array.from({ length: 6 }, (_, i) => `Paragraph ${i} ` + "words that wrap across the narrow phone screen ".repeat(4)).join("\n\n")
  await mockCrew(page, {
    agents: [pip],
    threads: [{ id: "t", title: "Dev lead", lead: "pip", project_key: "", members: ["pip"], asks: 0, working: false, builds: [{ session_id: "local-one" }], rev: 1, created_at: now, updated_at: now }],
    items: { t: [
      { id: "1", seq: 1, at: now, author_kind: "owner", author_id: "o", kind: "message", body: { text: "Fix it" }, to: ["pip"] },
      { id: "2", seq: 2, at: now, author_kind: "agent", author_id: "pip", kind: "build", body: { session_id: "local-one", title: "Crew picker", state: "working" }, to: [] },
      { id: "3", seq: 3, at: now, author_kind: "agent", author_id: "pip", kind: "message", body: { text: long }, to: [] },
      { id: "4", seq: 4, at: now, author_kind: "system", author_id: "", kind: "build", body: { session_id: "local-one", title: "Crew picker", state: "finished", result: "done" }, to: [] },
    ] },
  })
  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto("/agents/t/t")
  await expect(page.getByText("Paragraph 5")).toBeVisible()
  await expect(page.locator('[data-slot="session-card"]')).toHaveCount(1)
  // The card stays where the Build started, above the reply that followed it.
  const card = await page.locator('[data-slot="session-card"]').boundingBox()
  const reply = await page.getByText("Paragraph 0").boundingBox()
  expect(card!.y).toBeLessThan(reply!.y)
  const field = await page.getByRole("textbox", { name: "Message" }).boundingBox()
  const attach = await page.getByRole("button", { name: "Attach" }).boundingBox()
  // Only the frame pads the inset: below Attach sit the composer's 8 px and the 34 px indicator, not twice that.
  expect(844 - (attach!.y + attach!.height)).toBeLessThanOrEqual(34 + 8 + 2)
  expect(field!.y).toBeGreaterThan(844 - 34 - 140)
})

test("an agent's session reference is one card and a link that open the chat on its machine and send nothing", async ({ page }) => {
  const now = new Date().toISOString()
  const ref = "[Fleet audit](/sessions/peer-2/session-remote9)"
  const crew = await mockCrew(page, {
    agents: [pip],
    threads: [{ id: "t", title: "Which chat", lead: "pip", project_key: "", members: ["pip"], asks: 0, working: false, builds: [], rev: 1, created_at: now, updated_at: now }],
    items: { t: [
      { id: "1", seq: 1, at: now, author_kind: "owner", author_id: "o", kind: "message", body: { text: "Which session handles the audit?" }, to: ["pip"] },
      { id: "2", seq: 2, at: now, author_kind: "agent", author_id: "pip", kind: "message", body: { text: `This one:\n\n${ref}\n\nIt is ${ref} on oracle-vm.\n\n${ref}\n\n[Gone](/sessions/peer-2/session-hidden1)` }, to: [] },
    ] },
  })
  await page.route("**/api/nodes", (route) => route.fulfill({ json: fleetNodes }))
  await page.route("**/api/sessions?*", (route) => route.fallback())
  await page.route("**/api/sessions", (route) => route.request().method() !== "GET" ? route.fallback() : route.fulfill({ json: [
    { ...session, id: "session-remote9", name: "Fleet audit", node_id: "peer-2", reachable: true, transport: "acp", last_event_at: now },
  ] }))
  await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({ body: "", contentType: "application/x-ndjson" }))
  const sent: string[] = []
  page.on("request", (req) => { if (req.method() !== "GET") sent.push(new URL(req.url()).pathname) })
  await page.goto("/agents/t/t")
  const message = page.locator('[data-slot="agent-message"]')
  const cards = message.locator('[data-slot="session-card"]')
  await expect(cards).toHaveCount(2)
  await expect(cards.first()).toHaveAttribute("href", "/sessions/peer-2/session-remote9")
  await expect(cards.first()).toContainText("Fleet audit")
  // A session this account cannot list keeps only the agent's words; its page does the access check.
  await expect(cards.last()).toHaveText("GoneSession")
  await expect(cards.last()).toHaveAttribute("href", "/sessions/peer-2/session-hidden1")
  await page.reload()
  await expect(cards).toHaveCount(2)
  await page.evaluate(() => { (window as unknown as { stayed: boolean }).stayed = true })
  await message.locator("a[data-session-link]").click()
  await expect(page).toHaveURL(/\/sessions\/peer-2\/session-remote9$/)
  expect(await page.evaluate(() => (window as unknown as { stayed?: boolean }).stayed)).toBe(true)
  expect(sent.filter((path) => !/^\/api\/(ui|telemetry)/.test(path))).toEqual([])
  expect(crew.calls.filter((call) => call.method !== "GET")).toEqual([])
})

test("a thread row's context menu opens agent settings and deletes the thread after confirming", async ({ page }) => {
  const now = new Date().toISOString()
  const crew = await mockCrew(page, {
    agents: [pip],
    threads: [{ id: "t", title: "Release check", lead: "pip", project_key: "", members: ["pip"], asks: 0, working: false, builds: [], rev: 1, created_at: now, updated_at: now }],
    items: { t: [] },
  })
  await page.goto("/agents/t/t")
  const row = page.getByRole("navigation", { name: "Threads" }).getByRole("link", { name: /Release check/ })
  await row.click({ button: "right" })
  await page.getByRole("menuitem", { name: "Agent settings…" }).click()
  await expect(page).toHaveURL(/\/agents\/crew\/pip\?edit=/)
  await page.goBack()
  await row.click({ button: "right" })
  await page.getByRole("menuitem", { name: "Delete thread…" }).click()
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete" }).click()
  await expect(row).toHaveCount(0)
  await expect.poll(() => crew.calls.some((call) => call.method === "DELETE" && call.path === "/api/crew/threads/t")).toBe(true)
  await expect(page).not.toHaveURL(/\/agents\/t\/t$/)
})
