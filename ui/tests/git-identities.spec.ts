import { expect, test } from "@playwright/test"
import { mockAPI, projectRow, session } from "./helpers"

test.use({ viewport: { width: 390, height: 844 }, permissions: ["clipboard-read", "clipboard-write"] })

test("Vault signs in to GitHub and a project can set who commits", async ({ page }) => {
  const directory = session.directory
  const remote = "github.com/acme/api"
  const login = "/api/git-identities/github/login"
  const author = { id: "work", label: "Work", name: "Avery Owner", email: "avery@example.com", uses: 0 }
  let signedIn = false
  let bound = false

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
    route.fulfill({ json: bound ? { remote, via: "repo", identity: author.id, target: remote } : { remote, via: "machine" } }),
  )
  await page.route("**/api/git-identity-bindings", (route) => {
    bound = route.request().method() === "PUT"
    return route.fulfill({ json: {} })
  })

  await page.goto("/settings/connections", { waitUntil: "commit" })
  const add = page.getByRole("button", { name: "Add identity…" })
  await expect(add).toBeVisible()
  await add.press("Enter")
  const sheet = page.getByRole("dialog", { name: "Add git identity" })
  const initialPoll = page.waitForResponse((response) => new URL(response.url()).pathname === `${login}/step`)
  await sheet.getByRole("button", { name: "Sign in with GitHub" }).press("Enter")
  await initialPoll
  await expect(sheet.getByText(waiting.code)).toBeVisible()
  await sheet.getByRole("button", { name: "Copy code" }).press("Enter")
  await expect(sheet.getByRole("button", { name: "Copied" })).toBeVisible()
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(waiting.code)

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
  await expect(picker).toContainText(author.label)
})
