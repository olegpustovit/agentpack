import { expect, test, type Page } from "@playwright/test"
import { mockAPI } from "./helpers"

// Wednesday, Nov 18 2026, in UTC so the local days are fixed.
test.use({ timezoneId: "UTC" })
const NOW = new Date("2026-11-18T15:00:00Z")

const hour = (iso: string) => Date.parse(iso) / 1000
const row = (iso: string, harness: string, folder: string, node: string, output: number) => ({
  hour: hour(iso), node_id: node, harness, folder_id: folder, model: "", turns: 2, sessions: 1,
  input_tokens: 10, output_tokens: output, cache_read_tokens: output * 50, cache_write_tokens: 0, cost_micros: harness === "claude" ? 1_500_000 : 0, agent_ms: 600_000,
})
const usage = {
  hourly: [row("2026-11-16T10:00:00Z", "claude", "f-agentpack", "gateway", 961_000), row("2026-11-17T10:00:00Z", "codex", "f-codemode", "peer-1", 700_000)],
  sessions: [
    { id: "s1", node_id: "gateway", title: "Fix limits nudge", name: "", directory: "/work/agentpack", folder_id: "f-agentpack", harness: "claude", model: "claude-opus-5-5", turns: 2, input_tokens: 10, output_tokens: 961_000, cache_read_tokens: 0, cache_write_tokens: 0, cost_micros: 1_500_000, started_ms: Date.parse("2026-11-16T09:00:00Z"), last_event_ms: Date.parse("2026-11-16T11:00:00Z") },
    { id: "s2", node_id: "peer-1", title: "Release checks", name: "", directory: "/srv/codemode", folder_id: "f-codemode", harness: "codex", model: "gpt-6.1-sol", turns: 2, input_tokens: 10, output_tokens: 700_000, cache_read_tokens: 0, cache_write_tokens: 0, cost_micros: -1, started_ms: Date.parse("2026-11-17T09:00:00Z"), last_event_ms: Date.parse("2026-11-17T11:00:00Z") },
  ],
  samples: [],
}

async function open(page: Page, path: string) {
  await page.clock.setFixedTime(NOW)
  const requests = await mockAPI(page)
  await page.route("**/api/nodes", (route) => route.fulfill({ json: [{ id: "peer-1", name: "oracle-vm", online: true }, { id: "peer-2", name: "build-server", online: true }, { id: "peer-3", name: "asleep", online: false }] }))
  await page.route("**/api/usage?**", (route) => route.fulfill({ json: usage }))
  await page.goto(path)
  return requests
}

const total = (page: Page) => page.getByRole("region", { name: "Usage" })

test("a bar names its day and the range word steps week, month, day", async ({ page }) => {
  await open(page, "/system#usage")
  await expect(total(page)).toContainText("1.7M")
  await page.getByRole("button", { name: /^Tuesday, Nov 17: 700K tokens/ }).focus()
  // Scrubbing: the number and the rows read that day.
  await expect(total(page)).toContainText("700Koutput tokens")
  await expect(total(page)).toContainText("Tuesday, Nov 17")
  await expect(page.getByRole("list", { name: "CLIs" }).getByRole("listitem").filter({ hasText: "Codex" })).toContainText("100%")

  // The day is the only scope while scrubbing; a second click on the bar gives the range back.
  await expect(page.getByRole("button", { name: /^Range:/ })).toHaveCount(0)
  const bar = page.getByRole("button", { name: /^Tuesday, Nov 17/ })
  await bar.click()
  await bar.click()
  await page.getByRole("button", { name: "Range: this week. Show month" }).click()
  await expect(page).toHaveURL(/range=month/)
  await page.getByRole("button", { name: "Range: this month. Show day" }).click()
  await expect(page).toHaveURL(/range=day/)
})

test("old Limits and drill-down links open Usage and do not read projects", async ({ page }) => {
  const requests = await open(page, "/usage/agent/codex")
  await expect(page).toHaveURL(/\/system#usage$/)
  await expect(total(page)).toContainText("1.7M")
  await page.goto("/usage/limits")
  await expect(page).toHaveURL(/\/system#usage$/)
  expect(requests.filter((request) => request.path === "/api/projects")).toEqual([])
})
