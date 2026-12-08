import { expect, test, type Locator, type Page } from "@playwright/test"
import { attachTerminal, mockAPI } from "./helpers"

function trackPageErrors(page: Page) {
  const errors: string[] = []
  page.on("pageerror", (error) => errors.push(error.message))
  return errors
}

// Settings reads shared sign-in metadata as an array.
async function openFleet(page: Page) {
  await mockAPI(page, { fleet: true })
  await page.route("**/api/agents/shared", (route) => route.fulfill({ json: { agents: [] } }))
}

// No error boundary, no not-found page and no uncaught exception.
async function expectNoCrash(page: Page, errors: string[]) {
  await expect(page.getByRole("alert")).toHaveCount(0)
  await expect(page.getByRole("heading", { name: /^No page at / })).toHaveCount(0)
  expect(errors).toEqual([])
}

const sessionsNav = (page: Page) => page.getByRole("navigation", { name: "Chats" })
const usageEmpty = (page: Page) => page.getByRole("heading", { name: "Usage", level: 1 })
const topologyHeading = (page: Page) => page.getByRole("heading", { level: 1, name: "Machines" })
const systemNav = (page: Page) => page.getByRole("navigation", { name: "System" })

// `settles` is the URL the route ends on when it redirects.
const deepLinks: { path: string; settles?: string; rendered: (page: Page) => Locator }[] = [
  { path: "/sessions/local/local-alpha-claude", rendered: (page) => page.getByRole("button", { name: "Larger" }) },
  { path: "/machines/topology", settles: "/system#machines", rendered: topologyHeading },
  { path: "/settings/sharing", settles: "/system#sharing", rendered: (page) => page.getByRole("switch", { name: "Tailscale sharing" }) },
  { path: "/system", rendered: usageEmpty },
  { path: "/machines", settles: "/system#machines", rendered: topologyHeading },
  { path: "/settings", settles: "/system#settings", rendered: systemNav },
]

for (const { path, settles = path, rendered } of deepLinks) {
  test(`deep link survives reload: ${path}`, async ({ page }) => {
    const errors = trackPageErrors(page)
    await openFleet(page)
    await attachTerminal(page)
    await page.goto(path)
    await expect(page).toHaveURL(settles)
    await expect(rendered(page)).toBeVisible()
    await page.reload()
    await expect(page).toHaveURL(settles)
    await expect(rendered(page)).toBeVisible()
    await expectNoCrash(page, errors)
  })
}

test("on phones browser Back returns from a machine to the Machines section", async ({ page }) => {
  const errors = trackPageErrors(page)
  await page.setViewportSize({ width: 390, height: 844 })
  await openFleet(page)
  await page.goto("/system#machines")
  await page.getByRole("link", { name: /Gateway machine/ }).click()
  await expect(page).toHaveURL("/machines/local")
  await page.goBack()
  await expect(page).toHaveURL("/system#machines")
  await expect(systemNav(page)).toBeVisible()
  await expectNoCrash(page, errors)
})

test("back and forward step through the views, with each view's URL", async ({ page }) => {
  const errors = trackPageErrors(page)
  await openFleet(page)
  await page.goto("/sessions")
  await expect(sessionsNav(page)).toBeVisible()

  // Browser history restores each System section.
  const sidebar = (name: string) => systemNav(page).getByRole("link", { name: new RegExp("^" + name + "$", "i") })
  const trail = [
    { open: undefined, url: "/sessions", rendered: sessionsNav },
    { open: () => page.getByRole("navigation", { name: "Views" }).getByRole("link", { name: "System" }), url: "/system#usage", rendered: usageEmpty },
    { open: () => sidebar("Machines"), url: "/system#machines", rendered: topologyHeading },
    { open: () => sidebar("Settings"), url: "/system#settings", rendered: systemNav },
  ]

  for (const view of trail.slice(1)) {
    await view.open?.().click()
    await expect(page).toHaveURL(view.url)
    await expect(view.rendered(page)).toBeVisible()
  }
  for (const view of trail.slice(0, -1).reverse()) {
    await page.goBack()
    await expect(page).toHaveURL(view.url)
    await expect(view.rendered(page)).toBeVisible()
  }
  for (const view of trail.slice(1)) {
    await page.goForward()
    await expect(page).toHaveURL(view.url)
    await expect(view.rendered(page)).toBeVisible()
  }
  await expectNoCrash(page, errors)
})

test("the old Limits URL opens Usage", async ({ page }) => {
  const errors = trackPageErrors(page)
  await openFleet(page)
  await page.goto("/usage/limits?unexpected=1")
  await expect(page).toHaveURL("/system#usage")
  await expectNoCrash(page, errors)
})

test("an unknown session deep link offers to go back without attaching a terminal", async ({ page }) => {
  const errors = trackPageErrors(page)
  await openFleet(page)
  const terminal = await attachTerminal(page)
  // %25 reaches the router as a literal "%ZZ" id; a raw %ZZ path is a 404 from the static server before the app loads.
  await page.goto("/sessions/local/%25ZZ")
  await expect(page.getByText("Session not found", { exact: true })).toBeVisible()
  await expect(page.getByRole("link", { name: "Return to sessions" })).toBeVisible()
  expect(terminal.sockets).toHaveLength(0)
  await expectNoCrash(page, errors)
})

test("an unauthenticated deep link redirects to login", async ({ page }) => {
  await mockAPI(page, { authenticated: false })
  const destination = "/sessions?group=agent"
  await page.goto(destination)
  await expect(page).toHaveURL((url) => url.pathname === "/login" && url.searchParams.get("return_to") === destination)
})

test("old Library URLs redirect to Sessions", async ({ page }) => {
  const errors = trackPageErrors(page)
  await openFleet(page)
  for (const path of ["/library", "/library/discover", "/library/mcp/foo", "/library/agentpack/pk1"]) {
    await page.goto(path)
    await expect(page).toHaveURL(/\/sessions$/)
  }
  await expectNoCrash(page, errors)
})
