import { expect, test } from "@playwright/test"
import { mockAPI, projectRow, session } from "./helpers"

const closedAt = new Date().toISOString()
const chat = {
  ...session, name: "Release review", transport: "acp", ended_at: closedAt,
  state: { ...session.state, running: false },
}

test("closing from the session menu can be undone", async ({ page }) => {
  await mockAPI(page)
  const changes: boolean[] = []
  let closed = false
  await page.route((url) => url.pathname === "/api/sessions", (route) =>
    route.fulfill({ json: [{ ...chat, closed_at: closed ? closedAt : undefined }] }),
  )
  await page.route("**/api/sessions/local-one", (route) => {
    if (route.request().method() !== "PATCH") return route.fallback()
    closed = route.request().postDataJSON().closed
    changes.push(closed)
    return route.fulfill({ json: {} })
  })
  await page.goto("/sessions")
  const row = page.getByRole("navigation", { name: "Chats" }).getByRole("link", { name: /Release review/ })
  await row.click({ button: "right" })
  await page.getByRole("menuitem", { name: /^Close(?: |$)/ }).click()
  await expect(row).toHaveCount(0)
  await page.getByRole("button", { name: "Undo" }).click()
  await expect(row).toBeVisible()
  expect(changes).toEqual([true, false])
})

test("Shift-click picks a range that one Close closes, and Escape drops it", async ({ page }) => {
  const requests = await mockAPI(page)
  const chats = ["One", "Two", "Three"].map((name, index) => ({ ...chat, id: `idle-${index}`, name: `Range ${name}`, started_at: new Date(Date.now() - index * 60_000).toISOString() }))
  await page.route((url) => url.pathname === "/api/sessions", (route) => route.fulfill({ json: chats }))
  await page.goto("/sessions")
  const list = page.getByRole("navigation", { name: "Chats" })
  await list.getByRole("link", { name: /Range One/ }).click()
  await list.getByRole("link", { name: /Range Three/ }).click({ modifiers: ["Shift"] })
  await expect(list.locator("[data-picked]")).toHaveCount(3)
  await list.getByRole("link", { name: /Range Three/ }).press("Escape")
  await expect(list.locator("[data-picked]")).toHaveCount(0)
  await list.getByRole("link", { name: /Range Two/ }).click({ modifiers: ["Shift"] })
  await list.getByRole("link", { name: /Range Two/ }).click({ button: "right" })
  await page.getByRole("menuitem", { name: /^Close(?: |$)/ }).click()
  await expect.poll(() => requests.filter((request) => request.method === "PATCH").map((request) => request.path).sort()).toEqual(["/api/sessions/idle-0", "/api/sessions/idle-1"])
})

test("closing a busy chat first names the agent that will stop", async ({ page }) => {
  const requests = await mockAPI(page)
  await page.route("**/api/sessions", (route) => route.fulfill({ json: [{ ...session, id: "busy", name: "Busy build", harness: "codex" }] }))
  await page.goto("/sessions")
  await page.getByRole("navigation", { name: "Chats" }).getByRole("link", { name: /Busy build/ }).click({ button: "right" })
  await page.getByRole("menuitem", { name: /^Close(?: |$)/ }).click()
  const dialog = page.getByRole("alertdialog")
  await expect(dialog).toContainText("Codex")
  expect(requests.filter((request) => request.path.startsWith("/api/sessions/") && request.method !== "GET")).toEqual([])
  await dialog.getByRole("button", { name: "Stop and Close" }).click()
  await expect.poll(() => requests.filter((request) => request.method !== "GET").map((request) => request.path)).toContain("/api/sessions/busy")
})

test("the close shortcut works from the stopped chat's composer", async ({ page }) => {
  const requests = await mockAPI(page)
  let closed = false
  const parent = { ...chat, id: "parent", name: "Parent chat" }
  await page.route("**/api/sessions", (route) => route.fulfill({ json: [parent, { ...chat, parent_id: parent.id, closed_at: closed ? closedAt : undefined }] }))
  await page.route("**/api/sessions/local-one", (route) => {
    if (route.request().method() === "PATCH") closed = route.request().postDataJSON().closed
    return route.fallback()
  })
  await page.goto("/sessions/local/local-one")
  const list = page.getByRole("navigation", { name: "Chats" })
  await list.getByRole("button", { name: /1 chat/ }).click()
  const row = list.getByRole("link", { name: /Release review/ })
  await expect(row).toBeVisible()
  const composer = page.getByRole("textbox", { name: "Message" })
  await composer.fill("draft")
  await composer.press("End")
  await composer.press("Backspace")
  await expect(composer).toHaveValue("draf")
  await composer.press("ControlOrMeta+Backspace")
  await expect.poll(() => requests.find((request) => request.method === "PATCH")?.body).toEqual({ closed: true })
  await expect(row).toHaveCount(0)
})

test("the close shortcut can stop a chat that is still starting", async ({ page }) => {
  const requests = await mockAPI(page)
  await page.route("**/api/sessions", (route) => route.fulfill({ json: [{ ...chat, id: "starting", ended_at: undefined, conversation_state: "starting" }] }))
  await page.goto("/sessions/local/starting")
  const row = page.getByRole("navigation", { name: "Chats" }).getByRole("link", { name: /Release review/ })
  await row.press("ControlOrMeta+Delete")
  await page.getByRole("alertdialog").getByRole("button", { name: "Stop and Close" }).click()
  await expect.poll(() => requests.find((request) => request.method === "PATCH")?.body).toEqual({ closed: true })
})

test("a closed chat is readable when opened by URL", async ({ page }) => {
  await mockAPI(page)
  await page.route("**/api/sessions", (route) => route.fulfill({ json: [{ ...chat, closed_at: closedAt }] }))
  await page.goto("/sessions/local/local-one")
  await expect(page.getByRole("button", { name: "Closed · reopen" })).toBeVisible()
})

test("Find reaches closed chats, and a closed one reopens from its header", async ({ page }) => {
  const requests = await mockAPI(page)
  const closed = { ...chat, closed_at: closedAt }
  await page.route((url) => url.pathname === "/api/sessions", (route) =>
    route.fulfill({ json: new URL(route.request().url()).searchParams.has("history") ? { sessions: [closed], next: "" } : [closed] }),
  )
  await page.goto("/sessions")
  const list = page.getByRole("navigation", { name: "Chats" })
  await expect(list.getByText("No chats yet.")).toBeVisible()
  // The empty pane is New chat, which takes focus once; Find opens after it.
  await expect(page.getByRole("textbox", { name: "First message" })).toBeFocused()
  await page.getByRole("button", { name: "Find", exact: true }).click()
  await page.getByRole("textbox", { name: "Find a chat" }).fill("release my-pro")
  await list.getByRole("link", { name: /Release review/ }).click()
  await page.getByRole("button", { name: "Closed · reopen" }).click()
  await expect.poll(() => requests.find((request) => request.method === "PATCH")?.body).toEqual({ closed: false })
})

test("Install package opens the selected project's focused search", async ({ page }) => {
  await mockAPI(page)
  await page.route("**/api/projects", (route) => route.fulfill({ json: [projectRow(session.directory)] }))
  await page.goto("/sessions")
  await page.locator('[data-row-key="local:local-one"]').click({ button: "right" })
  await page.getByRole("menuitem", { name: "Install package…" }).click()
  await expect(page).toHaveURL(/\/sessions\/project\/local\/[^?]+\?install=/)
  await expect(page.getByRole("searchbox", { name: "Add a package or MCP server" })).toBeFocused()
})
