import { expect, test } from "@playwright/test"
import { attachTerminal, mockAPI, newChatPicker, openPalette, pickNewChatProject, projectRow, session, setNewChatTransport } from "./helpers"

const identity = { node: { id: "n1", name: "host-a", os: "linux", version: "0" }, auth: "password", tailscale_user: "" }
const twoHoursAgo = new Date(Date.now() - 2 * 60 * 60 * 1000).toISOString()
const terminal = (running: boolean) => ({ interactive: true, running, restarting: false, rows: 30, columns: 100, exit_code: 0 })

const sessions = [
  {
    id: "s1",
    name: "build",
    directory: "/home/oleg/agentpack",
    harness: "claude",
    mode: "default",
    state: terminal(true),
    started_at: twoHoursAgo,
    last_used: twoHoursAgo,
    started_by: { kind: "browser", user: "oleg@" },
  },
  {
    id: "s2",
    directory: "/home/oleg/oracle",
    harness: "codex",
    mode: "plan",
    state: terminal(false),
    started_at: twoHoursAgo,
    last_used: twoHoursAgo,
  },
]
const renamed = [sessions[0], { ...sessions[1], name: "oracle main" }]

// What GET /api/sessions returns. Tests change it to simulate new data on the next poll.
let reply: unknown[] = sessions
let fetches = 0

test.beforeEach(async ({ page }) => {
  await mockAPI(page)
  reply = sessions
  fetches = 0
  await page.route("**/api/config", (route) => route.fulfill({ json: { ui_build_id: "test-build" } }))
  await page.route("**/api/status", (route) => route.fulfill({ json: { claimed: true, legacy: false, email: "owner@example.com", authenticated: true } }))
  await page.route("**/api/identity", (route) => route.fulfill({ json: identity }))
  await page.route("**/api/nodes", (route) => route.fulfill({ json: [] }))
  // Aborting the stream makes the list poll on its 15 s fallback, as it does without live events.
  await page.route("**/api/events", (route) => route.abort())
  await page.route(/\/api\/sessions(\?.*)?$/, (route) => {
    fetches += 1
    return route.fulfill({ json: reply })
  })
})

test("focus on a row survives a refetch that changes the data", async ({ page }) => {
  await page.clock.install()
  await page.goto("/sessions")
  const rows = page.getByRole("navigation", { name: "Chats" }).locator("[data-row-key]")
  await expect(rows).toHaveCount(2)
  await expect(page.getByRole("textbox", { name: "First message" })).toBeFocused()
  await page.getByRole("link", { name: /^build/ }).focus()

  reply = renamed
  const polls = fetches
  await page.clock.runFor(16_000)
  await expect.poll(() => fetches).toBeGreaterThan(polls)
  await expect(page.getByRole("link", { name: /oracle main/ })).toBeVisible()
  await expect(page.getByRole("link", { name: /^build/ })).toBeFocused()
})

test("arrow keys open each session at once and leave one history entry", async ({ page }) => {
  await page.goto("/sessions")
  const rows = page.getByRole("navigation", { name: "Chats" }).locator("[data-row-key]")
  await rows.first().focus()

  const before = await page.evaluate(() => history.length)
  await page.keyboard.press("ArrowDown")
  await page.keyboard.press("ArrowUp")
  await page.keyboard.press("ArrowDown")
  await expect(page).toHaveURL(/\/sessions\/local\/s2$/)
  expect(await page.evaluate(() => history.length)).toBe(before + 1)
})

test("New session claims a Cursor CLI chat together with its first message", async ({ page }) => {
  const project = {
    directory: "/home/oleg/agentpack",
    name: "agentpack",
    folder_id: "f1",
    available: true,
    unavailable_reason: "",
    last_used: twoHoursAgo,
    launches: [],
    packages: [],
    mcp: [],
    error: "",
  }
  await page.route("**/api/projects", (route) => route.fulfill({ json: [project] }))
  let id = ""
  const starting = { ...sessions[0], harness: "agent", transport: "acp", conversation_state: "starting", state: terminal(false) }
  // Only the POST is answered here; GET falls through to the shared sessions mock.
  await page.route(/\/api\/sessions(\?.*)?$/, (route) => {
    if (route.request().method() !== "POST") return route.fallback()
    id = route.request().postDataJSON().id
    const claimed = { ...starting, id }
    reply = [...sessions, claimed]
    return route.fulfill({ json: claimed })
  })
  await page.route((url) => url.pathname === "/api/sessions/" + id + "/conversation", (route) => route.fulfill({
    body: JSON.stringify({ seq: 1, ts: 1, kind: "queued_prompt", payload: { queueId: id.slice("session-".length), text: { text: "tidy the overlay" } } }) + "\n",
    contentType: "application/x-ndjson",
  }))

  await page.goto("/sessions?new=1")
  await page.getByRole("button", { name: /^Agent:/ }).click()
  await page.getByRole("button", { name: /^Cursor CLI/ }).click()
  await page.getByRole("textbox", { name: "First message" }).fill("tidy the overlay")
  const posted = page.waitForRequest((request) => request.method() === "POST" && /\/api\/sessions$/.test(request.url()))
  await page.getByRole("button", { name: "Start" }).click()
  const body = (await posted).postDataJSON()
  expect(body).toMatchObject({ directory: "/home/oleg/agentpack", harness: "agent", first_message: "tidy the overlay" })
  await expect(page.locator('[data-slot="user-bubble"]').getByText("tidy the overlay")).toBeVisible()
  await expect(page.getByLabel("Conversation", { exact: true }).locator('[data-slot="thread-working"]')).toContainText("Starting Cursor CLI")
})

test("New session browses and starts in an unlisted folder using the keyboard", async ({ page }) => {
  await page.route(/\/api\/sessions(\?.*)?$/, (route) =>
    route.request().method() === "POST" ? route.fulfill({ json: { ...sessions[0], id: "created", directory: "/home/viewer/projects" } }) : route.fallback(),
  )
  await page.route("**/api/nodes", (route) => route.fulfill({ json: [{ id: "old", name: "Old gateway", online: true }] }))
  await page.route((url) => url.pathname === "/api/folders" && url.searchParams.get("node") === "old",
    (route) => route.fulfill({ status: 404, body: "404 page not found" }),
  )
  await page.goto("/sessions?new=1&machine=old")
  await newChatPicker(page, "Project").click()
  const browse = page.getByRole("button", { name: "Browse folders…" })
  await browse.click()
  const field = page.getByRole("textbox", { name: "Folder path" })
  await expect(page.getByRole("alert")).toHaveText(/Update Agentpack on Old gateway to browse its folders · Trace [a-f0-9]+/)
  await field.press("Escape")
  await expect(page.getByRole("textbox", { name: "Filter project" })).toBeVisible()
  await browse.click()
  await page.getByRole("button", { name: "on host-a", exact: true }).click()
  await field.fill("~/pro")
  await expect(page.getByRole("complementary", { name: "Browse folders" }).getByRole("button", { name: "projects", exact: true })).toBeVisible()
  await field.press("Tab")
  await expect(field).toHaveValue("~/projects/")
  await expect(page.getByRole("button", { name: /Use this folder/ })).toBeVisible()
  await field.press("Enter")
  await expect(page.getByRole("button", { name: "Project: projects" })).toBeVisible()
  await expect(page.getByRole("textbox", { name: "First message" })).toBeVisible()
  const posted = page.waitForRequest((request) => request.method() === "POST" && /\/api\/sessions$/.test(request.url()))
  await page.getByRole("textbox", { name: "First message" }).fill("Inspect this folder")
  await page.getByRole("textbox", { name: "First message" }).press("Enter")
  expect((await posted).postDataJSON()).toMatchObject({ directory: "/home/viewer/projects" })
})

test("New session creates and selects a folder on the chosen machine", async ({ page }) => {
  const parent = "/Users/viewer/projects"
  const path = parent + "/new-project"
  const onMachine = (url: URL) => url.searchParams.get("node") === "mac-air"
  await page.route("**/api/nodes", (route) => route.fulfill({ json: [{ id: "mac-air", name: "MacBook Air", online: true }] }))
  await page.route((url) => url.pathname === "/api/folders" && onMachine(url), (route) => {
    if (route.request().method() === "POST") return route.fulfill({ json: { path } })
    const directory = new URL(route.request().url()).searchParams.get("path") === "~/projects/" ? parent : path
    return route.fulfill({ json: {
      path: directory, parent, row: projectRow(directory, [], { last_used: "" }), entries: [], truncated: false,
    } })
  })
  await page.route((url) => url.pathname === "/api/sessions" && onMachine(url), (route) =>
    route.request().method() === "POST" ? route.fulfill({ json: { ...sessions[0], id: "created", directory: path } }) : route.fallback(),
  )
  await page.goto("/sessions?new=1&machine=mac-air")
  await newChatPicker(page, "Project").click()
  const browse = page.getByRole("button", { name: "Browse folders…" })
  await browse.click()
  const field = page.getByRole("textbox", { name: "Folder path" })
  await field.fill("~/projects/new-project")
  const created = page.waitForRequest((req) => req.method() === "POST" && new URL(req.url()).pathname === "/api/folders")
  await page.getByRole("button", { name: "Create folder “new-project”" }).click()
  const request = await created
  expect(onMachine(new URL(request.url()))).toBe(true)
  expect(request.postDataJSON()).toEqual({ parent, name: "new-project" })
  await expect(page.getByRole("button", { name: "Project: new-project" })).toBeVisible()
  const started = page.waitForRequest((req) => req.method() === "POST" && new URL(req.url()).pathname === "/api/sessions")
  await page.getByRole("textbox", { name: "First message" }).fill("Check the project")
  await page.getByRole("button", { name: "Start", exact: true }).click()
  const launch = await started
  expect(onMachine(new URL(launch.url()))).toBe(true)
  expect(launch.postDataJSON()).toMatchObject({ directory: path })
})

test("New session loads protected project details after the project is selected", async ({ page }) => {
  const directory = "/Users/viewer/Documents/private-project"
  const summary = projectRow(directory, [{ harness: "claude" }], { details_deferred: true })
  const details = {
    ...summary,
    details_deferred: false,
    modes: [{ name: "review", off_packages: [], partial_packages: [], off_mcp: [] }],
  }
  const reads: string[] = []
  await page.route((url) => url.pathname === "/api/projects", (route) => {
    const selected = new URL(route.request().url()).searchParams.get("directory")
    if (selected) reads.push(selected)
    return route.fulfill({ json: [selected ? details : summary] })
  })
  await page.goto("/sessions?new=1")
  await expect(page.getByRole("textbox", { name: "First message" })).toBeVisible()
  expect(reads).toEqual([])
  await pickNewChatProject(page, /private-project/)
  await page.getByRole("button", { name: /^Mode:/ }).click()
  await expect(page.getByRole("button", { name: "review", exact: true })).toBeVisible()
  expect(reads).toEqual([directory])
})

test("The project page loads details for a protected folder when opened", async ({ page }) => {
  const directory = "/Users/viewer/Documents/private-project"
  reply = [{ ...sessions[0], directory }]
  let selected: string | null = null
  await page.route((url) => url.pathname === "/api/projects", (route) => {
    const requested = new URL(route.request().url()).searchParams.get("directory")
    if (requested) selected = requested
    return route.fulfill({ json: [projectRow(directory, [], { details_deferred: !requested })] })
  })
  await page.goto("/sessions")
  const row = page.getByRole("navigation", { name: "Chats" }).getByRole("link", { name: /build/ })
  await row.click({ button: "right" })
  expect(selected).toBeNull()
  await page.getByRole("menuitem", { name: "Project settings…" }).click()
  await expect(page.getByLabel("Add a package or MCP server")).toBeVisible()
  expect(selected).toBe(directory)
})

test("project switches and login choices apply immediately", async ({ page }) => {
  const directory = sessions[0]!.directory
  const url = "https://mcp.linear.app/mcp"
  const module = "github.com/acme/linear"
  let disabled = true
  await page.route((url) => url.pathname === "/api/projects", (route) => route.fulfill({ json: [projectRow(directory, [], {
    mcp: [{ name: "linear", launcher: "remote", source: "plugin", module, url, disabled }],
  })] }))
  await page.route("**/api/mcp/credentials", (route) => route.fulfill({ json: { credentials: [
    { id: "c2", match: url, kind: "oauth", label: "Client", status: "connected" },
  ] } }))
  await page.route("**/api/projects/settings", (route) => {
    if (route.request().postDataJSON().mcp_enabled?.linear) disabled = false
    return route.fulfill({ status: 204 })
  })
  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto(`/sessions/project/local/${encodeURIComponent(directory)}`)
  const switched = page.waitForRequest("**/api/projects/settings")
  await page.getByRole("switch", { name: "Use linear" }).click()
  expect((await switched).postDataJSON()).toMatchObject({ directory, mcp_enabled: { linear: true } })
  await page.getByRole("button", { name: /linear login:/ }).click()
  const chosen = page.waitForRequest("**/api/projects/settings")
  await page.getByRole("menuitem", { name: "Client" }).click()
  expect((await chosen).postDataJSON()).toMatchObject({ directory, plugin_logins: { linear: { module, url, credential: "c2" } } })
})

test("closing New session drops the folder it was opened for", async ({ page }) => {
  await page.goto("/sessions?new=1&machine=local&folder=%2Fhome%2Foleg%2Foracle")
  await expect(page.getByRole("button", { name: "Project: oracle" })).toBeVisible()
  await page.getByRole("textbox", { name: "First message" }).press("Escape")
  await expect(page).toHaveURL("/sessions")
  await expect(newChatPicker(page, "Project")).toHaveAccessibleName("Project: previous")
})

test("a reload paints the last-known list before the gateway answers", async ({ page }) => {
  await page.clock.install()
  await page.goto("/sessions")
  const rows = page.getByRole("navigation", { name: "Chats" }).locator("[data-row-key]")
  await expect(rows).toHaveCount(2)
  await page.evaluate(() => window.dispatchEvent(new Event("pagehide")))
  await page.waitForFunction(() => new Promise((resolve, reject) => {
    const opening = indexedDB.open("agentpack-cache", 2)
    opening.onerror = () => reject(opening.error)
    opening.onsuccess = () => {
      const db = opening.result
      const transaction = db.transaction("entries")
      const request = transaction.objectStore("entries").get('["m","local","sessions"]')
      transaction.oncomplete = () => {
        db.close()
        resolve(request.result !== undefined)
      }
      transaction.onerror = () => reject(transaction.error)
    }
  }))
  // An entry from another build is dropped on the next restore.
  const entry = (write: boolean) => page.evaluate((write) => new Promise((resolve, reject) => {
    const opening = indexedDB.open("agentpack-cache", 2)
    opening.onerror = () => reject(opening.error)
    opening.onsuccess = () => {
      const db = opening.result
      const transaction = db.transaction("entries", write ? "readwrite" : "readonly")
      const store = transaction.objectStore("entries")
      const request = write ? store.put({ build: "old", at: Date.now(), chat: 0, query: { queryKey: ["status"], state: {} } }, "stale") : store.get("stale")
      transaction.oncomplete = () => {
        db.close()
        resolve(request.result !== undefined)
      }
      transaction.onerror = () => reject(transaction.error)
    }
  }), write)
  await entry(true)
  await page.route(/\/api\/sessions(\?.*)?$/, () => undefined)
  await page.reload()
  await expect(rows).toHaveCount(2)
  await expect.poll(() => entry(false)).toBe(false)
})

test("close hides the row immediately and restores it if the request fails", async ({ page }) => {
  const attempts: unknown[] = []
  let release!: () => void
  const response = new Promise<void>((resolve) => { release = resolve })
  let releaseRetry!: () => void
  const retryResponse = new Promise<void>((resolve) => { releaseRetry = resolve })
  await page.route("**/api/sessions/*", async (route) => {
    if (route.request().method() !== "PATCH") return route.fallback()
    attempts.push(route.request().postDataJSON())
    await (attempts.length === 1 ? response : retryResponse)
    await route.fulfill({ status: 409, body: "Still running" })
  })
  await page.goto("/sessions")
  const rows = page.getByRole("navigation", { name: "Chats" }).locator("[data-row-key]")
  await expect(rows).toHaveCount(2)
  await rows.last().click({ button: "right" })
  await page.getByRole("menuitem", { name: /^Close(?: |$)/ }).click()
  await expect(rows).toHaveCount(1)
  release()
  await expect(rows).toHaveCount(2)
  await page.getByRole("button", { name: "Retry", exact: true }).click()
  await expect.poll(() => attempts).toEqual([{ closed: true }, { closed: true }])
  await expect(rows).toHaveCount(1)
  releaseRetry()
  await expect(rows).toHaveCount(2)
})

test("the palette reviews Stop agent before making a request", async ({ page }) => {
  const stopped: string[] = []
  const closed: unknown[] = []
  await attachTerminal(page)
  await page.route("**/api/sessions/*/stop", (route) => {
    stopped.push(new URL(route.request().url()).pathname)
    reply = [{ ...sessions[0], state: terminal(false), ended_at: new Date().toISOString() }, sessions[1]]
    return route.fulfill({ json: { stopped: true } })
  })
  await page.route("**/api/sessions/s1", (route) => {
    if (route.request().method() !== "PATCH") return route.fallback()
    closed.push(route.request().postDataJSON())
    return route.fulfill({ json: {} })
  })
  await page.goto("/sessions/local/s1")
  await expect(page.getByRole("navigation", { name: "Chats" })).toBeVisible()
  await openPalette(page)
  await page.getByRole("combobox", { name: "Search sessions and commands" }).fill("Stop Claude")
  await page.getByRole("option", { name: "Stop Claude…" }).click()
  const alert = page.getByRole("alertdialog")
  await expect(alert).toContainText("Stops Claude on host-a · build")
  await expect(alert.getByRole("button", { name: "Cancel" })).toBeFocused()
  expect(stopped).toEqual([])
  await alert.getByRole("button", { name: "Stop Agent" }).click()
  await expect.poll(() => stopped).toEqual(["/api/sessions/s1/stop"])
  await expect(page).toHaveURL(/\/sessions\/local\/s1$/)
  await expect(page.locator('[data-row-key="local:s1"]')).toBeVisible()
  expect(closed).toEqual([])
})

test("the palette names what Close stops before sending the request", async ({ page }) => {
  const requests: { action: string; body?: unknown }[] = []
  await attachTerminal(page)
  await page.route("**/api/sessions/s1/stop", (route) => {
    requests.push({ action: "stop" })
    return route.fulfill({ json: { stopped: true } })
  })
  await page.route("**/api/sessions/s1", (route) => {
    if (route.request().method() !== "PATCH") return route.fallback()
    requests.push({ action: "close", body: route.request().postDataJSON() })
    reply = [{ ...sessions[0], closed_at: new Date().toISOString(), state: terminal(false) }, sessions[1]]
    return route.fulfill({ json: {} })
  })
  await page.goto("/sessions/local/s1")
  await expect(page.getByRole("navigation", { name: "Chats" })).toBeVisible()
  await openPalette(page)
  await page.getByRole("combobox", { name: "Search sessions and commands" }).fill("Close session")
  const close = page.getByRole("option", { name: "Close session…", exact: true })
  await close.click()
  const alert = page.getByRole("alertdialog")
  const cancel = alert.getByRole("button", { name: "Cancel" })
  await expect(alert).toContainText("Stops Claude on host-a · build")
  await expect(alert).toContainText(/history/i)
  await expect(cancel).toBeFocused()
  expect(requests).toEqual([])
  await cancel.click()
  await expect(alert).toBeHidden()
  expect(requests).toEqual([])
  await openPalette(page)
  await page.getByRole("combobox", { name: "Search sessions and commands" }).fill("Close session")
  await close.click()
  await alert.getByRole("button", { name: "Stop and Close" }).click()
  await expect.poll(() => requests).toEqual([{ action: "close", body: { closed: true } }])
  await expect(page).toHaveURL("/sessions")
  const row = page.getByRole("navigation", { name: "Chats" }).getByRole("link", { name: /^build/ })
  await expect(row).toHaveCount(0)
  await page.getByRole("button", { name: "Find", exact: true }).click()
  await page.getByRole("textbox", { name: "Find a chat" }).fill("build")
  await expect(row).toBeVisible()
})

test("a chat's row menu switches agentpack tools, and its count word opens the chats its agent started", async ({ page }) => {
  const chat = { ...sessions[0], id: "c1", name: "lead", transport: "acp", conversation_state: "working", tools: true }
  const helper = { ...chat, id: "c2", name: "helper", harness: "codex", parent_id: "c1", started_by: { kind: "browser", user: "oleg@", agent: "claude" } }
  reply = [helper, sessions[1], chat]
  const bodies: unknown[] = []
  await page.route("**/api/sessions/c1/tools", (route) => {
    bodies.push(route.request().postDataJSON())
    return route.fulfill({ json: { tools: false } })
  })
  await page.goto("/sessions")
  const rows = page.getByRole("navigation", { name: "Chats" }).locator("[data-row-key]")
  await expect(rows).toHaveCount(2)
  await page.getByRole("button", { name: "1 chat" }).click()
  await expect(rows.filter({ hasText: "helper" })).toContainText("Codex · ")
  for (const name of ["lead", "helper"]) {
    const status = rows.filter({ hasText: name }).getByRole("status")
    await expect(status.locator(".progress-line")).toBeVisible()
    await expect(status.getByText("Working", { exact: true })).toHaveCSS("position", "absolute")
    await expect(status.getByText("Working", { exact: true })).toHaveCSS("clip-path", "inset(50%)")
  }
  await expect(rows).toHaveCount(3)
  await rows.filter({ hasText: "lead" }).click({ button: "right" })
  const toggle = page.getByRole("menuitemcheckbox", { name: "agentpack Tools" })
  await expect(toggle).toHaveAttribute("aria-checked", "true")
  await toggle.click()
  await expect.poll(() => bodies).toEqual([{ enabled: false }])
})

test("⌘⇧J opens a waiting chat to answer permission, and ⌘K jumps to another chat", async ({ page }) => {
  const waiting = { ...sessions[0], id: "c1", name: "refactor staging", transport: "acp", conversation_state: "needs_you" }
  reply = [waiting, sessions[1]]
  const request = '{"seq":1,"ts":1,"kind":"permission_request","payload":{"requestId":"p1","tool":"Bash","summary":"go test ./...","options":[{"id":"allow","label":"Allow once"},{"id":"deny","label":"Deny"}]}}\n'
  await page.route("**/api/sessions/c1/conversation", (route) => route.fulfill({ body: request, contentType: "application/x-ndjson" }))
  const answers: unknown[] = []
  await page.route("**/api/sessions/c1/conversation/permission", (route) => {
    answers.push(route.request().postDataJSON())
    return route.fulfill({ json: { accepted: true } })
  })
  await attachTerminal(page)
  await page.goto("/sessions/local/s2")
  await expect(page.getByRole("heading", { name: "Needs you" })).toBeVisible()
  await expect(page).toHaveURL("/sessions/local/s2")
  await page.keyboard.press("ControlOrMeta+Shift+j")
  await expect(page).toHaveURL(/\/sessions\/local\/c1$/)
  await page.getByRole("button", { name: /Allow once/ }).click()
  await expect.poll(() => answers).toEqual([{ request_id: "p1", option_id: "allow" }])
  await openPalette(page)
  await page.getByRole("combobox", { name: "Search sessions and commands" }).fill("oracle")
  await page.keyboard.press("Enter")
  await expect(page).toHaveURL(/\/sessions\/local\/s2$/)
})

test("New worktree starts the chat on its own branch and brings uncommitted changes", async ({ page }) => {
  const project = { directory: "/home/oleg/agentpack", name: "agentpack", folder_id: "f1", available: true, unavailable_reason: "", last_used: twoHoursAgo, launches: [], packages: [], mcp: [], error: "", git: { branch: "main", head: "abc", dirty: 2 } }
  await page.route("**/api/projects", (route) => route.fulfill({ json: [project] }))
  await page.route("**/api/worktrees", (route) => route.fulfill({ json: { git: true, worktrees: [] } }))
  await page.goto("/sessions?new=1")
  await newChatPicker(page, "Branch").click()
  await page.getByRole("button", { name: "New worktree", exact: true }).click()
  await page.getByRole("textbox", { name: "First message" }).fill("Fix the cache")
  await expect(page.getByText("New branch ap/fix-the-cache.", { exact: false })).toBeVisible()
  await expect(page.getByRole("checkbox", { name: /Bring 2 uncommitted changes/ })).toBeChecked()
  const posted = page.waitForRequest((request) => request.method() === "POST" && /\/api\/sessions$/.test(request.url()))
  await page.getByRole("button", { name: "Start" }).click()
  expect((await posted).postDataJSON()).toMatchObject({ directory: "/home/oleg/agentpack", worktree: "new", worktree_name: "Fix the cache", carry: true })
})

test("New worktree reads Needs update on a gateway without worktrees", async ({ page }) => {
  const project = { directory: "/home/oleg/agentpack", name: "agentpack", folder_id: "f1", available: true, unavailable_reason: "", last_used: twoHoursAgo, launches: [], packages: [], mcp: [], error: "", git: { branch: "main", head: "abc", dirty: 0 } }
  await page.route("**/api/projects", (route) => route.fulfill({ json: [project] }))
  await page.route("**/api/worktrees", (route) => route.fulfill({ status: 404, json: { error: "not found" } }))
  await page.goto("/sessions?new=1")
  await expect(page.getByText(/Update agentpack on .* to manage worktrees/)).toBeVisible()
  await expect(page.getByRole("button", { name: "New worktree", exact: true })).toHaveCount(0)
  const posted = page.waitForRequest((request) => request.method() === "POST" && /\/api\/sessions$/.test(request.url()))
  await page.getByRole("textbox", { name: "First message" }).fill("Check the project")
  await page.getByRole("button", { name: "Start", exact: true }).click()
  expect((await posted).postDataJSON()).not.toHaveProperty("worktree")
})

test("a 320 px launch keeps its project, agent, and Start controls in view", async ({ page }) => {
  const directory = `/work/${"unbroken-project-path".repeat(6)}/site`
  await page.setViewportSize({ width: 320, height: 568 })
  await page.route("**/api/projects", (route) => route.fulfill({ json: [projectRow(directory)] }))
  await page.goto("/sessions?new=1")
  const dialog = page.getByRole("form", { name: "New chat" })
  await expect(newChatPicker(page, "Project")).toHaveAccessibleName("Project: site")
  await expect(newChatPicker(page, "Agent")).toBeInViewport({ ratio: 1 })
  expect(await dialog.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true)
  await expect(dialog.getByRole("button", { name: "Start", exact: true })).toBeInViewport()
})

test("Resume omits the draft and Resume and send queues the previewed text", async ({ page }) => {
  const directory = sessions[0]!.directory
  await page.route("**/api/projects", (route) => route.fulfill({ json: [projectRow(directory)] }))
  await page.route("**/api/agent-sessions**", (route) => route.fulfill({ json: { sessions: [{ id: "native-1", title: "Review logs", cwd: directory }] } }))
  const bodies: Record<string, unknown>[] = []
  await page.route(/\/api\/sessions(\?.*)?$/, (route) => {
    if (route.request().method() !== "POST") return route.fallback()
    const body = route.request().postDataJSON()
    bodies.push(body)
    const info = { ...sessions[0], id: body.id, transport: "acp", conversation_state: "idle" }
    reply = [info]
    return route.fulfill({ json: info })
  })

  await page.goto("/sessions?new=1")
  const sheet = page.getByRole("form", { name: "New chat" })
  const first = sheet.getByRole("textbox", { name: "First message" })
  const message = "Review the logs\nthen summarize"
  await first.fill(message)
  const setupResume = async () => {
    await sheet.getByRole("button", { name: "Resume", exact: true }).click()
    await sheet.getByRole("button", { name: "Review logs", exact: true }).click()
    await expect(sheet.getByRole("textbox", { name: "Message to send after resuming" })).toHaveValue(message)
  }
  await setupResume()
  await sheet.getByRole("button", { name: "Resume only", exact: true }).click()
  await expect(sheet).toBeHidden()
  expect(bodies[0]).toMatchObject({ agent_session_id: "native-1", directory })
  expect(bodies[0]).not.toHaveProperty("first_message")

  await page.goBack()
  await expect(first).toHaveValue(message)
  await setupResume()
  await sheet.getByRole("button", { name: "Resume and send", exact: true }).click()
  await expect(sheet).toBeHidden()
  expect(bodies[1]).toMatchObject({ agent_session_id: "native-1", first_message: message })
})

test("reviewed launch keeps the message in the chat when worktree preparation fails", async ({ page }) => {
  const directory = sessions[0]!.directory
  const existing = "/home/oleg/.local/share/agentpack/worktrees/0123456789abcdef/fix-login"
  await page.route("**/api/projects", (route) => route.fulfill({ json: [projectRow(directory, [], { git: { head: "abc", branch: "main", dirty: 0 } })] }))
  await page.route("**/api/worktrees", (route) => route.fulfill({ json: { git: true, worktrees: [
    { path: existing, branch: "fix/login-loop", main: directory, sessions: [] },
  ] } }))
  let release!: () => void
  const wait = new Promise<void>((resolve) => { release = resolve })
  let id = ""
  let retried = ""
  const trace = "0123456789abcdef0123456789abcdef"
  const stopped = () => ({ ...sessions[0], id, transport: "acp", state: { ...terminal(false), interactive: false, exit_code: 1 } })
  await page.route(/\/api\/sessions(\?.*)?$/, async (route) => {
    if (route.request().method() !== "POST") return route.fallback()
    const retry = new URL(route.request().url()).searchParams.get("retry_start")
    if (retry) {
      retried = retry
      expect(route.request().postDataJSON()).toEqual({ id })
      const starting = { ...stopped(), conversation_state: "starting" }
      reply = [starting]
      return route.fulfill({ json: starting })
    }
    expect(route.request().postDataJSON()).toMatchObject({ directory, worktree: existing, first_message: "Keep this draft" })
    id = route.request().postDataJSON().id
    await wait
    const failed = { ...stopped(), ended_at: twoHoursAgo }
    reply = [failed]
    return route.fulfill({ json: failed })
  })
  await page.route((url) => url.pathname === "/api/sessions/" + id + "/conversation", (route) => route.fulfill({
    body: [
      { seq: 1, ts: 1, kind: "queued_prompt", payload: { queueId: id.slice("session-".length), text: { text: "Keep this draft" } } },
      { seq: 2, ts: 2, kind: "notice", payload: { severity: "error", code: "start_preparation_failed", title: "Could not start Claude", description: "This worktree was removed.", trace_id: trace } },
    ].map((entry) => JSON.stringify(entry)).join("\n") + "\n",
    contentType: "application/x-ndjson",
  }))
  await page.goto("/sessions?new=1")
  const sheet = page.getByRole("form", { name: "New chat" })
  const draft = sheet.getByRole("textbox", { name: "First message" })
  await draft.fill("Keep this draft")
  const workspace = newChatPicker(page, "Branch")
  await workspace.click()
  await page.getByRole("dialog", { name: "Branch" }).getByRole("button", { name: /^fix\/login-loop/ }).click()
  await expect(sheet.getByText(/Shares fix\/login-loop/)).toBeVisible()
  try {
    await sheet.getByRole("button", { name: "Start" }).click()
    await expect(sheet).toBeHidden()
    await expect(page.locator("[data-slot=user-bubble]").filter({ hasText: "Keep this draft" })).toBeVisible()
  } finally {
    release()
  }
  await expect(page.getByText("This worktree was removed.")).toBeVisible()
  await expect(page.getByText("Trace " + trace)).toBeVisible()
  await expect(page.locator("[data-slot=user-bubble]").filter({ hasText: "Keep this draft" })).toBeVisible()
  await page.getByRole("main").getByRole("button", { name: "Retry", exact: true }).click()
  await expect.poll(() => retried).toBe(trace)
  await expect(page).toHaveURL("/sessions/local/" + id)
})

test("an interrupted chat launch checks the claimed ID without posting again", async ({ page }) => {
  await page.route("**/api/projects", (route) => route.fulfill({ json: [projectRow(sessions[0]!.directory)] }))
  const launchIDs: string[] = []
  await page.route(/\/api\/sessions(\?.*)?$/, (route) => {
    if (route.request().method() !== "POST") return route.fallback()
    launchIDs.push(route.request().postDataJSON().id)
    return route.abort("failed")
  })
  await page.route("**/api/sessions/session-*", (route) => {
    const id = new URL(route.request().url()).pathname.split("/").at(-1)
    if (route.request().method() !== "GET" || id !== launchIDs[0]) return route.fallback()
    return route.fulfill({ json: { ...sessions[0], id, transport: "acp", conversation_state: "starting", state: terminal(false) } })
  })
  await page.goto("/sessions?new=1")
  const sheet = page.getByRole("form", { name: "New chat" })
  await sheet.getByRole("textbox", { name: "First message" }).fill("Check the project")
  await sheet.getByRole("button", { name: "Start", exact: true }).click()
  await expect(sheet).toBeHidden()
  await expect(page.getByRole("textbox", { name: /message/i })).toBeEditable()
  expect(launchIDs).toHaveLength(1)
  expect(launchIDs[0]).toMatch(/^session-[a-f0-9]{32}$/)
  await expect(page).toHaveURL(`/sessions/local/${launchIDs[0]}`)
  await expect(sheet).toBeHidden()
})

test("launch checks installation and signs in on the chosen machine without losing the message", async ({ page }) => {
  const machine = "birch"
  const directory = "/srv/teams/web"
  const message = "Keep the draft across login"
  const methods = [{ id: "chatgpt", label: "ChatGPT account" }]
  let signedIn = false
  let id = ""
  await page.route("**/api/nodes", (route) => route.fulfill({ json: [{ id: machine, name: machine, online: true }] }))
  await page.route((url) => url.pathname === "/api/projects" && url.searchParams.get("node") === machine,
    (route) => route.fulfill({ json: [projectRow(directory)] }))
  await page.route("**/api/agents?node=birch", (route) => route.fulfill({ json: { agents: [
    { harness: "codex", installed: true, signed_in: signedIn, methods },
    { harness: "agent", installed: false, signed_in: false },
  ] } }))
  await page.route("**/api/agents/codex/login?node=birch", (route) => {
    expect(route.request().postDataJSON()).toEqual({ method: "chatgpt" })
    return route.fulfill({ json: { id: "agent-sign-in", state: "waiting" } })
  })
  await page.route("**/api/agents/codex/login/agent-sign-in?node=birch", (route) => {
    signedIn = true
    reply = [{ ...sessions[1], node_id: machine, id, directory, transport: "acp", conversation_state: "working", state: terminal(true) }]
    return route.fulfill({ json: { id: "agent-sign-in", state: "done" } })
  })
  await page.route(/\/api\/sessions(\?.*)?$/, (route) => {
    if (route.request().method() !== "POST") return route.fallback()
    const body = route.request().postDataJSON()
    expect(new URL(route.request().url()).searchParams.get("node")).toBe(machine)
    expect(body).toMatchObject({ directory, first_message: message, harness: "codex" })
    id = body.id
    const stopped = { ...sessions[1], node_id: machine, id, directory, transport: "acp", ended_at: twoHoursAgo, state: { ...terminal(false), interactive: false } }
    reply = [stopped]
    return route.fulfill({ json: stopped })
  })
  await page.route((url) => url.pathname === "/api/sessions/" + id + "/conversation", (route) => route.fulfill({
    body: [
      { seq: 1, ts: 1, kind: "queued_prompt", payload: { queueId: id.slice("session-".length), text: { text: message } } },
      { seq: 2, ts: 2, kind: "notice", payload: { severity: "error", code: "auth_required", harness: "codex", methods } },
      ...(signedIn ? [{ seq: 3, ts: 3, kind: "agent_message_chunk", payload: { text: { text: "I can review this now." } } }] : []),
    ].map((entry) => JSON.stringify(entry)).join("\n") + "\n",
    contentType: "application/x-ndjson",
  }))
  await page.goto(`/sessions?new=1&machine=${machine}&folder=${encodeURIComponent(directory)}`)
  const sheet = page.getByRole("form", { name: "New chat" })
  const draft = sheet.getByRole("textbox", { name: "First message" })
  await newChatPicker(page, "Agent").click()
  await expect(page.getByRole("dialog", { name: "Agent" }).getByRole("button", { name: /^Cursor CLI/ })).toHaveCount(0)
  await page.keyboard.press("Escape")
  await draft.fill(message)
  await sheet.getByRole("button", { name: "Start" }).click()
  await expect(sheet).toBeHidden()
  const signIn = page.getByRole("group", { name: "Sign in to Codex" })
  await expect(page.getByRole("list", { name: "Queued messages" })).toContainText(message)
  await signIn.getByRole("button", { name: "Sign in with ChatGPT account" }).click()
  await expect(page.getByText("I can review this now.")).toBeVisible()
  await expect(page.getByRole("textbox", { name: /message/i })).toBeEditable()
})

test("folder recovery stays on the selected machine and can reveal hidden folders", async ({ page }) => {
  const calls: URL[] = []
  await page.route("**/api/nodes", (route) => route.fulfill({ json: [{ id: "birch", name: "birch", online: true }] }))
  await page.route((url) => url.pathname === "/api/folders", (route) => {
    const url = new URL(route.request().url())
    calls.push(url)
    const path = url.searchParams.get("path")
    if (path === "/srv/missing/") return route.fulfill({ status: 404, body: "Folder not found." })
    const directory = path === "/srv/" ? "/srv" : "/home/viewer"
    return route.fulfill({ json: { path: directory, parent: "/", row: projectRow(directory), entries: [{ name: ".private", hidden: true, pack: false }], truncated: false } })
  })
  await page.goto("/sessions?new=1&machine=birch")
  await newChatPicker(page, "Project").click()
  const browse = page.getByRole("button", { name: "Browse folders…" })
  await browse.click()
  const path = page.getByRole("textbox", { name: "Folder path" })
  await path.fill("/srv/missing/")
  await expect(page.getByRole("alert")).toHaveText(/No folder \/srv\/missing\/ on birch\. · Trace [a-f0-9]+/)
  await page.getByRole("button", { name: "Go up" }).click()
  await expect(path).toHaveValue("/srv/")
  const folders = page.getByRole("complementary", { name: "Browse folders" })
  await expect(folders.getByText("birch · /srv", { exact: true })).toBeVisible()
  await expect(folders.getByRole("button", { name: ".private", exact: true })).toHaveCount(0)
  await folders.getByRole("checkbox", { name: "Show hidden folders" }).check()
  await expect(folders.getByRole("button", { name: ".private", exact: true })).toBeVisible()
  expect(calls.every((url) => url.searchParams.get("node") === "birch")).toBe(true)
})

test("offline session details keep the title and saved history without a terminal socket", async ({ page }) => {
  await page.route("**/api/nodes", (route) => route.fulfill({ json: [{ id: "birch", name: "birch", online: false }] }))
  const base = { ...sessions[0], node_id: "birch", reachable: false, last_sync: twoHoursAgo }
  reply = [
    { ...base, id: "remote-terminal", name: "Build output" },
    { ...base, id: "remote-chat", name: "Review output", transport: "acp", conversation_state: "idle" },
  ]
  await page.route((url) => url.pathname === "/api/sessions/remote-chat/conversation", (route) => route.fulfill({
    body: '{"seq":1,"ts":1,"kind":"prompt","payload":{"text":{"text":"Read our saved review"}}}\n',
    contentType: "application/x-ndjson",
  }))
  const terminal = await attachTerminal(page)
  await page.goto("/sessions/birch/remote-terminal")
  await expect(page.getByRole("heading", { name: "Build output", level: 1 })).toBeVisible()
  await expect(page.getByText(/birch · Last seen .*Offline/)).toBeVisible()
  await page.getByRole("link", { name: /Review output/ }).click()
  await expect(page.getByText("Read our saved review")).toBeVisible()
  await expect(page.getByRole("heading", { name: "Review output", level: 1 })).toBeVisible()
  await expect(page.getByRole("textbox", { name: /message/i })).toHaveCount(0)
  expect(terminal.sockets).toHaveLength(0)
})

test("a terminal opens before the worker connects and retries the lookup", async ({ page }) => {
  const directory = sessions[0]!.directory
  await page.route("**/api/projects", (route) => route.fulfill({ json: [projectRow(directory)] }))
  let claim = ""
  let posts = 0
  let lookups = 0
  await page.route(/\/api\/sessions(\?.*)?$/, (route) => {
    if (route.request().method() !== "POST") return route.fallback()
    posts++
    const body = route.request().postDataJSON()
    expect(body).toMatchObject({ directory, transport: "terminal" })
    claim = body.id
    return route.abort("failed")
  })
  await page.route("**/api/sessions/session-*", (route) => {
    const id = new URL(route.request().url()).pathname.split("/").at(-1)
    if (id !== claim || route.request().method() !== "GET") return route.fallback()
    lookups++
    return route.fulfill({ json: { ...sessions[0], id, transport: "terminal", state: { ...terminal(true), interactive: lookups > 1 } } })
  })
  const worker = await attachTerminal(page)
  await page.goto("/sessions?new=1")
  const sheet = page.getByRole("form", { name: "New chat" })
  await setNewChatTransport(page, "terminal")
  await sheet.getByRole("button", { name: "Open terminal" }).click()
  await expect(sheet).toBeHidden()
  const retry = page.locator('[data-slot="activity"]').getByRole("button", { name: "Retry" })
  await expect(retry).toBeVisible()
  expect(claim).toMatch(/^session-[a-f0-9]{32}$/)
  expect(worker.sockets).toHaveLength(0)
  await retry.click()
  await expect(sheet).toBeHidden()
  await expect(page).toHaveURL(`/sessions/local/${claim}`)
  await expect(page.locator(".xterm-screen")).toBeVisible()
  expect(posts).toBe(1)
})

test("a terminal on an older peer opens with an update hint", async ({ page }) => {
  await page.route("**/api/projects", (route) => route.fulfill({ json: [projectRow(sessions[0]!.directory)] }))
  let posts = 0
  await page.route(/\/api\/sessions(\?.*)?$/, (route) => {
    if (route.request().method() !== "POST") return route.fallback()
    posts++
    return route.fulfill({ status: 404, body: "not found" })
  })
  await page.goto("/sessions?new=1")
  const sheet = page.getByRole("form", { name: "New chat" })
  await sheet.getByRole("textbox", { name: "First message" }).fill("Stay in this setup")
  await setNewChatTransport(page, "terminal")
  await sheet.getByRole("button", { name: "Open terminal" }).click()
  await expect(page.locator('[data-slot="activity"]')).toContainText("Needs update")
  await expect(sheet).toBeHidden()
  await expect(page).toHaveURL(/\/sessions\/local\/session-/)
  expect(posts).toBe(1)
})

test("a chat row leaves New chat, and Close returns to Build", async ({ page }) => {
  await mockAPI(page)
  await page.route("**/api/sessions", (route) => route.request().method() === "GET"
    ? route.fulfill({ json: [{ ...session, id: "chat-two", transport: "acp", title: "Running one", conversation_state: "working" }] })
    : route.fallback())
  await page.goto("/sessions?new=1")
  await expect(page.getByRole("heading", { name: "New chat" })).toBeVisible()
  await page.getByRole("button", { name: "Close", exact: true }).click()
  await expect(page).not.toHaveURL(/new=/)
  await page.goto("/sessions?new=1")
  await page.getByRole("link", { name: /Running one/ }).first().click()
  await expect(page).toHaveURL(/\/sessions\/local\/chat-two$/)
  await expect(page.getByRole("heading", { name: "New chat" })).toHaveCount(0)
})
