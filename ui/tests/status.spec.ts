import { expect, test } from "@playwright/test"
import { mockAPI } from "./helpers"

test.beforeEach(async ({ page }) => {
  await mockAPI(page)
  await page.setViewportSize({ width: 1280, height: 800 })
  await page.addInitScript(() => {
    class Stream extends EventTarget {
      onopen?: () => void
      onerror?: () => void
      readyState = 1
      private drop = () => this.onerror?.()
      constructor() {
        super()
        window.addEventListener("drop-live-updates", this.drop)
        queueMicrotask(() => {
          this.onopen?.()
          document.documentElement.dataset.testEvents = "open"
        })
      }
      close() {
        window.removeEventListener("drop-live-updates", this.drop)
      }
    }
    window.EventSource = Stream as unknown as typeof EventSource
  })
})

test("the gateway stays reachable while live updates pause and reconnect", async ({ page }) => {
  await page.clock.install()
  await page.goto("/sessions")
  await expect(page.getByRole("heading", { name: "Build", level: 1 })).toBeVisible()
  await expect(page.locator("html")).toHaveAttribute("data-test-events", "open")
  await page.evaluate(() => window.dispatchEvent(new Event("drop-live-updates")))
  const status = page.getByRole("status").filter({ hasText: "live updates paused" })
  await expect(status).toHaveCount(0)
  await page.clock.fastForward(10_500)
  await expect(status).toBeVisible()
  await status.getByRole("button", { name: "retry" }).click()
  await expect(status).toHaveCount(0)
  await expect(page.locator('[data-slot="activity"]')).toContainText("Live updates resumed")
})

test("the frame reports when the gateway is unreachable", async ({ page }) => {
  await page.route("**/api/nodes", (route) => route.abort())
  await page.goto("/sessions")
  const status = page.getByRole("status").filter({ hasText: "offline" })
  await expect(status).toBeVisible()
  await expect(status.getByRole("button", { name: "retry" })).toBeVisible()
})

test("the footer holds only Crew and System; Machines names the offline peer", async ({ page }) => {
  await page.route("**/api/nodes", (route) =>
    route.fulfill({ json: [{ id: "n2", name: "oracle-vm", online: false }] }),
  )
  await page.goto("/sessions")
  const foot = page.getByRole("navigation", { name: "Views" })
  await expect(foot.getByRole("link", { name: "System" })).toBeVisible()
  await expect(foot).not.toContainText("offline")
  await foot.getByRole("link", { name: "System" }).click()
  await expect(page).toHaveURL(/\/system/)
  await page.goto("/system#machines")
  await expect(page.getByText("oracle-vm")).toBeVisible()
})
