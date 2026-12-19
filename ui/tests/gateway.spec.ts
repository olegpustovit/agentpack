import { expect, test, type Page, type WebSocketRoute } from "@playwright/test"
import { attachTerminal, mockAPI, projectRow, session } from "./helpers"

// Rows carry data-row-key="<machine>:<session id>"; local rows use the machine id "local".
const gwRow = (page: Page, key: string) => page.locator(`[data-row-key="${key}"]`)
const gwMore = (page: Page, key: string) => gwRow(page, key).locator("xpath=..").getByRole("button", { name: /^More actions/ })
// The terminal stage is the only element with aria-busy on the session route.
const gwStage = (page: Page) => page.locator("div[aria-busy]")
const gwSessions = (page: Page) => page.getByRole("navigation", { name: "Chats" })
const gwSystemLink = (page: Page) => page.getByRole("link", { name: "System", exact: true })
const gwDesktopViewport = { width: 1280, height: 800 }
// Reconnects add a query string (?since=), so the socket route must match it too.
const gwTerminalSocket = "**/api/sessions/*/terminal*"

// Triggers query invalidation through the live-updates retry control (mockAPI aborts /api/events).
async function gwRefresh(page: Page) {
  await page.clock.runFor(10_000)
  await page.getByRole("status").getByRole("button", { name: "retry" }).click()
}

// Detaches the open terminal. Phones hide the row menu behind the terminal, so Back does it there;
// on desktop the row's Close terminal does it.
async function gwDetach(page: Page, key: string) {
  const back = page.getByRole("link", { name: "‹ Build", exact: true })
  if (await back.isVisible()) {
    await back.click()
    return
  }
  await gwMore(page, key).click()
  await page.getByRole("menuitem", { name: "Close terminal" }).click()
}


// The whole xterm buffer as text, so assertions hold for the DOM and WebGL renderers alike.
async function gwBuffer(page: Page): Promise<string> {
  return page.evaluate(() => {
    const buffer = window.__agentpackTerminal?.buffer.active
    if (!buffer) return ""
    const lines: string[] = []
    for (let index = 0; index < buffer.length; index++) lines.push(buffer.getLine(index)?.translateToString(true) ?? "")
    return lines.join("\n")
  })
}



// Reads a request body's string or boolean field without casting.
function gwString(body: unknown, key: string): string {
  if (typeof body !== "object" || body === null) return ""
  const value: unknown = new Map<string, unknown>(Object.entries(body)).get(key)
  return typeof value === "string" ? value : ""
}

const gwText = (value: string | Buffer) => (typeof value === "string" ? value : value.toString())
const gwCtrlC = (value: string | Buffer) => typeof value !== "string" && Buffer.from(value).equals(Buffer.from([3]))

// A socket the test expects to exist; a missing one fails here with a clear message.
function gwSocket(sockets: WebSocketRoute[], index: number): WebSocketRoute {
  const ws = sockets[index]
  if (!ws) throw new Error(`terminal socket ${index} was never opened`)
  return ws
}

test("host grid stays fixed while fit, zoom and browser size change", async ({ page }) => {
  const requests = await mockAPI(page)
  const controls = await attachTerminal(page)
  await page.goto("/")
  await gwRow(page, "local:local-one").click()
  await expect(page.locator(".xterm-screen")).toBeVisible()
  await expect.poll(() => page.evaluate(() => [window.__agentpackTerminal?.cols, window.__agentpackTerminal?.rows])).toEqual([80, 24])

  await page.setViewportSize({ width: 1024, height: 700 })
  await page.getByRole("button", { name: "1:1" }).click()
  await expect(page.getByText("100%", { exact: true })).toBeVisible()
  const actual = await page.evaluate(() => window.__agentpackTerminal?.options.fontSize ?? 0)
  await page.getByRole("button", { name: "Larger" }).click()
  await expect(page.getByText("108%", { exact: true })).toBeVisible()
  expect(await page.evaluate(() => window.__agentpackTerminal?.options.fontSize ?? 0)).toBeGreaterThan(actual)
  await page.getByRole("button", { name: "Fit" }).click()

  await page.setViewportSize({ width: 1440, height: 1000 })
  await expect.poll(() => page.evaluate(() => [window.__agentpackTerminal?.cols, window.__agentpackTerminal?.rows])).toEqual([80, 24])
  // Zoom changes the font, never the grid, and the stage is never scaled with a CSS transform.
  expect(await gwStage(page).evaluate((el) => getComputedStyle(el).transform)).toBe("none")
  expect(await page.locator(".xterm").evaluate((el) => getComputedStyle(el).transform)).toBe("none")
  expect(controls.some((value) => typeof value === "string" && value.includes("resize"))).toBeFalsy()
  expect(requests.some((value) => value.path === "/api/sessions" && value.query.has("node"))).toBeFalsy()
})

test("sidebar stays left and selection follows arrow keys", async ({ page }) => {
  await page.setViewportSize(gwDesktopViewport)
  await mockAPI(page)
  await attachTerminal(page)
  await page.goto("/")
  const sidebar = page.getByRole("region", { name: "Sidebar" })
  const content = page.locator('[data-slot="page"]')
  expect(await sidebar.evaluate((el) => el.getBoundingClientRect().left)).toBeLessThan(await content.evaluate((el) => el.getBoundingClientRect().left))

  // Projects run A–Z, so another-project (local-two) is above my-project (local-one).
  await gwRow(page, "local:local-two").click()
  // Attaching the terminal takes focus, so the list is focused again before the arrow key.
  await expect(gwStage(page)).toHaveAttribute("aria-busy", "false")
  await gwRow(page, "local:local-two").focus()
  await page.keyboard.press("ArrowDown")
  await expect(page).toHaveURL(/\/sessions\/local\/local-one$/)
  await expect(gwStage(page)).toHaveAttribute("aria-busy", "false")
  await gwRow(page, "local:local-one").focus()
  await page.keyboard.press("ArrowUp")
  await expect(page).toHaveURL(/\/sessions\/local\/local-two$/)
})

test("context rename saves on the correct host and survives reload", async ({ page }) => {
  await page.setViewportSize(gwDesktopViewport)
  await mockAPI(page)
  await attachTerminal(page)
  let name = ""
  let renamedBody: unknown
  await page.route("**/api/nodes", (route) => route.fulfill({ json: [{ id: "peer-1", name: "Build server", online: true }] }))
  await page.route((url) => url.pathname === "/api/sessions", (route) =>
    route.fulfill({ json: [session, { ...session, id: "remote-one", node_id: "peer-1", name }] }),
  )
  await page.route((url) => url.pathname === "/api/sessions/remote-one" && url.searchParams.get("node") === "peer-1", (route) => {
    renamedBody = route.request().postDataJSON()
    name = gwString(renamedBody, "name")
    return route.fulfill({ json: { ...session, id: "remote-one", name } })
  })
  await page.goto("/")
  const row = gwRow(page, "peer-1:remote-one")
  await row.click()
  await row.click({ button: "right" })
  await page.getByRole("menuitem", { name: "Rename…" }).click()
  const rename = page.getByRole("textbox", { name: "Session name" })
  await rename.fill("Fix sidebar")
  await rename.press("Enter")
  await expect(rename).toBeHidden()
  await expect(row).toContainText("Fix sidebar")
  expect(renamedBody).toEqual({ name: "Fix sidebar" })

  await page.reload()
  await expect(row).toContainText("Fix sidebar")
})

test("row actions rename without attaching, preserve errors, cancel, and stop the chosen session", async ({ page }) => {
  const requests = await mockAPI(page)
  const attempts: unknown[] = []
  let rejectRename = () => {}
  const held = new Promise<void>((resolve) => { rejectRename = resolve })
  await page.route("**/api/sessions/local-two", async (route) => {
    if (route.request().method() !== "PATCH") return route.fallback()
    attempts.push(route.request().postDataJSON())
    if (attempts.length === 1) await held
    return route.fulfill({ status: 500, body: "Could not save the name" })
  })
  await page.goto("/")
  const row = gwRow(page, "local:local-two")
  await gwMore(page, "local:local-two").click()
  await page.getByRole("menuitem", { name: "Rename…" }).click()
  const rename = page.getByRole("textbox", { name: "Session name" })
  await rename.fill("Keep this draft")
  await rename.press("Enter")
  await expect(row).toContainText("Keep this draft")
  await expect(row.locator('[data-pending="true"]')).toBeVisible()
  rejectRename()
  const failure = page.locator('[data-slot="activity"]').filter({ hasText: "Could not save the name" })
  await expect(row).toContainText("Terminal · Codex")
  await expect(failure.getByRole("button", { name: "Copy trace" })).toBeEnabled()
  await failure.getByRole("button", { name: "Retry", exact: true }).click()
  await expect.poll(() => attempts).toEqual([{ name: "Keep this draft" }, { name: "Keep this draft" }])
  await expect(failure).toBeVisible()
  await row.press("F2")
  await rename.fill("Discard this draft")
  await rename.press("Escape")
  await expect(rename).toBeHidden()
  await expect(row).toContainText("Terminal · Codex")
  expect(attempts).toHaveLength(2)
  // Renaming never opens the terminal.
  await expect(page).toHaveURL(/\/sessions$/)

  await row.click({ button: "right" })
  await page.getByRole("menuitem", { name: "Stop agent…" }).click()
  await page.getByRole("alertdialog").getByRole("button", { name: "Stop agent" }).click()
  await expect.poll(() => requests.some((item) => item.path === "/api/sessions/local-two/stop")).toBeTruthy()
  expect(requests.some((item) => item.path === "/api/sessions/local-one/stop")).toBeFalsy()

  await row.focus()
  await page.keyboard.press("Shift+F10")
  await expect(page.getByRole("menuitem", { name: "Rename…" })).toBeFocused()
  await page.keyboard.press("Escape")
  await expect(page.getByRole("menu")).toBeHidden()
  await expect(row).toBeFocused()
})

test("legacy worker stays read-only and offers no control toggle", async ({ page }) => {
  await mockAPI(page)
  const received = await attachTerminal(page, { terminalState: { shared_input: false, responder: 0 } })
  await page.goto("/")
  await gwRow(page, "local:local-one").click()
  await expect(page.getByText("Start a new session to enable shared input.")).toBeVisible()
  await expect(page.getByRole("button", { name: /Take control|Release control/ })).toHaveCount(0)
  await page.locator(".xterm-screen").click()
  await page.keyboard.press("Control+C")
  expect(received.some(gwCtrlC)).toBeFalsy()
})

test("390px switches between the session list and terminal panes", async ({ page }) => {
  await mockAPI(page)
  await attachTerminal(page)
  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto("/")
  await expect(gwSessions(page)).toBeVisible()
  await gwRow(page, "local:local-one").click()
  await expect(page.locator(".xterm-screen")).toBeVisible()
  await page.getByRole("link", { name: "‹ Build", exact: true }).click()
  await expect(gwSessions(page)).toBeVisible()
  await expect(page.locator(".xterm-screen")).toBeHidden()
  await gwMore(page, "local:local-one").click()
  await page.getByRole("menuitem", { name: "Rename…" }).click()
  await expect(page.getByRole("textbox", { name: "Session name" })).toBeVisible()
  await page.keyboard.press("Escape")
  await expect(page.getByRole("textbox", { name: "Session name" })).toBeHidden()
  await gwRow(page, "local:local-one").click()
  await expect(page.locator(".xterm-screen")).toBeVisible()
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBeTruthy()
})

test("new session lists recent folders and routes start to the chosen machine", async ({ page }) => {
  await mockAPI(page)
  await page.route("**/api/nodes", (route) => route.fulfill({ json: [{ id: "peer-1", name: "Build server", online: true }] }))
  await page.route((url) => url.pathname === "/api/projects" && url.searchParams.get("node") === "peer-1", (route) =>
    route.fulfill({ json: [projectRow("/srv/app", [{ harness: "claude" }])] }),
  )
  await page.route((url) => url.pathname === "/api/sessions" && url.searchParams.get("node") === "peer-1", (route) => route.request().method() === "GET" ? route.fulfill({ json: [] }) : route.fallback())
  await page.goto("/sessions?new=1")
  const form = page.getByRole("form", { name: "New chat" })
  await form.getByRole("button", { name: /^Project:/ }).click()
  const picker = page.getByRole("dialog", { name: "Project" })
  await expect(picker.getByRole("button", { name: /previous/ })).toBeVisible()
  await expect(picker.getByRole("button", { name: /^app/ })).toBeVisible()
  await picker.getByRole("button", { name: /previous/ }).click()
  await expect(form.getByRole("button", { name: "Machine: Gateway machine" })).toBeVisible()
  await form.getByRole("button", { name: /^Project:/ }).click()
  await page.getByRole("dialog", { name: "Project" }).getByRole("button", { name: /^app/ }).click()
  await expect(form.getByRole("button", { name: "Machine: Build server" })).toBeVisible()
  await form.getByLabel("First message").fill("hello")
  const posted = page.waitForRequest((request) => request.method() === "POST" && new URL(request.url()).searchParams.get("node") === "peer-1")
  await form.getByRole("button", { name: "Start", exact: true }).click()
  expect((await posted).postDataJSON()).toMatchObject({ directory: "/srv/app" })
  await expect(page).toHaveURL(/\/sessions\/peer-1\/created/)
})

test("shared input works without ownership and detaching never stops the agent", async ({ page }) => {
  const requests = await mockAPI(page)
  const received = await attachTerminal(page)
  await page.goto("/")
  await gwRow(page, "local:local-one").click()
  await expect(gwStage(page)).toHaveAttribute("aria-busy", "false")
  await page.locator(".xterm-screen").click()
  await page.keyboard.press("Control+C")
  await expect.poll(() => received.some(gwCtrlC)).toBeTruthy()
  await expect(page.getByRole("button", { name: /Take control|Release control/ })).toHaveCount(0)
  await gwDetach(page, "local:local-one")
  expect(requests.some((value) => value.path.endsWith("/stop"))).toBeFalsy()
})

test("replay blocks input and query replies until rendered, then only the responder answers", async ({ page }) => {
  const received = await attachTerminal(page, { terminalState: { responder: 7 }, holdReplay: true, initialQuery: "\x1b[6n" })
  await mockAPI(page)
  await page.goto("/")
  await gwRow(page, "local:local-one").click()
  await expect(gwStage(page)).toHaveAttribute("aria-busy", "true")
  await page.locator(".xterm-screen").click()
  await page.keyboard.press("Control+C")
  await page.waitForTimeout(50)
  expect(received).toHaveLength(0)

  gwSocket(received.sockets, 0).send(JSON.stringify({ type: "replay_complete" }))
  await expect(gwStage(page)).toHaveAttribute("aria-busy", "false")
  // Responder 7 is not this viewer, so the query gets no reply and input is shared.
  gwSocket(received.sockets, 0).send(Buffer.from("\x1b[6n"))
  await page.locator(".xterm-screen").click()
  await page.keyboard.press("Control+C")
  await expect.poll(() => received.some(gwCtrlC)).toBeTruthy()
  expect(received.some((value) => gwText(value).includes("\x1b[2;1R"))).toBeFalsy()
  await page.locator(".xterm-helper-textarea").evaluate((el) => {
    const clipboard = new DataTransfer()
    clipboard.setData("text/plain", "paste")
    el.dispatchEvent(new ClipboardEvent("paste", { clipboardData: clipboard, bubbles: true }))
  })
  await expect.poll(() => received.some((value) => gwText(value).includes("paste"))).toBeTruthy()

  gwSocket(received.sockets, 0).send(JSON.stringify({ type: "state", state: { ...session.state, shared_input: true, responder: 42 } }))
  gwSocket(received.sockets, 0).send(Buffer.from("\x1b[6n"))
  await expect.poll(() => received.some((value) => gwText(value).includes("\x1b[2;1R"))).toBeTruthy()
})

test("clicking the selected row preserves its terminal and reconnect reuses the pooled element", async ({ page }) => {
  await page.setViewportSize(gwDesktopViewport)
  await mockAPI(page)
  const sockets: WebSocketRoute[] = []
  await page.routeWebSocket(gwTerminalSocket, (ws) => {
    sockets.push(ws)
    ws.send(JSON.stringify({ type: "attached", attachment: 42, state: { ...session.state, shared_input: true, responder: 42 } }))
    ws.send(JSON.stringify({ type: "replay_complete" }))
  })
  await page.goto("/")
  const row = gwRow(page, "local:local-one")
  await row.click()
  await expect(gwStage(page)).toHaveAttribute("aria-busy", "false")
  await page.getByRole("button", { name: "1:1" }).click()
  const terminal = await page.locator(".xterm").elementHandle()
  if (!terminal) throw new Error("terminal is not mounted")
  const scale = await page.getByText(/^\d+%$/).textContent()
  await row.click()
  await expect.poll(() => sockets.length).toBe(1)
  expect(await page.evaluate((el) => el === document.querySelector(".xterm"), terminal)).toBeTruthy()
  await expect(page.getByText(/^\d+%$/)).toHaveText(scale ?? "")

  await gwMore(page, "local:local-one").click()
  await expect(page.getByRole("menuitem", { name: "Rename…" })).toBeVisible()
  await expect(page.getByRole("menuitem", { name: /Take control|Release control/ })).toHaveCount(0)
  await page.keyboard.press("Escape")

  // Another row opens its own terminal; the first one stays pooled.
  await expect(page.getByRole("menuitem", { name: "Rename…" })).toBeHidden()
  await gwMore(page, "local:local-two").click()
  await page.getByRole("menuitem", { name: "Reconnect" }).click()
  await expect.poll(() => sockets.length).toBe(2)
  await expect(page).toHaveURL(/\/sessions\/local\/local-two$/)

  // Reconnect on the open row must open a new connection and keep its terminal element.
  // The previous menu is still closing for its exit animation; wait for it, or two Reconnect items match.
  await expect(page.getByRole("menu")).toBeHidden()
  await gwMore(page, "local:local-one").click()
  await page.getByRole("menuitem", { name: "Reconnect" }).click()
  await expect.poll(() => sockets.length).toBe(3)
  expect(await page.evaluate((el) => el === document.querySelector(".xterm"), terminal)).toBeTruthy()
})

test("backend strings are text and API failures stay visible", async ({ page }) => {
  await mockAPI(page)
  const directory = "/work/<img src=x onerror=alert(1)>"
  await page.route("**/api/sessions", (route) => route.fulfill({ json: [{ ...session, directory }] }))
  await page.route("**/api/projects", (route) => route.fulfill({ json: [projectRow(directory)] }))
  await page.route("**/api/packages", (route) => route.request().method() === "POST" ? route.fulfill({ status: 500, json: { error: "Project is not available" } }) : route.fallback())
  await page.goto("/")
  await expect(gwSessions(page)).toContainText("<img src=x onerror=alert(1)>")
  await expect(page.locator("img")).toHaveCount(0)
  await gwMore(page, "local:local-one").click()
  await page.getByRole("menuitem", { name: "Project settings…" }).click()
  await page.getByLabel("Add a package or MCP server").fill("github.com/acme/skill")
  await page.getByRole("button", { name: /Install .*skill/ }).click()
  const failure = page.locator('[data-slot="activity"]').filter({ hasText: "Project is not available" })
  await expect(failure).toBeVisible()
  await expect(failure.getByRole("button", { name: "Retry", exact: true })).toBeEnabled()
  await expect(failure.getByRole("button", { name: "Copy trace" })).toBeEnabled()
})

test("replicated peer sessions use one list and terminal links retain the node", async ({ page }) => {
  await mockAPI(page)
  await page.route("**/api/nodes", (route) => route.fulfill({ json: [{ id: "n-main", name: "Build server", online: true }] }))
  let listRequests = 0
  await page.route((url) => url.pathname === "/api/sessions", (route) => {
    listRequests++
    expect(new URL(route.request().url()).searchParams.has("node")).toBe(false)
    return route.fulfill({ json: [session, { ...session, id: "remote-one", node_id: "n-main", directory: "/srv/project" }] })
  })
  const urls: string[] = []
  await page.routeWebSocket(/\/api\/sessions\/[^/]+\/terminal/, (ws) => {
    urls.push(ws.url())
    ws.send(JSON.stringify({ type: "attached", attachment: 42, state: { ...session.state, shared_input: true, responder: 42 } }))
    ws.send(JSON.stringify({ type: "replay_complete" }))
  })
  await page.goto("/")
  await expect(gwRow(page, "local:local-one")).toBeVisible()
  const remote = gwRow(page, "n-main:remote-one")
  await expect(remote).toBeVisible()
  await expect(gwSessions(page)).toContainText("Build server")
  expect(listRequests).toBe(1)
  await remote.click()
  await expect.poll(() => urls.length).toBe(1)
  expect(new URL(urls[0] ?? "").searchParams.get("node")).toBe("n-main")
})

test("restarting keeps the same operation ID after ambiguous failures", async ({ page }) => {
  await mockAPI(page)
  const ids: string[] = []
  await page.route("**/api/sessions/*/restart", (route) => {
    ids.push(gwString(route.request().postDataJSON(), "operation_id"))
    if (ids.length === 1) return route.abort("failed")
    if (ids.length === 2) return route.fulfill({ status: 502, json: { error: "Worker response unavailable" } })
    if (ids.length === 4) return route.fulfill({ status: 409, json: { error: "Restart rejected" } })
    return route.fulfill({ json: { restarted: true } })
  })
  await page.goto("/")
  const restart = async () => {
    await gwMore(page, "local:local-one").click()
    await page.getByRole("menuitem", { name: "Restart…" }).click()
    await page.getByRole("alertdialog").getByRole("button", { name: "Restart agent" }).click()
  }
  await restart()
  await expect(page.getByText(/Couldn't restart Terminal · Claude on Gateway machine: (Failed to fetch|Load failed)/)).toBeVisible()
  await restart()
  await expect(page.getByText("Couldn't restart Terminal · Claude on Gateway machine: Worker response unavailable")).toBeVisible()
  await page.locator('[data-slot="activity"]').filter({ hasText: "Worker response unavailable" }).getByRole("button", { name: "Retry" }).click()
  await expect.poll(() => ids.length).toBe(3)
  expect(ids[1]).toBe(ids[0])
  expect(ids[2]).toBe(ids[0])
  await restart()
  await expect(page.getByText("Couldn't restart Terminal · Claude on Gateway machine: Restart rejected")).toBeVisible()
  expect(ids[3]).not.toBe(ids[2])
  await page.locator('[data-slot="activity"]').filter({ hasText: "Restart rejected" }).getByRole("button", { name: "Retry" }).click()
  await expect.poll(() => ids.length).toBe(5)
  expect(ids[4]).not.toBe(ids[3])
})

test("gateway settings stay separate from selected remote sessions", async ({ page }) => {
  await mockAPI(page)
  await attachTerminal(page)
  await page.route("**/api/nodes", (route) => route.fulfill({ json: [{ id: "peer-1", name: "Build server", online: true }] }))
  await page.route((url) => url.pathname === "/api/sessions", (route) =>
    route.fulfill({ json: [{ ...session, id: "remote-one", node_id: "peer-1" }] }),
  )
  const settingsQueries: string[] = []
  await page.route((url) => url.pathname === "/api/settings", (route) => {
    settingsQueries.push(new URL(route.request().url()).search)
    return route.fulfill({ json: { running: true, platform: "linux", sharing_enabled: true, allowed_peers: ["tag:server"] } })
  })
  await page.goto("/")
  await gwRow(page, "peer-1:remote-one").click()
  await gwSystemLink(page).click()
  await page.getByRole("navigation", { name: "System" }).getByRole("link", { name: "settings" }).click()
  await expect(page.getByText(/tag:server/)).toBeVisible()
  expect(settingsQueries).toEqual([""])
})

test("a restarted process that exits immediately still replays its final output", async ({ page }) => {
  await page.clock.install()
  await page.setViewportSize(gwDesktopViewport)
  await mockAPI(page)
  let phase: "running" | "restarting" | "stopped" = "running"
  const sockets: WebSocketRoute[] = []
  const stopped = { ...session.state, running: false, restarting: false, exit_code: 1 }
  await page.route("**/api/sessions", (route) => {
    const state = phase === "restarting" ? { ...session.state, running: false, restarting: true } : phase === "stopped" ? stopped : session.state
    if (phase === "restarting") phase = "stopped"
    return route.fulfill({ json: [{ ...session, state }] })
  })
  await page.routeWebSocket(gwTerminalSocket, (ws) => {
    sockets.push(ws)
    const current = { ...(sockets.length === 1 ? session.state : stopped), shared_input: true, responder: 42 }
    ws.send(JSON.stringify({ type: "attached", attachment: 42, state: current }))
    if (sockets.length === 2) {
      ws.send(Buffer.from("REPLACEMENT FAILED: invalid configuration\r\n"))
      ws.send(JSON.stringify({ type: "replay_complete" }))
      ws.send(JSON.stringify({ type: "ended", state: stopped }))
    }
  })
  await page.goto("/")
  await gwRow(page, "local:local-one").click()
  await expect.poll(() => sockets.length).toBe(1)
  phase = "restarting"
  gwSocket(sockets, 0).send(JSON.stringify({ type: "ended", state: { ...session.state, running: false, restarting: true } }))
  gwSocket(sockets, 0).close()
  await expect.poll(() => sockets.length).toBe(2)
  await expect.poll(() => gwBuffer(page)).toContain("REPLACEMENT FAILED: invalid configuration")
  await gwRefresh(page)
  await expect(gwRow(page, "local:local-one")).toContainText(/exited|stopped/i)
  await expect(page.getByRole("button", { name: /Take control|Release control/ })).toHaveCount(0)
})

test("sessions layout renders at desktop, tablet and phone sizes in both themes", async ({ page }, testInfo) => {
  await mockAPI(page)
  await attachTerminal(page)
  await page.goto("/")
  await gwRow(page, "local:local-one").click()
  for (const [width, height, theme] of [
    [1440, 1000, "light"],
    [1440, 1000, "dark"],
    [1024, 768, "light"],
    [1024, 768, "dark"],
    [390, 844, "light"],
    [390, 844, "dark"],
  ] as const) {
    await page.emulateMedia({ colorScheme: theme })
    await page.setViewportSize({ width, height })
    await page.waitForTimeout(100)
    await page.screenshot({ path: `test-results/sessions-${width}-${theme}-${testInfo.project.name}.png` })
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBeTruthy()
  }
})

test("reconnect preserves and dims the last frame until replay is rendered", async ({ page }) => {
  await page.clock.install()
  await page.setViewportSize(gwDesktopViewport)
  await mockAPI(page)
  const sockets: WebSocketRoute[] = []
  // The stage is aria-busy (and dimmed) until replay completes; the last frame stays up until the replayed bytes arrive.
  await page.routeWebSocket(gwTerminalSocket, (ws) => {
    sockets.push(ws)
    ws.send(JSON.stringify({ type: "attached", attachment: 40 + sockets.length, state: { ...session.state, shared_input: true, responder: 40 + sockets.length } }))
    if (sockets.length === 1) {
      ws.send(Buffer.from("LAST FRAME\r\n"))
      ws.send(JSON.stringify({ type: "replay_complete" }))
    }
  })
  await page.goto("/")
  await gwRow(page, "local:local-one").click()
  await expect.poll(() => gwBuffer(page)).toContain("LAST FRAME")
  await expect(gwStage(page)).toHaveAttribute("aria-busy", "false")

  gwSocket(sockets, 0).close()
  await expect.poll(() => sockets.length).toBe(2)
  await expect(gwStage(page)).toHaveAttribute("aria-busy", "true")
  await expect.poll(() => gwBuffer(page)).toContain("LAST FRAME")
  await gwRefresh(page)
  await expect(gwStage(page)).toHaveAttribute("aria-busy", "true")

  gwSocket(sockets, 1).send(Buffer.from("REPLAYED FRAME\r\n"))
  gwSocket(sockets, 1).send(Buffer.from("SECOND FRAME\r\n"))
  await expect.poll(() => gwBuffer(page)).toContain("SECOND FRAME")
  expect(await gwBuffer(page)).not.toContain("LAST FRAME")
  await expect(gwStage(page)).toHaveAttribute("aria-busy", "true")
  gwSocket(sockets, 1).send(JSON.stringify({ type: "replay_complete" }))
  await expect(gwStage(page)).toHaveAttribute("aria-busy", "false")
})

test("the terminal opens with the theme chosen in Settings", async ({ page }) => {
  await page.setViewportSize(gwDesktopViewport)
  await mockAPI(page)
  await attachTerminal(page)
  await page.goto("/")
  await gwRow(page, "local:local-one").click()
  await expect(page.locator(".xterm-screen")).toBeVisible()

  await gwSystemLink(page).click()
  await page.getByRole("navigation", { name: "System" }).getByRole("link", { name: "settings" }).click()
  await page.getByRole("button", { name: /^Theme:/ }).click()
  await page.getByRole("menuitemradio", { name: "Light", exact: true }).click()
  await page.getByRole("link", { name: "Build", exact: true }).click()
  await gwRow(page, "local:local-one").click()
  await expect.poll(() => page.evaluate(() => window.__agentpackTerminal?.options.theme?.background)).toBe("#ffffff")
})

test("sessions do not claim empty until their requests finish", async ({ page }) => {
  await mockAPI(page)
  let releaseSessions: () => void = () => {}
  const sessionsReady = new Promise<void>((resolve) => {
    releaseSessions = resolve
  })
  await page.route((url) => url.pathname === "/api/sessions", async (route) => {
    await sessionsReady
    await route.fulfill({ json: [session] })
  })
  await page.goto("/")
  await expect(gwSessions(page)).toBeVisible()
  await expect(gwSessions(page)).not.toContainText("No chats yet.")
  releaseSessions()
  await expect(gwRow(page, "local:local-one")).toBeVisible()
})

test("terminal renders a large replay promptly and accepts live output afterwards @timing", async ({ page }) => {
  await mockAPI(page)
  let socket: WebSocketRoute | undefined
  const replay = Buffer.from("history line\r\n".repeat(75000) + "\x1b[2J\x1b[HREPLAY READY\r\n")
  await page.routeWebSocket(gwTerminalSocket, (ws) => {
    socket = ws
    ws.send(JSON.stringify({ type: "attached", attachment: 42, state: { ...session.state, shared_input: true, responder: 42 } }))
    for (let offset = 0; offset < replay.length; offset += 32768) ws.send(replay.subarray(offset, offset + 32768))
    ws.send(JSON.stringify({ type: "replay_complete" }))
  })
  await page.goto("/")
  const clickedAt = await page.evaluate(() => performance.now())
  await gwRow(page, "local:local-one").click()
  await expect(gwStage(page)).toHaveAttribute("aria-busy", "false")
  await expect.poll(() => gwBuffer(page)).toContain("REPLAY READY")
  const timing = await page.evaluate(() => {
    const mark = (name: string) => performance.getEntriesByName(`agentpack:terminal:${name}`).at(-1)?.startTime ?? Number.NaN
    return { firstFrame: mark("firstframe"), replayComplete: mark("replay_complete") }
  })
  expect(timing.firstFrame - clickedAt).toBeLessThan(1500)
  expect(timing.replayComplete - clickedAt).toBeLessThan(5000)
  socket?.send(Buffer.from("LIVE AFTER REPLAY\r\n"))
  await expect.poll(() => gwBuffer(page)).toContain("LIVE AFTER REPLAY")
})

test("failed session reads stay distinct from an empty session list", async ({ page }) => {
  await page.clock.install()
  await mockAPI(page)
  await page.route((url) => url.pathname === "/api/sessions", (route) => route.fulfill({ status: 502, body: "Session service unavailable" }))
  await page.goto("/sessions")
  await expect(gwSessions(page)).toBeVisible()
  // Drive the retry backoff while the chat list is mounted.
  await page.clock.runFor(3_100)
  await expect(gwSessions(page).getByRole("alert")).toContainText("Couldn't load sessions from Gateway machine: Session service unavailable")
  await expect(gwSessions(page)).not.toContainText("No chats yet.")
})
test("New Session blocks Chat when the peer lacks ACP endpoints and keeps Terminal available", async ({ page }) => {
  await mockAPI(page)
  await page.route("**/api/agent-sessions**", (route) => route.fulfill({ status: 404, body: "404 page not found" }))
  await page.goto("/sessions?new=1")
  await expect(page.getByText("Update Agentpack on Gateway machine before starting Chat. Terminal remains available.")).toBeVisible()
  await page.getByLabel("First message").fill("hello")
  await expect(page.getByRole("button", { name: "Start", exact: true })).toBeDisabled()
  await page.getByRole("button", { name: /^Agent:/ }).click()
  await page.getByRole("button", { name: "Open in a terminal instead", exact: true }).click()
  await expect(page.getByRole("button", { name: "Open terminal", exact: true })).toBeEnabled()
})

test("New Session opens a chat that needs sign-in without blocking the start", async ({ page }) => {
  await mockAPI(page)
  const methods = [{ id: "chatgpt", label: "ChatGPT account" }]
  await page.route("**/api/agents", (route) => route.fulfill({ json: { agents: [{ harness: "codex", installed: true, signed_in: false, methods }] } }))
  await page.route("**/api/agent-sessions**", (route) => route.fulfill({ status: 500, body: "acp session/list: Authentication required" }))
  let id = ""
  const stopped = () => ({ ...session, id, harness: "codex", transport: "acp", ended_at: session.started_at, state: { ...session.state, running: false, exit_code: 1 } })
  await page.route("**/api/sessions", (route) => {
    if (route.request().method() === "POST") {
      id = route.request().postDataJSON().id
      return route.fulfill({ json: stopped() })
    }
    return id ? route.fulfill({ json: [stopped()] }) : route.fallback()
  })
  await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({
    body: JSON.stringify({ seq: 1, ts: 1, kind: "notice", payload: { severity: "error", code: "auth_required", harness: "codex", methods } }) + "\n",
    contentType: "application/x-ndjson",
  }))
  await page.goto("/sessions?new=1")
  await page.getByLabel("First message").fill("hello")
  await page.getByRole("button", { name: "Start", exact: true }).click()
  const card = page.getByRole("group", { name: "Sign in to Codex" })
  await expect(card).toContainText("Codex isn't signed in on Gateway machine.")
  await expect(card.getByRole("button", { name: "Sign in with ChatGPT account" })).toBeEnabled()
})

test("New Session explains the Node requirement for ACP chat", async ({ page }) => {
  await mockAPI(page)
  await page.route("**/api/agent-sessions**", (route) =>
    route.fulfill({ status: 500, body: "Node.js is required for ACP chat (claude-agent-acp@0.100.0); install Node" }),
  )
  await page.goto("/sessions?new=1")
  await expect(page.getByText("Install Node.js on Gateway machine to use Chat, or choose Terminal.")).toBeVisible()
  await page.getByLabel("First message").fill("hello")
  await expect(page.getByRole("button", { name: "Start", exact: true })).toBeDisabled()
})

test("⌘⌫ reviews stopping the focused session before closing it", async ({ page }) => {
  const requests = await mockAPI(page)
  const bodies: unknown[] = []
  await page.route("**/api/sessions/local-two", (route) => {
    if (route.request().method() !== "PATCH") return route.fallback()
    bodies.push(route.request().postDataJSON())
    return route.fulfill({ json: { closed: true } })
  })
  // The row was stale and the agent had already stopped: closing still goes through.
  await page.route("**/api/sessions/local-two/stop", (route) => route.fulfill({ status: 400, body: "session is not running" }))
  await page.goto("/")
  await gwRow(page, "local:local-two").focus()
  await page.keyboard.press("ControlOrMeta+Backspace")
  // The row looks running, so closing names the agent it stops first (SES-03).
  await expect(page.getByRole("alertdialog")).toContainText("on Gateway machine")
  expect(bodies).toEqual([])
  await page.getByRole("button", { name: "Stop and Close" }).click()
  await expect.poll(() => bodies).toEqual([{ closed: true }])
})
