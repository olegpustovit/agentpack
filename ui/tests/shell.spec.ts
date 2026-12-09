import { expect, test } from "@playwright/test"
import { mockAPI, openPalette, session } from "./helpers"

const identity = { node: { id: "n1", name: "host-a", os: "linux", version: "0" }, auth: "password", tailscale_user: "" }

test.beforeEach(async ({ page }) => {
  await page.route("**/api/config", (route) => route.fulfill({ json: { ui_build_id: "test-build" } }))
  await page.route("**/api/status", (route) =>
    route.fulfill({ json: { claimed: true, legacy: false, email: "owner@example.com", authenticated: true } }),
  )
  await page.route("**/api/identity", (route) => route.fulfill({ json: identity }))
  await page.route("**/api/nodes", (route) => route.fulfill({ json: [] }))
})

test("view digits follow the physical key, whatever the layout types", async ({ page, isMobile }) => {
  test.skip(isMobile, "desktop keyboard")
  await mockAPI(page)
  await page.goto("/sessions")
  await expect(page.getByRole("navigation", { name: "Views" })).toBeVisible()
  // AZERTY: the unshifted digit row types punctuation.
  await page.evaluate(() => window.dispatchEvent(new KeyboardEvent("keydown", { key: '"', code: "Digit3", metaKey: true, bubbles: true })))
  await expect(page).toHaveURL("/system#usage")
  await expect(page.getByRole("navigation", { name: "System" }).getByRole("link", { name: "Usage" })).toHaveAttribute("aria-current", "page")
  // Safari keeps ⌘1–9 for itself, so ⌥⌘ switches too.
  await page.keyboard.press("Meta+Alt+2")
  await expect(page).toHaveURL(/\/sessions/)
  // Plain keys outside a text field: G then a digit.
  await page.getByRole("main").focus()
  await page.keyboard.press("g")
  await page.keyboard.press("3")
  await expect(page).toHaveURL("/system#usage")
})

test("the tab title counts the sessions that need you", async ({ page, isMobile }) => {
  test.skip(isMobile, "same document title on desktop")
  const state = { interactive: true, running: true, restarting: false, rows: 30, columns: 100, exit_code: 0 }
  const chat = { id: "s1", directory: "/w/alpha", harness: "claude", mode: "default", transport: "acp", conversation_state: "needs_you", state }
  await page.route(/\/api\/sessions(\?.*)?$/, (route) => route.fulfill({ json: [chat, { ...chat, id: "s2", conversation_state: "idle" }] }))
  await page.goto("/system#settings")
  await expect(page).toHaveTitle("(1) Agentpack")
})

test("the 390 px Build footer keeps Crew and System reachable", async ({ page, isMobile }) => {
  test.skip(!isMobile, "phone footer")
  await mockAPI(page)
  await page.goto("/sessions")
  const footer = page.getByRole("navigation", { name: "Views" })
  for (const name of ["Crew", "System"]) {
    const link = footer.getByRole("link", { name, exact: true })
    await expect(link).toBeInViewport({ ratio: 1 })
    await link.tap({ trial: true })
  }
})

test("phone System marks its selected section", async ({ page, isMobile }) => {
  test.skip(!isMobile, "phone section navigation")
  await mockAPI(page)
  await page.goto("/system")
  const sections = page.getByRole("navigation", { name: "System" })
  await expect(sections.getByRole("link", { name: "Usage" })).toHaveAttribute("aria-current", "page")
  const machines = sections.getByRole("link", { name: "Machines" })
  await machines.tap()
  await expect(page).toHaveURL("/system#machines")
  await expect(machines).toHaveAttribute("aria-current", "page")
})

test("phone chat keeps its composer in view and Back returns to Build", async ({ page, isMobile }) => {
  test.skip(!isMobile, "phone chat")
  await mockAPI(page)
  await page.route("**/api/sessions", (route) => route.fulfill({ json: [{ ...session, title: "Alpha", transport: "acp" }] }))
  await page.goto("/sessions")
  await page.getByRole("link", { name: /^Alpha/ }).tap()
  await expect(page.getByRole("navigation", { name: "Views" })).toBeHidden()
  await expect(page.getByRole("button", { name: "Attach files" })).toBeInViewport()
  await page.getByRole("link", { name: "Back to Build" }).tap()
  await expect(page).toHaveURL("/sessions")
  await expect(page.getByRole("link", { name: /^Alpha/ })).toBeVisible()
})

test("the skip link and ⌘K palette are entry points and the palette opens from Settings", async ({ page, isMobile }) => {
  test.skip(isMobile, "desktop keyboard")
  await mockAPI(page)
  await page.addInitScript(() => Object.defineProperty(navigator, "platform", { value: "MacIntel" }))
  await page.goto("/system#settings")
  const skip = page.getByRole("link", { name: "Skip to content" })
  await expect(skip).toBeAttached()
  await page.keyboard.press("Tab")
  await expect(skip).toBeFocused()
  await page.keyboard.press("Enter")
  await expect(page.getByRole("main")).toBeFocused()
  await page.keyboard.press("Meta+k")
  await expect(page.getByRole("dialog", { name: "Command palette" })).toBeVisible()
})

test("the palette names the branch and requires confirmation before pushing it", async ({ page, isMobile }) => {
  test.skip(isMobile, "desktop command palette")
  await mockAPI(page)
  await page.route("**/api/sessions", (route) => route.fulfill({ json: [{
    ...session, transport: "acp", directory: "/ap/worktrees/0123456789abcdef/review",
  }] }))
  await page.route("**/api/sessions/local-one/git", (route) => route.fulfill({ json: {
    available: true, worktree: true, branch: "fix/login", ahead: 1,
  } }))
  let pushes = 0
  await page.route("**/api/sessions/local-one/git/pr", (route) => {
    pushes++
    return route.fulfill({ json: { created: true, url: "https://github.com/example/review/pull/12" } })
  })
  await page.goto("/sessions/local/local-one")
  await expect(page.getByRole("navigation", { name: "Chats" })).toBeVisible()
  await openPalette(page)
  const search = page.getByRole("combobox", { name: "Search sessions and commands" })
  await search.fill("Create pull request")
  await page.getByRole("option", { name: "Create pull request…" }).click()
  const confirm = page.getByRole("alertdialog")
  await expect(page.getByRole("dialog", { name: "Command palette" })).toBeHidden()
  await expect(confirm).toContainText("Pushes branch fix/login to origin")
  await expect(confirm.getByRole("button", { name: "Cancel" })).toBeFocused()
  expect(pushes).toBe(0)
  await confirm.getByRole("button", { name: "Create pull request" }).click()
  await expect(page.locator('[data-slot="activity"]')).toContainText("Pull request created")
  expect(pushes).toBe(1)
  await page.reload({ waitUntil: "domcontentloaded" })
  await page.getByRole("button", { name: "Chat actions" }).click()
  const link = page.getByRole("menuitem", { name: "Open pull request" })
  await expect(link).toHaveAttribute("href", "https://github.com/example/review/pull/12")
  await expect(link).toHaveAttribute("target", "_blank")
})
