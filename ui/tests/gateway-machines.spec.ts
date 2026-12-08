import { expect, test } from "@playwright/test"
import { mockAPI } from "./helpers"

// Machines, Limits, Settings and startup ports of gateway.spec.js.

const limitsPath = /\/api\/limits(\?.*)?$/
const nodesPath = /\/api\/nodes(\?.*)?$/
const settingsPath = /\/api\/settings(\?.*)?$/

test("an agent signs out from the machine page after a confirmation", async ({ page }) => {
  await mockAPI(page)
  let signedIn = true
  let loggedOut = 0
  let releaseLogout!: () => void
  const logoutReady = new Promise<void>((resolve) => (releaseLogout = resolve))
  await page.route("**/api/agents", (route) =>
    route.fulfill({ json: { agents: [{ harness: "codex", installed: true, signed_in: signedIn, label: signedIn ? "dev@example.com" : undefined, sign_out: signedIn, methods: [{ id: "chatgpt", label: "ChatGPT account" }] }] } }),
  )
  await page.route("**/api/agents/codex/logout", async (route) => {
    loggedOut++
    await logoutReady
    signedIn = false
    return route.fulfill({ json: { signed_out: true } })
  })
  await page.goto("/machines/local")
  await page.getByRole("button", { name: "Sign out of Codex" }).click()
  const confirm = page.getByRole("alertdialog")
  await expect(confirm).toContainText("Sign Codex out on Gateway machine?")
  await confirm.getByRole("button", { name: "Sign out" }).click()
  const account = page.getByRole("list", { name: "CLIs" }).getByText(/signed out/)
  await expect(account.locator("..")).toHaveAttribute("data-pending", "true")
  releaseLogout()
  await expect(account.locator("..")).not.toHaveAttribute("data-pending", "true")
  await expect.poll(() => loggedOut).toBe(1)
})

test("Limits shows replicated readings after machine discovery", async ({ page }) => {
  await mockAPI(page)
  await page.setViewportSize({ width: 1280, height: 800 })
  let releaseNodes!: () => void
  const nodesReady = new Promise<void>((resolve) => (releaseNodes = resolve))
  await page.route(nodesPath, async (route) => {
    await nodesReady
    await route.fulfill({ json: [{ id: "peer-1", name: "Kyiv grid", online: true }] })
  })
  await page.route(limitsPath, (route) => {
    return route.fulfill({
      json: {
        limits: [
          {
            node_id: "peer-1",
            harness: "codex",
            state: "available",
            windows: [{ id: "weekly", label: "Weekly", remaining_percent: 63 }],
          },
        ],
      },
    })
  })

  await page.goto("/")
  await page.getByRole("link", { name: "System", exact: true }).click()
  await expect(page).toHaveURL(/\/system#usage$/)
  await expect(page.getByRole("region", { name: "Usage" }).locator('.row-skeleton').first()).toBeVisible()
  releaseNodes()
  await expect(page.getByRole("list", { name: "Limits" })).toContainText("63% left")
})

test("startup and machine discovery show skeletons until their first data", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 })
  await mockAPI(page)
  let releaseStatus!: () => void
  let releaseNodes!: () => void
  const statusReady = new Promise<void>((resolve) => (releaseStatus = resolve))
  const nodesReady = new Promise<void>((resolve) => (releaseNodes = resolve))
  await page.route(/\/api\/status(\?.*)?$/, async (route) => {
    await statusReady
    await route.fulfill({ json: { claimed: true, legacy: false, email: "owner@example.com", authenticated: true } })
  })
  await page.route(nodesPath, async (route) => {
    await nodesReady
    await route.fulfill({ json: [] })
  })

  const requestingStatus = page.waitForRequest(/\/api\/status(\?.*)?$/)
  await page.goto("/machines/topology")
  await requestingStatus
  const boot = page.locator('[data-slot="app-boot"]')
  const skeleton = boot.locator('.row-skeleton').first()
  await expect(skeleton).toHaveCSS('animation-delay', '0.3s')
  await expect(skeleton).toHaveCSS('opacity', '1')
  releaseStatus()
  await expect(boot).toHaveCount(0)
  const discovery = page.getByRole("region", { name: "Machines" }).locator('.row-skeleton')
  await expect(discovery.first()).toHaveCSS('opacity', '1')

  releaseNodes()
  await expect(discovery).toHaveCount(0)
})

test("settings errors finish loading and offer a working retry", async ({ page }) => {
  await mockAPI(page)
  let releaseSettings!: () => void
  let fail = true
  const ready = new Promise<void>((resolve) => (releaseSettings = resolve))
  await page.route(settingsPath, async (route) => {
    await ready
    if (fail) return route.fulfill({ status: 502, body: "Gateway is unavailable" })
    return route.fulfill({ json: { running: true, platform: "macOS", sharing_enabled: true, allowed_peers: [] } })
  })

  await page.goto("/system#settings")
  await expect(page.getByText("Couldn't load sharing")).toHaveCount(0)

  releaseSettings()
  await expect(page.getByText("Couldn't load sharing: Gateway is unavailable")).toBeVisible()

  fail = false
  await page.getByRole("region", { name: "Network" }).getByRole("button", { name: "Retry" }).click()
  await expect(page.getByText(/ · macOS$/)).toBeVisible()
  await expect(page.getByText("Couldn't load sharing")).toHaveCount(0)
})
