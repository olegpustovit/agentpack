import { expect, test } from "@playwright/test"
import { mockAPI, session } from "./helpers"

test("the find shortcut focuses the Build search and Escape closes it", async ({ page }) => {
  await mockAPI(page)
  await page.goto("/sessions")
  await expect(page.getByRole("button", { name: "Find", exact: true })).toBeVisible()
  const search = page.getByRole("textbox", { name: "Find a chat" })
  await page.keyboard.press("ControlOrMeta+f")
  await expect(search).toBeFocused()
  await search.fill("no-such-session")
  await expect(page.getByText("No open chat matches.")).toBeVisible()
  await search.press("Escape")
  await expect(search).toBeHidden()
  await expect(page.getByRole("navigation", { name: "Chats" }).getByRole("link")).toHaveCount(2)
})

test("touch Find is reachable in the Build header", async ({ browser, baseURL }) => {
  const page = await browser.newPage({ baseURL, viewport: { width: 390, height: 844 }, hasTouch: true })
  try {
    await mockAPI(page)
    await page.goto("/sessions")
    const find = page.getByRole("button", { name: "Find", exact: true })
    await expect(find).toBeInViewport()
    await find.tap()
    await expect(page.getByRole("textbox", { name: "Find a chat" })).toBeVisible()
    await expect(page.getByRole("link", { name: "New", exact: true })).toBeInViewport()
  } finally {
    await page.close()
  }
})

test("inline rename saves on Enter, cancels on Esc, and starts from F2", async ({ page }) => {
  await mockAPI(page)
  let name = ""
  await page.route((url) => url.pathname === "/api/sessions/local-one", (route) => {
    if (route.request().method() !== "PATCH") return route.fallback()
    name = route.request().postDataJSON().name
    // Never answered: the mocked list would not carry the new name, so its refetch would undo the row.
  })
  await page.goto("/sessions")
  const row = page.locator('[data-row-key="local:local-one"]')
  await expect(row).toBeVisible()
  await expect(page.getByRole("textbox", { name: "First message" })).toBeFocused()
  await row.focus()
  await page.keyboard.press("F2")
  const field = page.getByRole("textbox", { name: "Session name" })
  await expect(field).toBeFocused()
  await field.fill("Keep draft")
  await field.press("Escape")
  await expect(field).toBeHidden()
  await expect(row).not.toContainText("Keep draft")

  await row.focus()
  await page.keyboard.press("F2")
  await expect(field).toBeFocused()
  await field.fill("Ship sidebar")
  await field.press("Enter")
  await expect(field).toBeHidden()
  await expect(row).toContainText("Ship sidebar")
  await expect.poll(() => name).toBe("Ship sidebar")
})

const chat = { ...session, transport: "acp", conversation_state: "idle", state: { ...session.state, interactive: false } }
const byAgent = { kind: "peer", user: "o@example.com", agent: "codex" }
const metro = [
  { ...chat, title: "Metro redesign" },
  ...Array.from({ length: 10 }, (_, lane) => ({ ...chat, id: `lane-${lane}`, title: `Metro UI kit lane ${lane} brief`, parent_id: "local-one", started_by: byAgent, started_at: new Date(Date.UTC(2026, 11, 8, 6, lane)).toISOString() })),
]

async function list(page: import("@playwright/test").Page, rows: unknown[]) {
  await mockAPI(page)
  await page.route((url) => url.pathname === "/api/sessions", (route) => route.request().method() === "GET" ? route.fulfill({ json: rows }) : route.fallback())
}

test("a family opens behind its count word, seven at a time, and arrows open and close it", async ({ page }) => {
  await list(page, metro)
  await page.goto("/sessions")
  const rows = page.getByRole("navigation", { name: "Chats" }).locator("[data-row-key]")
  await expect(rows).toHaveCount(1)
  await page.getByRole("button", { name: "10 chats" }).click()
  await expect(rows).toHaveCount(8)
  // Newest start first; the root's own words are dropped.
  await expect(rows.nth(1)).toHaveAccessibleName("UI kit lane 9 brief Claude")
  await page.getByRole("button", { name: "Show 3 more" }).click()
  await expect(rows).toHaveCount(11)
  await page.getByRole("button", { name: "Show less" }).click()
  await expect(rows).toHaveCount(8)
  await page.getByRole("button", { name: "Show 3 more" }).click()
  await expect(rows).toHaveCount(11)
  await rows.first().focus()
  await page.keyboard.press("ArrowLeft")
  await expect(rows).toHaveCount(1)
  await page.keyboard.press("ArrowRight")
  await expect(rows).toHaveCount(8)
  await rows.nth(1).click()
  await expect(page.getByRole("link", { name: "from Metro redesign" })).toBeVisible()
})

test("an open family with working helpers lists only those until Show more", async ({ page }) => {
  await list(page, metro.map((row, index) => index === 2 || index === 9 ? { ...row, conversation_state: "working" } : row))
  await page.goto("/sessions")
  const rows = page.getByRole("navigation", { name: "Chats" }).locator("[data-row-key]")
  await page.getByRole("button", { name: "10 chats" }).click()
  await expect(rows).toHaveCount(3)
  await page.getByRole("button", { name: "Show 8 more" }).click()
  await expect(rows).toHaveCount(11)
  await page.getByRole("button", { name: "Show less" }).click()
  await expect(rows).toHaveCount(3)
})

test("Find opens the family around a hit, and Escape restores the list", async ({ page }) => {
  await list(page, metro)
  await page.goto("/sessions")
  const rows = page.getByRole("navigation", { name: "Chats" }).locator("[data-row-key]")
  await expect(rows).toHaveCount(1)
  await page.getByRole("button", { name: "Find", exact: true }).click()
  const find = page.getByRole("textbox", { name: "Find a chat" })
  await find.fill("metro lane 3")
  await expect(rows).toHaveCount(2)
  await expect(rows.nth(1)).toContainText("lane 3")
  await find.press("Escape")
  await expect(rows).toHaveCount(1)
})

test("family rows fit long titles and show working and attention states", async ({ page }) => {
  await list(page, [
    { ...chat, title: "Fleet redesign" },
    { ...chat, id: "working", title: "Galley Files, Notes and Approvals", parent_id: "local-one", started_by: byAgent, harness: "agy", conversation_state: "working" },
    { ...chat, id: "attention", title: "Galley Agent Console follow-up", parent_id: "working", started_by: byAgent, conversation_state: "needs_you" },
  ])
  const family = page.getByRole("group", { name: "Chats started from Fleet redesign" })
  const running = family.locator('[data-row-key="local:working"]')
  const attention = family.locator('[data-row-key="local:attention"]')
  for (const width of [1280, 360]) {
    await page.setViewportSize({ width, height: 844 })
    await page.goto("/sessions")
    await page.getByRole("button", { name: "2 chats" }).click()
    await expect(running).toHaveAccessibleName("Galley Files, Notes and Approvals Antigravity")
    await expect(running).toHaveAccessibleDescription("Working")
    const activity = running.getByRole("status")
    await expect(activity.locator(".progress-line")).toBeVisible()
    await expect(activity).toHaveText("Working")
    await expect(attention).toContainText(/needs you · .* · via Galley Files/)
    await expect(attention.getByRole("status")).toHaveCount(0)
    for (const row of [running, attention]) {
      await expect(row).toBeVisible()
      expect(await row.evaluate((link) => {
        const [title, metadata] = link.children
        if (!title || !metadata) return false
        const right = link.getBoundingClientRect().right - parseFloat(getComputedStyle(link).paddingRight)
        return title.getBoundingClientRect().right < metadata.getBoundingClientRect().left && metadata.getBoundingClientRect().right <= right
      })).toBe(true)
    }
  }
})

test("agent starts nest under their creator, others list open under From agents, and a folded project stays folded", async ({ page }) => {
  await list(page, [
    { ...chat, title: "Session list jumping" },
    { ...chat, id: "made", title: "Fix linked build privacy leaks", origin_id: "local-one", started_by: byAgent },
    { ...chat, id: "legacy", title: "Galley review fixes", started_by: byAgent },
  ])
  await page.goto("/sessions")
  const nav = page.getByRole("navigation", { name: "Chats" })
  const rows = nav.locator("[data-row-key]")
  await expect(nav.getByRole("button", { name: "1 chat" })).toBeVisible()
  // A chat an agent started without a listed creator (such as a Crew helper) shows without a click.
  const agents = nav.getByRole("button", { name: /From agents/ })
  await expect(agents).toHaveAttribute("aria-expanded", "true")
  await expect(rows.filter({ hasText: "Galley review fixes" })).toBeVisible()
  await agents.click()
  await expect(rows).toHaveCount(1)
  await nav.getByRole("button", { name: "my-project" }).click()
  await expect(rows.filter({ hasText: "Session list jumping" })).toHaveCount(0)
  await page.reload()
  await expect(nav.getByRole("button", { name: /my-project/ })).toHaveAttribute("aria-expanded", "false")
})
