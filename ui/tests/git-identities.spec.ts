import { expect, test } from "@playwright/test"
import { mockAPI, projectRow, session } from "./helpers"

test.use({ viewport: { width: 390, height: 844 } })

test("Vault signs in to GitHub and a project can set who commits", async ({ page }) => {
  const directory = session.directory
  const remote = "github.com/acme/api"
  const login = "/api/git-identities/github/login"
  const author = { id: "work", label: "Work", name: "Avery Owner", email: "avery@example.com", uses: 0 }
  let signedIn = false

  await page.clock.install()
  await mockAPI(page)
  await page.route("**/api/agents/shared", (route) => route.fulfill({ json: { agents: [] } }))
  await page.route("**/api/projects", (route) => route.fulfill({ json: [projectRow(directory)] }))
  await page.route("**/api/git-identities", (route) =>
    route.fulfill({ json: { identities: [author], bindings: [] } }),
  )
  const waiting = { id: "step", state: "waiting", url: "https://github.com/login/device", code: "WXYZ-1234" }
  await page.route(`**${login}`, (route) => route.fulfill({ json: waiting }))
  await page.route(`**${login}/step`, (route) =>
    route.fulfill({ json: signedIn ? { id: "step", state: "done" } : waiting }),
  )
  await page.route(`**${login}/step/profile`, (route) => route.fulfill({
    json: { login: "avery", name: author.name, emails: [author.email], noreply: "avery@users.noreply.github.com", private: false },
  }))
  await page.route((url) => url.pathname === "/api/git-identity", (route) =>
    route.fulfill({ json: { remote, via: "machine" } }),
  )
  await page.route("**/api/git-identity-bindings", (route) => route.fulfill({ json: {} }))

  await page.goto("/settings/connections", { waitUntil: "commit" })
  const add = page.getByRole("region", { name: "Vault" }).getByRole("button", { name: "Add", exact: true })
  await expect(add).toBeVisible()
  await add.press("Enter")
  await page.getByRole("menuitem", { name: "Git identity…" }).click()
  const sheet = page.getByRole("dialog", { name: "Add git identity" })
  await expect(sheet.getByRole("switch", { name: "read:packages" })).toBeChecked()
  await sheet.getByRole("switch", { name: "workflow" }).click()
  await sheet.getByRole("textbox", { name: "Other scopes" }).fill("admin:org")
  const initialPoll = page.waitForResponse((response) => new URL(response.url()).pathname === `${login}/step`)
  const started = page.waitForRequest((request) => new URL(request.url()).pathname === login && request.method() === "POST")
  await sheet.getByRole("button", { name: "Sign in with GitHub" }).press("Enter")
  expect((await started).postDataJSON()).toEqual({ method: "browser", scopes: ["read:packages", "workflow", "admin:org"] })
  await initialPoll
  await expect(sheet.getByRole("switch", { name: "workflow" })).toBeHidden()
  await Promise.all([
    expect(sheet.getByText(waiting.code)).toBeVisible(),
    expect(sheet.getByRole("button", { name: "Copy code" })).toBeVisible(),
  ])

  signedIn = true
  await page.clock.fastForward(2_001)
  await Promise.all([
    expect(sheet.getByRole("textbox", { name: "Author name" })).toHaveValue(author.name),
    expect(sheet.getByRole("combobox", { name: "Email" })).toContainText(author.email),
    expect(sheet.getByRole("button", { name: "Create identity" })).toBeEnabled(),
  ])

  await page.goto(`/sessions/project/local/${encodeURIComponent(directory)}`, { waitUntil: "commit" })
  const picker = page.getByRole("combobox", { name: "Commits as" })
  await expect(picker).toBeVisible()
  await picker.press("ArrowDown")
  const bind = page.waitForRequest((request) => new URL(request.url()).pathname === "/api/git-identity-bindings")
  await page.getByRole("option", { name: /^Work/ }).press("Enter")
  const request = await bind
  expect(request.method()).toBe("PUT")
  expect(request.postDataJSON()).toEqual({ path: directory, scope: "repo", identity: author.id })
})
