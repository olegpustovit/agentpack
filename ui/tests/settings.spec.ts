import { expect, test, type Page, type Route } from "@playwright/test"
import { mockAPI, projectRow } from "./helpers"

const identity = {
  node: { id: "n1", name: "host-a", os: "linux", version: "0.9.0" },
  auth: "ada@example.com",
  tailscale_user: "ada@example.com",
}
const nodes = [
  { id: "n2", name: "oracle-vm", online: true },
  { id: "n3", name: "lab-pi", online: false },
]
const replication = {
  peers: [{ node: "n2", mesh: true }],
  contacts: { n2: { at: "2026-10-30T10:00:00Z" } },
}

// Requests that change gateway state, in arrival order.
let calls: { request: string; body: unknown }[] = []

// Answers a gateway request and records anything that is not a GET.
function answer(route: Route, json: unknown = {}, status = 200) {
  const request = route.request()
  if (request.method() !== "GET") {
    calls.push({ request: `${request.method()} ${new URL(request.url()).pathname}`, body: request.postDataJSON() })
  }
  return status === 204 ? route.fulfill({ status }) : route.fulfill({ status, json })
}

// A stateful gateway: sharing and sign-in survive across requests, as they do on the real server.
async function mockGateway(page: Page, options: { signedIn?: boolean; unclaimed?: boolean; legacy?: boolean } = {}) {
  await mockAPI(page, { authenticated: options.signedIn ?? true, unclaimed: options.unclaimed ?? false })
  let signedIn = options.signedIn ?? true
  let sharing = true
  let claimed = !(options.unclaimed ?? false)
  await page.route("**/api/status", (route) =>
    answer(route, { claimed, legacy: options.legacy ?? false, email: signedIn ? "ada@example.com" : "", authenticated: signedIn }),
  )
  await page.route("**/api/config", (route) => claimed ? answer(route, { ui_build_id: "test-build" }) : route.fulfill({ status: 403, body: "unclaimed" }))
  await page.route("**/api/login", (route) => {
    signedIn = true
    return answer(route, { authenticated: true })
  })
  await page.route("**/api/claim", (route) => {
    signedIn = true
    claimed = true
    return answer(route, { authenticated: true })
  })
  await page.route(/\/api\/logout(?:-all)?$/, (route) => {
    signedIn = false
    return answer(route, undefined, 204)
  })
  await page.route("**/api/identity", (route) => answer(route, identity))
  await page.route("**/api/nodes*", (route) => answer(route, nodes))
  await page.route("**/api/events", (route) => route.abort())
  await page.route("**/api/settings", (route) =>
    answer(route, { running: true, platform: "linux", sharing_enabled: sharing, allowed_peers: ["tag:agents"] }),
  )
  await page.route("**/api/settings/sharing", (route) => {
    sharing = route.request().postDataJSON().enabled
    return answer(route, { sharing_enabled: sharing })
  })
  await page.route("**/api/library/replication/peers", (route) =>
    answer(route, route.request().method() === "GET" ? replication : { enrolled: true }),
  )
  await page.route("**/api/library/replication/sync", (route) => answer(route, { synced: true }))
  await page.route("**/api/library/replication/peers/*", (route) => answer(route, { removed: true }))
  await page.route("**/api/node/stop-agents", (route) => answer(route, { stopped: true, skipped: 1 }))
  await page.route("**/api/node/stop", (route) => answer(route, { stopping: true }))
}

async function signIn(page: Page) {
  await page.getByLabel("Email", { exact: true }).fill("ada@example.com")
  await page.getByLabel("Password", { exact: true }).fill("correct horse battery")
  await page.getByRole("button", { name: "Sign in" }).click()
}

test.beforeEach(async ({ page }) => {
  calls = []
  await page.setViewportSize({ width: 1280, height: 800 })
})

test("the settings index opens System settings", async ({ page }) => {
  await mockGateway(page)
  await page.goto("/settings")
  await expect(page).toHaveURL(/\/system#settings$/)
  await expect(page.getByRole("heading", { name: "Settings", level: 1 })).toBeVisible()
})

test("Settings shows browser, problems and account on one page", async ({ page }) => {
  await mockGateway(page)
  await page.route("**/api/logs/issues*", (route) => answer(route, [{ regressed: true }, { regressed: false }]))
  await page.goto("/settings/general")
  await expect(page).toHaveURL(/\/system#settings$/)
  await expect(page.getByRole("region", { name: "This browser" })).toBeVisible()
  await expect(page.getByRole("region", { name: "Problems" })).toContainText("2 open")
  const account = page.getByRole("region", { name: "Account" })
  await expect(account.getByText("ada@example.com", { exact: true })).toBeVisible()
  await expect(account.getByText("agentpack 0.9.0 · linux", { exact: true })).toBeVisible()
})

test("wide Settings keeps each state beside its name and heads in the margin", async ({ page }) => {
  await mockGateway(page)
  await page.goto("/system#settings")
  const group = page.getByRole("region", { name: "This browser" })
  const [head, toggle, name] = await Promise.all([
    group.getByRole("heading").boundingBox(),
    group.getByRole("switch").boundingBox(),
    group.getByText("Screen reader terminal", { exact: true }).boundingBox(),
  ])
  expect(head!.x + head!.width).toBeLessThanOrEqual(toggle!.x)
  expect(name!.x - toggle!.x - toggle!.width).toBeLessThan(64)
  expect(name!.x).toBeGreaterThan(toggle!.x)
})

test("wide Settings lines up every Vault ⋯, with its word before it", async ({ page }) => {
  await mockGateway(page)
  await page.route("**/api/agents/shared", (route) => answer(route, { agents: [{ harness: "claude", state: "shared" }] }))
  await page.route("**/api/mcp/credentials", (route) => answer(route, { callback_url: "", credentials: [
    { id: "c1", match: "https://mcp.linear.app/mcp", kind: "oauth", label: "Work", status: "needs_login" },
    secret("e1", "cloudflare", "CLOUDFLARE_API_TOKEN"),
  ] }))
  await page.goto("/system#vault")
  const vault = page.getByRole("region", { name: "Vault" })
  const more = vault.getByRole("button", { name: / actions$/ })
  await expect(more).toHaveCount(3)
  const xs = await more.evaluateAll((buttons) => buttons.map((button) => Math.round(button.getBoundingClientRect().x)))
  expect(new Set(xs).size).toBe(1)
  const word = await vault.getByRole("button", { name: "Reconnect", exact: true }).boundingBox()
  expect(word!.x + word!.width).toBeLessThanOrEqual(xs[0]!)
})

test("blocked browser notifications show one clear message without dead switches", async ({ page }) => {
  await mockGateway(page)
  await page.addInitScript(() => {
    Object.defineProperty(Notification, "permission", { value: "denied", configurable: true })
  })
  await page.goto("/settings/notifications")
  await expect(page).toHaveURL(/\/system#notifications$/)
  const group = page.getByRole("region", { name: "Notifications" })
  await expect(group.getByText("Notifications blocked in this browser")).toBeVisible()
  await expect(group.getByRole("switch")).toHaveCount(0)
})

test("the sharing switch sends the new state and says when it applies", async ({ page }) => {
  await mockGateway(page)
  await page.goto("/settings/sharing")
  const sharing = page.getByRole("switch", { name: "Tailscale sharing" })
  await expect(sharing).toBeChecked()
  await expect(page.getByText("tag:agents")).toBeVisible()

  await sharing.click()

  await expect.poll(() => calls).toEqual([{ request: "POST /api/settings/sharing", body: { enabled: false } }])
  await expect(sharing).not.toBeChecked()
  await expect(page.getByText("Sharing change applies within five seconds. Local CLI sessions keep running.")).toBeVisible()
})

test("a catch-all proxy suggests nothing; the owner types the address and it is checked", async ({ page }) => {
  await mockGateway(page)
  await page.route("**/api/settings", (route) => answer(route, { running: true, platform: "linux", sharing_enabled: true, public: { enabled: false, catch_all: true } }))
  let completeProbe!: () => void
  const probe = new Promise<void>((resolve) => { completeProbe = resolve })
  await page.route("**/api/settings/public", async (route) => {
    calls.push({ request: "POST /api/settings/public", body: route.request().postDataJSON() })
    await probe
    return route.fulfill({ contentType: "application/x-ndjson", body: JSON.stringify({ check: "reachable", ok: false, detail: "couldn't reach mine.example" }) + "\n" + JSON.stringify({ public: { enabled: false, catch_all: true } }) + "\n" })
  })
  await page.goto("/settings/sharing")
  const toggle = page.getByRole("switch", { name: "Public access" })
  await toggle.click()
  await expect(toggle).not.toBeChecked()
  await page.getByRole("textbox", { name: "Public address" }).fill("https://mine.example/")
  await page.getByRole("button", { name: "Check address" }).click()
  await expect(page.getByText("Checking HTTPS", { exact: true })).toBeVisible()
  await expect(page.getByRole("button", { name: "Check address" })).toBeEnabled()
  await expect(page.getByRole("textbox", { name: "Public address" })).toBeEditable()
  await expect(toggle).not.toBeChecked()
  completeProbe()
  await expect.poll(() => calls).toEqual([{ request: "POST /api/settings/public", body: { enabled: true, check_only: true, origin: "https://mine.example" } }])
  await expect(page.getByRole("list", { name: "Public access checks" }).getByLabel("Failed")).toHaveCount(1)
  // The switch never claims On for an address that failed its checks.
  await expect(toggle).not.toBeChecked()
  await expect(page.getByRole("button", { name: "Enable access" })).toHaveCount(0)
})

test("public access turns on the detected address after its checks stream in", async ({ page }) => {
  await mockGateway(page)
  const origin = "https://agentpack.example.com"
  await page.route("**/api/settings", (route) =>
    answer(route, { running: true, platform: "linux", sharing_enabled: true, public: { enabled: false, candidate: origin } }),
  )
  await page.route("**/api/settings/public", (route) => {
    calls.push({ request: "POST /api/settings/public", body: route.request().postDataJSON() })
    const checks = ["reachable", "sign_in", "cookies"].map((check) => ({ check, ok: true, detail: `${check} ok` }))
    const outcome = route.request().postDataJSON().check_only ? { verified_origin: origin } : { public: { enabled: true, origin } }
    const lines = [...checks, { check: "mcp", ok: true, detail: "OAuth metadata answers" }, outcome]
    return route.fulfill({ contentType: "application/x-ndjson", body: lines.map((line) => JSON.stringify(line)).join("\n") + "\n" })
  })
  await page.goto("/settings/sharing")
  await expect(page.getByText("A proxy forwards here: check the address")).toBeVisible()
  await page.getByRole("switch", { name: "Public access" }).click()

  await page.getByRole("button", { name: "Check address" }).click()

  const checks = page.getByRole("list", { name: "Public access checks" })
  await expect(checks.getByRole("listitem")).toHaveCount(4)
  await expect(checks.getByLabel("Passed")).toHaveCount(4)
  await expect(page.getByRole("switch", { name: "Public access" })).not.toBeChecked()
  await expect(page.getByText(/sign-in page and MCP endpoint at agentpack.example.com/)).toBeVisible()
  expect(calls).toEqual([{ request: "POST /api/settings/public", body: { enabled: true, check_only: true, origin } }])
  await page.getByRole("button", { name: "Enable access" }).click()
  await expect.poll(() => calls).toEqual([
    { request: "POST /api/settings/public", body: { enabled: true, check_only: true, origin } },
    { request: "POST /api/settings/public", body: { enabled: true, origin } },
  ])
  await expect(page.getByText(origin, { exact: true })).toBeVisible()
  await expect(page.getByRole("switch", { name: "Public access" })).toBeChecked()
  await expect(page.getByText(`${origin}/mcp`)).toBeVisible()
})

test("the former Appearance URL opens Settings, where the theme persists across reload", async ({ page }) => {
  await mockGateway(page)
  await page.goto("/settings/appearance")
  await expect(page).toHaveURL(/\/system#settings$/)
  await page.getByRole("button", { name: /^Theme:/ }).click()
  await page.getByRole("menuitemradio", { name: "Dark", exact: true }).click()
  await expect(page.locator("html")).toHaveAttribute("data-theme", "dark")

  await page.reload()
  await expect(page.locator("html")).toHaveAttribute("data-theme", "dark")

  await page.getByRole("button", { name: /^Theme:/ }).click()
  await page.getByRole("menuitemradio", { name: "Auto", exact: true }).click()
  await expect(page.locator("html")).not.toHaveAttribute("data-theme")
})

test("the former Accessibility URL opens the screen reader setting in Settings", async ({ page }) => {
  await mockGateway(page)
  await page.goto("/settings/accessibility")
  await expect(page).toHaveURL(/\/system#settings$/)
  const mode = page.getByRole("switch", { name: "Screen reader terminal" })
  await mode.click()
  await page.reload()
  await expect(mode).toBeChecked()
})

test("stop all chats on the machine asks first and sends nothing until confirmed", async ({ page }) => {
  await mockGateway(page)
  await page.goto("/machines/local")

  await page.getByRole("button", { name: "Stop all…", exact: true }).click()
  const dialog = page.getByRole("alertdialog")
  await expect(dialog).toContainText("Stop all chats on host-a?")
  expect(calls).toEqual([])

  await dialog.getByRole("button", { name: "Stop all chats" }).click()
  await expect.poll(() => calls).toEqual([{ request: "POST /api/node/stop-agents", body: null }])
  await expect(page.getByText("Stopped local agents; 1 ACP session owned by another device remains running.")).toBeVisible()
})

test("stop gateway on the machine names it and how to reconnect", async ({ page }) => {
  await mockGateway(page)
  await page.goto("/machines/local")

  await page.getByRole("button", { name: "Stop…", exact: true }).click()
  const dialog = page.getByRole("alertdialog")
  await expect(dialog).toContainText("Stop the gateway on host-a?")
  await expect(dialog).toContainText("ap gateway start on host-a")
  await expect(dialog).toContainText(/\d+ running sessions? keep running/)
  await expect(dialog.getByRole("button").first()).toHaveText("Cancel")
  await expect(dialog.getByRole("button", { name: "Cancel" })).toBeFocused()
  expect(calls).toEqual([])

  await dialog.getByRole("button", { name: "Stop gateway" }).click()
  await expect.poll(() => calls).toEqual([{ request: "POST /api/node/stop", body: null }])
  await expect(page.getByRole("button", { name: "Stop…", exact: true })).toHaveCount(0)
})

test("the former Account URL opens Settings, where Sign out returns to login", async ({ page }) => {
  await mockGateway(page)
  await page.goto("/settings/account")
  await expect(page).toHaveURL(/\/system#settings$/)

  await page.getByRole("button", { name: "Sign out", exact: true }).click()

  await expect(page).toHaveURL(/\/login$/)
  await expect.poll(() => calls).toEqual([{ request: "POST /api/logout", body: null }])
})

test("login with a return_to that leaves the gateway ignores it", async ({ page }) => {
  let external = false
  await page.route("https://evil.example/**", (route) => {
    external = true
    return route.fulfill({ body: "evil" })
  })
  await mockGateway(page, { signedIn: false })
  await page.goto("/login?return_to=//evil.example")

  await signIn(page)

  await expect(page).toHaveURL(/\/sessions$/)
  expect(external).toBe(false)
})

test("login with a consent return_to navigates there in full", async ({ page }) => {
  await mockGateway(page, { signedIn: false })
  let fullNavigation = false
  await page.route(/\/oauth\/authorize\?x=1$/, (route) => {
    fullNavigation = route.request().isNavigationRequest()
    return route.fulfill({ contentType: "text/html", body: "<p>Consent</p>" })
  })
  await page.goto(`/login?return_to=${encodeURIComponent("/oauth/authorize?x=1")}`)

  await signIn(page)

  await expect(page.getByText("Consent")).toBeVisible()
  await expect(page).toHaveURL(/\/oauth\/authorize\?x=1$/)
  expect(fullNavigation).toBe(true)
})

test("a wrong password says so under the field and stays on the card", async ({ page }) => {
  await mockGateway(page, { signedIn: false })
  await page.route("**/api/login", (route) => route.fulfill({ status: 401, body: "invalid password" }))
  await page.goto("/login")

  await signIn(page)

  await expect(page.getByRole("alert")).toContainText("invalid password")
  await expect(page).toHaveURL(/\/login$/)
})

test("first run claims the owner account and signs in", async ({ page }) => {
  await mockGateway(page, { signedIn: false, unclaimed: true })
  if (process.env.CAPTURE) await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto("/login")
  await expect(page.getByRole("heading", { name: "Claim your gateway" })).toBeVisible()

  await page.getByLabel("Email", { exact: true }).fill("ada@example.com")
  await page.getByLabel("Password", { exact: true }).fill("correct horse battery")
  await page.getByLabel("Confirm password", { exact: true }).fill("correct horse battery")
  if (process.env.CAPTURE) {
    await page.screenshot({ path: test.info().outputPath("desktop.png"), animations: "disabled" })
    await page.setViewportSize({ width: 390, height: 844 })
    await page.emulateMedia({ colorScheme: "dark" })
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
    await page.screenshot({ path: test.info().outputPath("mobile.png"), animations: "disabled" })
  }
  await page.getByRole("button", { name: "Claim gateway" }).click()

  await expect.poll(() => calls).toEqual([
    { request: "POST /api/claim", body: { email: "ada@example.com", password: "correct horse battery" } },
  ])
  await expect(page).toHaveURL(/\/sessions$/)
  await page.goto("/settings/general")
  if (process.env.CAPTURE) {
    await expect(page.getByRole("button", { name: "Sign out", exact: true })).toBeVisible()
    await page.screenshot({ path: test.info().outputPath("account-mobile.png"), animations: "disabled" })
    await page.setViewportSize({ width: 1440, height: 900 })
    await page.emulateMedia({ colorScheme: "light" })
    await page.screenshot({ path: test.info().outputPath("account-desktop.png"), animations: "disabled" })
  }
  await page.getByRole("button", { name: "Sign out", exact: true }).click()
  await expect(page).toHaveURL(/\/login$/)
  await signIn(page)
  await expect(page).toHaveURL(/\/sessions$/)
  expect(calls.map((call) => call.request)).toEqual(["POST /api/claim", "POST /api/logout", "POST /api/login"])
})

test("a failed claim keeps the consent return_to", async ({ page }) => {
  await mockGateway(page, { signedIn: false, unclaimed: true })
  await page.route("**/api/claim", (route) => route.fulfill({ status: 401, body: "gateway already claimed" }))
  await page.goto(`/login?return_to=${encodeURIComponent("/oauth/authorize?x=1")}`)

  await page.getByLabel("Email", { exact: true }).fill("ada@example.com")
  await page.getByLabel("Password", { exact: true }).fill("correct horse battery")
  await page.getByLabel("Confirm password", { exact: true }).fill("correct horse battery")
  await page.getByRole("button", { name: "Claim gateway" }).click()

  await expect(page.getByRole("alert")).toContainText("gateway already claimed")
  await expect(page).toHaveURL(/return_to=/)
})


test("sign out everywhere confirms before revoking account logins", async ({ page }) => {
  await mockGateway(page)
  await page.goto("/settings/general")
  await page.getByRole("button", { name: "Sign out everywhere…" }).click()
  const dialog = page.getByRole("alertdialog")
  await expect(dialog).toContainText("Sign out everywhere?")
  expect(calls).toEqual([])
  await dialog.getByRole("button", { name: "Sign out everywhere", exact: true }).click()
  await expect(page).toHaveURL(/\/login$/)
  expect(calls).toEqual([{ request: "POST /api/logout-all", body: null }])
})

test("legacy claiming asks for the current password and keeps it", async ({ page }) => {
  await mockGateway(page, { signedIn: false, unclaimed: true, legacy: true })
  await page.route("**/api/status", (route) => route.fulfill({ json: { claimed: false, legacy: true, authenticated: false, email: "", node_name: "atlas" } }))
  await page.route("**/api/claim", (route) => {
    expect(route.request().postDataJSON()).toEqual({ email: "ada@example.com", current_password: "correct horse battery" })
    return route.fulfill({ status: 401, body: "invalid current password" })
  })
  await page.goto("/login")
  await expect(page.getByRole("heading", { name: "Claim atlas" })).toBeVisible()
  await expect(page.getByLabel("Current gateway password", { exact: true })).toHaveAccessibleDescription(/12 to 72 bytes/)
  await page.getByLabel("Email for the owner account", { exact: true }).fill("ada@example.com")
  await page.getByLabel("Current gateway password", { exact: true }).fill("correct horse battery")
  await page.getByRole("button", { name: "Claim gateway", exact: true }).click()
  await expect(page.getByRole("alert")).toContainText("invalid current password")
  await expect(page).toHaveURL(/\/login$/)
})

test("connections group logins by server and a second login needs its own name", async ({ page }) => {
  await mockGateway(page)
  const linear = "https://mcp.linear.app/mcp"
  await page.route("**/api/mcp/credentials", (route) => answer(route, { callback_url: "", credentials: [
    { id: "c1", match: linear, kind: "oauth", label: "Work", status: "connected" },
    { id: "c2", match: linear, kind: "oauth", label: "Client", status: "connected" },
  ] }))
  await page.goto("/settings/connections")
  const logins = page.getByRole("region", { name: "Vault" }).getByRole("listitem")
  await expect(logins).toHaveCount(2)
  await expect(logins.first()).toContainText("default")
  await expect(logins.nth(1)).not.toContainText("default")
  await page.getByRole("region", { name: "Vault" }).getByRole("button", { name: "Add", exact: true }).click()
  await page.getByRole("menuitem", { name: "Connection…" }).click()
  const dialog = page.getByRole("dialog", { name: "Add connection" })
  await dialog.getByLabel("Server URL").fill(linear)
  await expect(dialog.getByLabel("Client ID")).toBeHidden()
  await dialog.getByLabel("Alias").fill("Work")
  await dialog.getByRole("button", { name: "Sign in…" }).click()
  await expect(page.getByText("A login named Work exists. Choose another name.")).toBeVisible()
  expect(calls).toEqual([])
})

test("Vault offers sign-in for an installed server with no login and approves its plugin", async ({ page }) => {
  await mockGateway(page)
  await page.route((url) => url.pathname === "/api/projects", (route) => answer(route, [projectRow("/p/admin", [], { name: "admin", mcp: [
    { name: "cloudflare", source: "plugin", module: "github.com/cloudflare/skills", url: "https://mcp.cloudflare.com/mcp", launcher: "remote" },
  ] })]))
  await page.route("**/api/mcp/credentials", (route) => answer(route, { callback_url: "", credentials: [] }))
  let login: unknown
  await page.route("**/api/mcp/logins", (route) => {
    login = route.request().postDataJSON()
    return answer(route, { login: "l1", authorize_url: "/settings/connections?oauth_login=l1" })
  })
  await page.goto("/settings/connections")
  const row = page.getByRole("listitem").filter({ hasText: "cloudflare" })
  await expect(row).toContainText("not signed in · mcp.cloudflare.com")
  await row.getByRole("button", { name: "Sign in to cloudflare" }).click()
  await expect.poll(() => login).toMatchObject({ url: "https://mcp.cloudflare.com/mcp", label: "cloudflare", modules: ["github.com/cloudflare/skills"] })
})

test("phone Vault shows visible actions and the OAuth return state on its row", async ({ page }) => {
  await mockGateway(page)
  await page.setViewportSize({ width: 320, height: 568 })
  await page.route("**/api/mcp/credentials", (route) => answer(route, { callback_url: "", credentials: [
    { id: "c1", match: "https://mcp.linear.app/mcp", kind: "oauth", label: "Work", status: "needs_login" },
    { id: "c2", match: "https://mcp.linear.app/mcp", kind: "oauth", label: "Client", status: "connected" },
  ] }))
  await page.goto("/settings/connections?callback=expired&connection=c1")
  const work = page.getByRole("listitem").filter({ hasText: "Work" })
  await expect(work.getByRole("button", { name: "Work actions" })).toHaveCSS("opacity", "1")
  await expect(work.getByText(/link expired or was already used/)).toBeVisible()
  await expect(work.getByRole("button", { name: "Try again" })).toBeVisible()
  await expect(page.getByRole("listitem").filter({ hasText: "Client" }).getByRole("button", { name: "Try again" })).toHaveCount(0)
})

test("Vault shows signed-in agents and Usage surfaces expired ones to sign in", async ({ page }) => {
  await mockGateway(page)
  await page.setViewportSize({ width: 390, height: 700 })
  await page.clock.setFixedTime(new Date("2026-11-27T12:00:00Z"))
  await page.route("**/api/mcp/credentials", (route) => answer(route, { callback_url: "", credentials: [] }))
  await page.route("**/api/agents", (route) => answer(route, { agents: [
    { harness: "cursor", installed: true, signed_in: false, methods: [{ id: "cursor", label: "Cursor account" }] },
  ] }))
  await page.route("**/api/agents/shared", (route) => answer(route, { agents: [
    { harness: "claude", state: "shared", publisher_node: "n1" },
    { harness: "cursor", state: "expired", expires_at: "2026-11-27T10:00:00Z" },
  ] }))
  await page.goto("/settings/connections")
  const pane = page.getByRole("region", { name: "Vault" })
  await expect(pane.getByText("Signed in", { exact: true })).toBeVisible()
  await expect(pane.getByRole("button", { name: "Claude actions" })).toBeVisible()

  await page.goto("/system")
  const notice = page.getByRole("list", { name: "Needs you" })
  await expect(notice).toContainText("Cursor CLI is signed out")
  await notice.getByRole("button", { name: "Sign in to Cursor CLI" }).click()
  await expect(page.getByRole("dialog").getByRole("button", { name: "Sign in with Cursor account" })).toBeVisible()
  // The sign-in is shared with every machine, so the sheet never asks where to run it.
  await expect(page.getByRole("dialog").getByRole("combobox")).toHaveCount(0)
})

test("Vault asks for an update when the gateway lacks shared agent sign-ins", async ({ page }) => {
  await mockGateway(page)
  await page.route("**/api/agents/shared", (route) => route.fulfill({ status: 404, body: "404 page not found" }))
  await page.goto("/settings/connections")
  await expect(page.getByText("Agent sign-ins need an update of this machine.")).toBeVisible()
})

const secret = (id: string, label: string, name: string, plugins: string[] = []) => ({ id, match: "", kind: "env", label, status: "connected", names: [name], plugins })

test("adding a shared secret refuses unsafe names and shows a refused grant under the variables", async ({ page }) => {
  await mockGateway(page)
  let refuse = true
  await page.route("**/api/mcp/credentials", (route) => answer(route, route.request().method() === "GET"
    ? { callback_url: "", credentials: [secret("e1", "cloudflare", "CLOUDFLARE_API_TOKEN")] }
    : { id: "e2" }))
  let releaseGrant!: () => void
  const grant = new Promise<void>((resolve) => { releaseGrant = resolve })
  await page.route("**/api/mcp/credentials/e2/approvals", async (route) => {
    await grant
    return refuse ? route.fulfill({ status: 400, body: "that name is refused", headers: { "X-Agentpack-Trace": "secret-grant-trace" } }) : answer(route, { approved: true })
  })
  await page.goto("/settings/connections")
  await expect(page.getByRole("listitem").filter({ hasText: "cloudflare" })).toContainText("CLOUDFLARE_API_TOKEN · MCP servers")

  await page.getByRole("region", { name: "Vault" }).getByRole("button", { name: "Add", exact: true }).click()
  await page.getByRole("menuitem", { name: "Secret…" }).click()
  const sheet = page.getByRole("dialog", { name: "Add secret" })
  const agents = sheet.getByRole("switch", { name: "Give to agents on every machine" })
  await expect(agents).not.toBeChecked()
  await expect(sheet).toContainText("CLIs can read these values and may print them into the chat.")
  await expect(sheet.getByLabel("Value 1")).toHaveAttribute("type", "password")
  await sheet.getByLabel("Name", { exact: true }).fill("cloudflare")
  await sheet.getByLabel("Variable 1").fill("LD_PRELOAD")
  await sheet.getByLabel("Value 1").fill("x")
  await agents.click()
  await sheet.getByRole("button", { name: "Save" }).click()
  await expect(sheet.getByRole("alert")).toHaveText([/A secret named cloudflare exists/, /LD_PRELOAD can’t be given to agents/])
  expect(calls).toEqual([])

  await sheet.getByLabel("Name", { exact: true }).fill("node")
  await sheet.getByLabel("Variable 1").fill("NODE_OPTIONS")
  await expect(sheet.getByRole("status")).toHaveText("NODE_OPTIONS changes how the agent itself runs.")
  await sheet.getByRole("button", { name: "Save" }).click()
  await expect(sheet.getByRole("button", { name: "Save" })).toBeEnabled()
  await expect(sheet.getByLabel("Value 1")).toBeEditable()
  releaseGrant()
  const failure = sheet.getByRole("group", { name: "Variables" }).getByRole("alert")
  await expect(failure).toContainText("Saved, but not given to agents: that name is refused")
  await expect(failure.getByText("secret-grant-trace")).toBeVisible()
  await expect(sheet.getByRole("button", { name: "Retry" })).toBeVisible()
  refuse = false
  await sheet.getByRole("button", { name: "Save" }).click()
  await expect(sheet).toBeHidden()
  const stored = { request: "POST /api/mcp/credentials", body: { kind: "env", label: "node", values: { NODE_OPTIONS: "x" } } }
  expect(calls).toEqual([stored, stored, { request: "POST /api/mcp/credentials/e2/approvals", body: { module: "agentpack:agents" } }])

  // Phones stack the name and value.
  await page.setViewportSize({ width: 390, height: 700 })
  await page.getByRole("region", { name: "Vault" }).getByRole("button", { name: "Add", exact: true }).click()
  await page.getByRole("menuitem", { name: "Secret…" }).click()
  // Read both in one frame: the sheet is still sliding up.
  expect(await sheet.evaluate((form) => {
    const box = (label: string) => form.querySelector(`[aria-label="${label}"]`)!.getBoundingClientRect()
    return box("Value 1").top >= box("Variable 1").bottom
  })).toBe(true)
})

async function openAgentSecret(page: Page, plugins = ["agentpack:agents"]) {
  await mockGateway(page)
  await page.route("**/api/mcp/credentials", (route) => answer(route, route.request().method() === "GET"
    ? { callback_url: "", credentials: [secret("e1", "openai", "OPENAI_API_KEY", plugins)] }
    : { id: "e1" }))
  await page.route("**/api/mcp/credentials/e1", (route) => answer(route, { removed: true }))
  await page.route("**/api/mcp/credentials/e1/approvals", (route) => answer(route, { removed: true }))
  await page.goto("/settings/connections")
  return page.getByRole("listitem").filter({ hasText: "openai" })
}

test("a secret given to agents loses access before its new values land", async ({ page }) => {
  const row = await openAgentSecret(page)
  await expect(row).toContainText("MCP servers · agents")
  await expect(row).not.toContainText("may use it")

  await row.getByRole("button", { name: "openai actions" }).click()
  await page.getByRole("menuitem", { name: "Replace values…" }).click()
  const sheet = page.getByRole("dialog", { name: "Replace values for “openai”" })
  await expect(sheet.getByLabel("Variable 1")).toHaveValue("OPENAI_API_KEY")
  await sheet.getByRole("switch").click()
  await sheet.getByLabel("Value 1").fill("new")
  await sheet.getByRole("button", { name: "Save" }).click()
  await expect(sheet).toBeHidden()
  expect(calls.map((call) => call.request)).toEqual(["DELETE /api/mcp/credentials/e1/approvals", "POST /api/mcp/credentials"])
})

test("a stored secret can be given to agents without typing its values again", async ({ page }) => {
  const row = await openAgentSecret(page, [])
  await row.getByRole("button", { name: "openai actions" }).click()
  await page.getByRole("menuitem", { name: "Give to agents…" }).click()
  const confirm = page.getByRole("alertdialog")
  await expect(confirm).toContainText("get OPENAI_API_KEY in their environment")
  expect(calls).toEqual([])
  await confirm.getByRole("button", { name: "Give to agents" }).click()
  await expect.poll(() => calls).toEqual([{ request: "POST /api/mcp/credentials/e1/approvals", body: { module: "agentpack:agents" } }])
})

test("removing a shared secret asks first", async ({ page }) => {
  const row = await openAgentSecret(page)
  await row.getByRole("button", { name: "openai actions" }).click()
  await page.getByRole("menuitem", { name: "Remove…" }).click()
  expect(calls).toEqual([])
  await page.getByRole("alertdialog").getByRole("button", { name: "Remove", exact: true }).click()
  await expect.poll(() => calls.map((call) => call.request)).toEqual(["DELETE /api/mcp/credentials/e1"])
})

test("turning agentpack tools off writes only that default and hides dependent switches", async ({ page }) => {
  await mockGateway(page)
  let defaults = { agentpack_tools: true, replace_subagents: true }
  await page.route("**/api/agents/defaults", (route) => {
    if (route.request().method() === "PUT") defaults = { ...defaults, ...route.request().postDataJSON() }
    return answer(route, defaults)
  })
  await page.goto("/settings/agents")
  const tools = page.getByRole("switch", { name: "agentpack tools" })
  const replacement = page.getByRole("switch", { name: "Replace built-in subagents" })
  await expect(replacement).toBeChecked()
  await tools.click()
  await expect(tools).not.toBeChecked()
  await expect(replacement).toHaveCount(0)
  expect(calls).toEqual([{ request: "PUT /api/agents/defaults", body: { agentpack_tools: false } }])
})

test("an owner can turn on automatic tool approvals for helper chats", async ({ page }) => {
  await mockGateway(page)
  let defaults = { agentpack_tools: true, replace_subagents: true, bypass_permissions: false, auto_approve_helpers: false }
  await page.route("**/api/agents/defaults", (route) => {
    if (route.request().method() === "PUT") defaults = { ...defaults, ...route.request().postDataJSON() }
    return answer(route, defaults)
  })
  await page.goto("/settings/agents")
  const helpers = page.getByRole("switch", { name: "Helper chats skip asking" })
  await helpers.click()
  await expect(helpers).toBeChecked()
  await expect(page.getByRole("button", { name: "Permissions: Ask first" })).toBeVisible()
  expect(calls).toEqual([{ request: "PUT /api/agents/defaults", body: { auto_approve_helpers: true } }])
})

test("non-owners can read agent defaults as plain text without editable switches", async ({ page }) => {
  await mockGateway(page)
  await page.route("**/api/settings", (route) => answer(route, { can_manage: false }))
  await page.route("**/api/agents/defaults", (route) => answer(route, { agentpack_tools: true, replace_subagents: true, bypass_permissions: true, auto_approve_helpers: true }))
  await page.goto("/settings/agents")
  const group = page.getByRole("region", { name: "New chats" })
  await expect(group.getByText("Never ask", { exact: true })).toBeVisible()
  await expect(group.getByText("agentpack tools", { exact: true })).toBeVisible()
  await expect(group.getByText("Replace built-in subagents", { exact: true })).toBeVisible()
  await expect(group.getByRole("switch")).toHaveCount(0)
})

test("code mode switches stay hidden when the gateway omits code_mode", async ({ page }) => {
  await mockGateway(page)
  await page.route("**/api/agents/defaults", (route) => answer(route, { agentpack_tools: true, replace_subagents: true, remote_commands: true }))
  await page.goto("/settings/agents")
  const group = page.getByRole("region", { name: "New chats" })
  await expect(group.getByRole("switch", { name: "agentpack tools" })).toBeVisible()
  await expect(group.getByRole("switch", { name: "Code mode" })).toHaveCount(0)
  await expect(group.getByRole("switch", { name: "Commands on other machines" })).toHaveCount(0)
})

test("an older gateway asks for an update for agent defaults", async ({ page }) => {
  await mockGateway(page)
  await page.route("**/api/agents/defaults", (route) => answer(route, { error: "not found" }, 404))
  await page.goto("/settings/agents")
  const group = page.getByRole("region", { name: "New chats" })
  await expect(group.getByText("Update this gateway to change these.", { exact: true })).toBeVisible()
  await expect(group.getByRole("switch")).toHaveCount(0)
})
