import { expect, test } from "@playwright/test"
import { mockAPI } from "./helpers"

const NOW = new Date("2026-11-18T15:00:00Z")

test("a phone fits every agent window, tightest first, with its reset", async ({ page }) => {
  await page.clock.setFixedTime(NOW)
  await page.setViewportSize({ width: 390, height: 844 })
  await mockAPI(page)
  await page.route("**/api/nodes", (route) => route.fulfill({ json: [{ id: "peer-1", name: "Mac Studio", online: true }] }))
  await page.route("**/api/limits", (route) => route.fulfill({ json: { limits: [
    { harness: "codex", state: "available", observed_at: "2026-11-18T14:30:00Z", windows: [
      { id: "session", label: "Session", remaining_percent: 2, reset_at: "2026-11-18T16:00:00Z" },
    ] },
    { node_id: "peer-1", harness: "codex", state: "available", observed_at: "2026-11-18T14:59:00Z", windows: [
      { id: "session", label: "Session", remaining_percent: 75, reset_at: "2026-11-18T16:00:00Z" },
      { id: "weekly", label: "Weekly", remaining_percent: 36, reset_at: "2026-11-20T15:00:00Z" },
    ] },
    { harness: "claude", state: "available", observed_at: "2026-11-18T14:58:00Z", windows: [
      { id: "session", label: "Session", remaining_percent: 4, reset_at: "2026-11-18T17:00:00Z", duration_seconds: 18_000 },
    ] },
    { harness: "grok", state: "error", error: "authentication required", windows: [] },
    { node_id: "peer-1", harness: "grok", state: "error", error: "authentication required", windows: [] },
    { harness: "omp", state: "available", windows: [{ id: "weekly", label: "Weekly", remaining_percent: 5 }] },
    { harness: "cursor", state: "unsupported", error: "cursor CLI not found", windows: [] },
    { node_id: "peer-1", harness: "cursor", state: "unsupported", error: "cursor CLI not found", windows: [] },
  ] } }))

  await page.goto("/system#usage")

  const rows = page.getByRole("list", { name: "Limits" }).getByRole("listitem")
  await expect(rows).toHaveCount(3)
  const codex = rows.filter({ has: page.getByText("Codex", { exact: true }) })
  await expect(codex).toContainText("36% left")
  await expect(codex).toContainText("Weekly · resets Fri")
  await expect(codex.locator("[data-window]").first()).toHaveAttribute("data-window", "weekly")
  await expect(codex).toContainText("75%")
  await expect(rows.filter({ hasText: "Grok" })).toContainText("signed out")
  await expect(rows.filter({ hasText: "Claude" })).toContainText("runs out in ~8 m")
  // Colour is the CLI; nearly empty turns red.
  await expect(codex.locator("meter").first()).toHaveAttribute("data-tone", "ok")
  await expect(rows.filter({ hasText: "Claude" }).locator("meter")).toHaveAttribute("data-tone", "danger")
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
})

test("a stale reading shows its age", async ({ page }) => {
  await page.clock.setFixedTime(NOW)
  await mockAPI(page)
  await page.route("**/api/limits", (route) => route.fulfill({ json: { limits: [
    { harness: "codex", state: "available", observed_at: "2026-11-18T06:00:00Z", windows: [
      { id: "session", label: "Session", remaining_percent: 72, reset_at: "2026-11-18T07:00:00Z" },
    ] },
  ] } }))

  await page.goto("/system#usage")
  await expect(page.getByRole("list", { name: "Limits" }).getByText("Session · as of 9 hours ago")).toBeVisible()
})

test("the old Limits link opens Usage, which nudges each online peer at most every five minutes", async ({ page }) => {
  await page.clock.install({ time: NOW })
  const requests = await mockAPI(page)
  await page.route("**/api/nodes", (route) => route.fulfill({ json: [
    { id: "peer-1", name: "Mac Studio", online: true },
    { id: "peer-2", name: "Build server", online: true },
    { id: "offline", name: "Offline Mac", online: false },
  ] }))
  const nudged = () => requests.filter(({ method, path }) => method === "POST" && path === "/api/limits/refresh")
    .map(({ query }) => query.get("node")).sort()
  const sidebar = page.getByRole("navigation", { name: "System" })
  const heading = page.getByRole("heading", { name: "Usage" })

  await page.goto("/limits")
  await expect(page).toHaveURL(/\/system#usage$/)
  await expect.poll(nudged).toEqual(["peer-1", "peer-2"])

  await sidebar.getByRole("link", { name: /^machines$/i }).click()
  await page.clock.fastForward(30_000)
  await sidebar.getByRole("link", { name: /^usage$/i }).click()
  await expect(heading).toBeVisible()
  expect(nudged()).toEqual(["peer-1", "peer-2"])

  await page.clock.fastForward(3 * 60_000)
  await expect(heading).toBeVisible()
  expect(nudged()).toEqual(["peer-1", "peer-2"])

  await page.clock.fastForward(2 * 60_000)
  await expect.poll(nudged).toEqual(["peer-1", "peer-1", "peer-2", "peer-2"])
})
