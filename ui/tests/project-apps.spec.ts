import { expect, test } from "@playwright/test"
import { defaultProjectApps, mockAPI, projectRow, routeProjectApps, session } from "./helpers"

const directory = session.directory
const projectURL = `/sessions/project/local/${encodeURIComponent(directory)}`

test("apps switch, open, logs stream, add form, env bind and worktree stop", async ({ page }) => {
  await page.clock.install()
  const store = defaultProjectApps(directory)
  await mockAPI(page)
  await routeProjectApps(page, store)
  await page.route("**/api/projects", (route) => route.fulfill({ json: [projectRow(directory, [{ harness: "claude" }])] }))

  await page.goto(projectURL)
  await expect(page.getByRole("region", { name: "Apps" })).toBeVisible()
  await page.getByRole("switch", { name: "Run web" }).click()
  await expect(page.getByRole("switch", { name: "Run web" })).toHaveAttribute("aria-checked", "true")
  await expect(page.getByRole("region", { name: "Apps" })).toContainText("localhost:4000")

  await page.getByRole("button", { name: "Logs of web", exact: true }).click()
  await expect(page.getByRole("region", { name: "Logs of web" })).toContainText("Run: bun run dev")
  await expect(page.getByRole("region", { name: "Logs of web" })).toContainText("Ready on port 4000")

  await page.getByRole("button", { name: "Add app" }).click()
  await page.getByRole("form", { name: "Add app" }).getByLabel("Name").fill("api")
  await page.getByRole("form", { name: "Add app" }).getByLabel("Run").fill("bun run api")
  await page.getByRole("form", { name: "Add app" }).getByRole("button", { name: "Add" }).click()
  await expect(page.getByRole("switch", { name: "Run api" })).toBeVisible()

  await page.getByLabel("Set API_KEY").click()
  await page.getByRole("menuitem", { name: "From OpenAI" }).click()
  await expect(page.getByText("set", { exact: true })).toBeVisible()

  await page.getByRole("button", { name: "Stop web on feature" }).click()
  await expect(page.getByRole("button", { name: "Stop web on feature" })).toHaveCount(0)
})

test("apps on an older peer read Needs update", async ({ page }) => {
  const store = { ...defaultProjectApps(directory), missing: true }
  await mockAPI(page)
  await routeProjectApps(page, store)
  await page.route("**/api/projects", (route) => route.fulfill({ json: [projectRow(directory)] }))
  await page.goto(projectURL)
  await expect(page.getByRole("region", { name: "Apps" })).toContainText("Needs update")
})
