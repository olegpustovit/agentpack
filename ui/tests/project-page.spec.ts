import { expect, test } from "@playwright/test"
import { mockAPI, projectRow, session } from "./helpers"

const directory = session.directory
const projectURL = `/sessions/project/local/${encodeURIComponent(directory)}`
const installed = { module: "github.com/acme/docs-local", name: "Docs Local", kind: "skill", commit: "abcd1234", direct: true }
const library = { module: "github.com/acme/docs-library", name: "Docs Library", kind: "plugin", commit: "abcd1234", id: "library" }
const plugin = { kind: "plugin", name: "Docs Catalog", source: "Plugins", spec: "github.com/acme/docs-catalog" }
const server = { name: "docs-remote", url: "https://example.com/mcp", type: "http" }
const mcp = { kind: "mcp", name: "Docs Remote", source: "Servers", server }
const searchName = "Add a package or MCP server"

test("project search finds installed, mesh-pinned and catalog items and installs them in place", async ({ page }) => {
  await page.clock.install()
  const requests = await mockAPI(page)
  const packages: unknown[] = [installed]
  const servers: unknown[] = []
  let releaseInstall!: () => void
  const installResponse = new Promise<void>((resolve) => { releaseInstall = resolve })
  await page.route("**/api/projects", (route) => route.fulfill({ json: [projectRow(directory, [], { packages, mcp: servers })] }))
  await page.route("**/api/library/packages", (route) => route.fulfill({ json: [library] }))
  await page.route((url) => url.pathname === "/api/library/catalog", (route) => {
    const items = new URL(route.request().url()).searchParams.get("q") === "docs" ? [plugin, mcp] : []
    return route.fulfill({ json: { items, sources: [] } })
  })
  await page.route("**/api/packages", async (route) => {
    if (route.request().method() !== "POST") return route.fallback()
    const spec = route.request().postDataJSON().spec
    if (spec.startsWith(library.module)) await installResponse
    packages.push({ ...installed, module: spec.split("@")[0], name: spec === plugin.spec ? plugin.name : library.name })
    return route.fallback()
  })
  await page.route("**/api/mcp/servers", (route) => {
    servers.push({ ...server, launcher: "remote" })
    return route.fallback()
  })
  await page.goto(projectURL)
  await page.getByRole("searchbox", { name: searchName }).fill("docs")
  await page.clock.fastForward(310)
  const results = page.getByRole("region", { name: "Results" })
  const packageList = page.getByRole("region", { name: "Packages" })
  await expect(packageList.getByText("Installed", { exact: true })).toBeVisible()
  try {
    await results.getByRole("button", { name: "Install Docs Library" }).click()
    await expect(packageList.getByText("Docs Library", { exact: true })).toHaveAttribute("data-pending", "true")
    await expect(packageList.locator('[data-slot="thread-working"]')).toContainText("Installing Docs Library")
  } finally {
    releaseInstall()
  }
  await expect(packageList.getByRole("button", { name: "Remove Docs Library" })).toBeAttached()
  await results.getByRole("button", { name: "Install Docs Catalog" }).click()
  await expect(packageList.getByRole("button", { name: "Remove Docs Catalog" })).toBeAttached()
  await results.getByRole("button", { name: "Install Docs Remote" }).click()
  await expect(packageList.getByRole("switch", { name: "Use docs-remote" })).toBeChecked()
  expect(requests.filter((request) => request.method === "POST").map(({ path, body }) => [path, body])).toEqual([
    ["/api/packages", { directory, spec: `${library.module}@${library.commit}`, restart: true }],
    ["/api/packages", { directory, spec: plugin.spec, restart: true }],
    ["/api/mcp/servers", { directory, ...server, restart: true }],
  ])
})

test("a catalog outage leaves installed results and pasted GitHub installs available", async ({ page }) => {
  const requests = await mockAPI(page)
  await page.route("**/api/projects", (route) => route.fulfill({ json: [projectRow(directory, [], { packages: [installed] })] }))
  await page.route((url) => url.pathname === "/api/library/catalog", (route) => route.fulfill({ json: {
    items: [], sources: [{ name: "Plugins", count: 0, error: "Offline" }],
  } }))
  await page.goto(projectURL)
  const search = page.getByRole("searchbox", { name: searchName })
  await search.fill("docs")
  await expect(page.getByText("Couldn't reach Plugins. Offline")).toBeVisible()
  await expect(page.getByRole("region", { name: "Packages" }).getByText("Docs Local")).toBeVisible()
  await search.fill("https://github.com/acme/pasted")
  await page.getByRole("button", { name: "Install acme/pasted" }).click()
  await expect(search).toHaveValue("")
  await expect.poll(() => requests.find(({ method, path }) => method === "POST" && path === "/api/packages")?.body)
    .toEqual({ directory, spec: "github.com/acme/pasted", restart: true })
})

test("a pasted MCP URL can be named before install and renamed in Edit", async ({ page }) => {
  const requests = await mockAPI(page, { fleet: true })
  let projectServer: { name: string; url: string; type: string } | undefined
  await page.route((url) => url.pathname === "/api/projects", (route) => route.fulfill({
    json: [projectRow(directory, [], { mcp: projectServer ? [{ ...projectServer, transport: projectServer.type, launcher: "remote", source: "manifest" }] : [] })],
  }))
  await page.route((url) => url.pathname === "/api/mcp/servers", (route) => {
    projectServer = route.request().postDataJSON()
    return route.fallback()
  })
  let outdated = true
  const edits: unknown[] = []
  await page.route((url) => url.pathname === "/api/projects/settings", (route) => {
    const body = route.request().postDataJSON()
    edits.push(body)
    if (outdated) return route.fulfill({ status: 400, body: "invalid request" })
    projectServer = body.servers[0]
    return route.fulfill({ status: 204 })
  })

  await page.goto(projectURL.replace("/local/", "/peer-1/"))
  const search = page.getByRole("searchbox", { name: searchName })
  const url = "https://docs.example.com/mcp"
  await search.fill(url)
  const results = page.getByRole("region", { name: "Results" })
  const name = results.getByRole("textbox", { name: "Server name" })
  await expect(name).not.toHaveValue("")
  await name.fill("team-docs")
  await results.getByRole("button", { name: "Install team-docs" }).click()
  await expect(search).toHaveValue("")
  await expect.poll(() => requests.find(({ method, path }) => method === "POST" && path === "/api/mcp/servers")?.body)
    .toEqual({ directory, name: "team-docs", url, type: "http", restart: true })

  await page.getByRole("button", { name: "Edit team-docs" }).click()
  const edit = page.getByRole("form", { name: "Edit team-docs" })
  const nextURL = "https://docs.example.com/v2/mcp"
  await edit.getByRole("textbox", { name: "Name", exact: true }).fill("handbook")
  await edit.getByRole("textbox", { name: "URL" }).fill(nextURL)
  await edit.getByRole("combobox", { name: "Transport" }).click()
  await page.getByRole("option", { name: "Server-Sent Events" }).click()
  await edit.getByRole("button", { name: "Save" }).click()
  const activity = page.locator('[data-slot="activity"]')
  await expect(activity).toContainText("Update agentpack on Build server to rename servers")
  outdated = false
  await activity.getByRole("button", { name: "Retry" }).click()
  await expect(page.getByRole("button", { name: "Edit handbook" })).toBeAttached()
  expect(edits.at(-1)).toMatchObject({
    directory, rename_mcp: { "team-docs": "handbook" }, servers: [{ name: "handbook", url: nextURL, type: "sse" }],
  })
})

test("a project package can be removed and reinstalled from Activity", async ({ page }) => {
  const requests = await mockAPI(page)
  let present = true
  let releaseRemove!: () => void
  const removeResponse = new Promise<void>((resolve) => { releaseRemove = resolve })
  await page.route("**/api/projects", (route) => route.fulfill({ json: [projectRow(directory, [], { packages: present ? [installed] : [] })] }))
  await page.route("**/api/packages", async (route) => {
    const method = route.request().method()
    if (method === "DELETE") await removeResponse
    if (method === "DELETE" || method === "POST") present = method === "POST"
    return route.fallback()
  })
  await page.goto(projectURL)
  const remove = page.getByRole("button", { name: "Remove Docs Local" })
  try {
    await remove.click()
    await expect(remove).toHaveCount(0)
    await expect(page.getByText("Removing Docs Local", { exact: true })).toBeVisible()
  } finally {
    releaseRemove()
  }
  await expect(page.getByText("Removed Docs Local from my-project", { exact: true })).toBeVisible()
  await page.getByRole("button", { name: "Undo", exact: true }).click()
  await expect(remove).toBeVisible()
  expect(requests.filter(({ method, path }) => method !== "GET" && path === "/api/packages")
    .map(({ method, body }) => [method, body])).toEqual([
    ["DELETE", { directory, module: installed.module }],
    ["POST", { directory, spec: `${installed.module}@${installed.commit}`, restart: true }],
  ])
})

test("an older peer shows an update message when package removal is unavailable", async ({ page }) => {
  await mockAPI(page, { fleet: true })
  await page.route((url) => url.pathname === "/api/projects", (route) =>
    route.fulfill({ json: [projectRow(directory, [], { packages: [installed] })] }))
  const statuses = [404, 405]
  await page.route((url) => url.pathname === "/api/packages" && url.searchParams.get("node") === "peer-1", (route) => {
    if (route.request().method() !== "DELETE") return route.fallback()
    const status = statuses.shift()
    return route.fulfill({ status, body: status === 404 ? "404 page not found" : "Method Not Allowed" })
  })
  await page.goto(`/sessions/project/peer-1/${encodeURIComponent(directory)}`)
  const remove = page.getByRole("button", { name: "Remove Docs Local" })
  for (const status of [404, 405]) {
    const response = page.waitForResponse((res) => res.request().method() === "DELETE" && res.status() === status)
    await remove.click()
    await response
    await expect(page.getByText("Update agentpack on Build server to remove packages")).toBeVisible()
  }
})

test("project MCP Edit loads command settings and saves exact arguments", async ({ page }) => {
  const requests = await mockAPI(page, { fleet: true })
  await page.route((url) => url.pathname === "/api/projects", (route) => route.fulfill({
    json: [projectRow(directory, [], { mcp: [{ name: "tools", launcher: "command", source: "manifest" }] })],
  }))
  const reads: string[] = []
  await page.route((url) => url.pathname === "/api/projects/mcp-command", (route) => {
    reads.push(new URL(route.request().url()).searchParams.get("node") ?? "")
    return route.fulfill({ json: { name: "tools", command: "/opt/my tools/server", args: ["--stdio", "with spaces", ""], cwd: "/tmp/tools" } })
  })

  await page.goto(projectURL.replace("/local/", "/peer-1/"))
  await page.getByRole("button", { name: "Edit tools" }).click()
  const edit = page.getByRole("form", { name: "Edit tools" })
  await expect(edit.getByLabel("Command", { exact: true })).toHaveValue("/opt/my tools/server")
  const args = edit.getByRole("textbox", { name: /^Arguments/ })
  await expect(args).toHaveValue('["--stdio","with spaces",""]')
  await expect(edit.getByLabel("Working directory")).toHaveValue("/tmp/tools")
  await args.fill("[123]")
  await edit.getByRole("button", { name: "Save" }).click()
  await expect(edit.getByText("Enter arguments as a JSON array of strings.")).toBeVisible()
  expect(requests.some(({ method }) => method === "PUT")).toBe(false)
  await args.fill('["--stdio", "new path", ""]')
  await edit.getByLabel("Working directory").fill("")
  await edit.getByRole("button", { name: "Save" }).click()
  await expect.poll(() => requests.find(({ method, path }) => method === "PUT" && path === "/api/projects/settings")?.body)
    .toMatchObject({ directory, servers: [{ name: "tools", command: "/opt/my tools/server", args: ["--stdio", "new path", ""], cwd: "" }] })
  expect(reads).toEqual(["peer-1"])
})

test("project MCP row signs in a remote server", async ({ page }) => {
  await mockAPI(page)
  await page.route("**/api/projects", (route) => route.fulfill({ json: [projectRow(directory, [], {
    mcp: [{ name: "cloudflare", url: "https://mcp.cloudflare.com/mcp", launcher: "remote", transport: "http" }],
  })] }))
  await page.route("**/api/mcp/credentials", (route) => route.fulfill({ json: { credentials: [] } }))
  let login: Record<string, unknown> | undefined
  await page.route("**/api/mcp/logins", (route) => {
    if (route.request().method() !== "POST") return route.fallback()
    login = route.request().postDataJSON() as Record<string, unknown>
    return route.fulfill({ json: { login: "l1", authorize_url: "https://example.com/authorize" } })
  })
  await page.route("**/api/mcp/logins/l1", (route) => route.fulfill({ json: { status: "connected", credential_id: "c1" } }))
  await page.goto(projectURL)
  await page.getByRole("button", { name: "Sign in…" }).click()
  await page.getByRole("textbox", { name: "Workspace or account label" }).fill("Work")
  await page.getByRole("button", { name: "Continue to sign-in" }).click()
  await expect.poll(() => login).toMatchObject({ url: "https://mcp.cloudflare.com/mcp" })
  await expect(page.getByRole("button", { name: "Sign in…" })).toHaveCount(0)
})
test("repository checkouts support range removal and the pack chip resolves a conflict", async ({ page }) => {
  await mockAPI(page)
  const key = "github.com/acme/agentpack"
  const first = "/work/first"
  const second = "/work/second"
  const clone = "/work/clone"
  let checkouts = [
    { directory, kind: "main", branch: "main" },
    { directory: clone, kind: "clone", branch: "main" },
    { directory: first, kind: "worktree", branch: "feature-one", main: directory },
    { directory: second, kind: "worktree", branch: "feature-two", main: directory },
  ]
  let pack = { location: "agentpack", state: "conflict", added: 2, changed: 1, preview_digest: "initial" }
  await page.route((url) => url.pathname === "/api/projects", (route) => {
    const selected = new URL(route.request().url()).searchParams.get("directory") ?? checkouts[0]?.directory ?? directory
    return route.fulfill({ json: [projectRow(selected, [], {
      name: "Agentpack", key, project_origin: key, checkouts, pack, git: { branch: "main", head: "abc", dirty: 0 },
    })] })
  })
  await page.route("**/api/projects/checkouts", (route) => {
    const body = route.request().postDataJSON()
    expect(route.request().method()).toBe("DELETE")
    if (body.directories.includes(directory)) {
      expect(body).toEqual({ directories: [directory], force: false })
      checkouts = checkouts.filter((checkout) => checkout.directory !== directory)
      return route.fulfill({ json: { results: [{ directory, forgotten: true }] } })
    }
    if (!body.force) {
      expect(body).toEqual({ directories: [first, second], force: false })
      checkouts = checkouts.filter((checkout) => checkout.directory !== first)
      return route.fulfill({ json: { results: [{ directory: first, removed: true }, { directory: second, error: "dirty" }] } })
    }
    expect(body).toEqual({ directories: [second], force: true })
    checkouts = checkouts.filter((checkout) => checkout.directory !== second)
    return route.fulfill({ json: { results: [{ directory: second, removed: true }] } })
  })
  await page.route("**/api/projects/pack", (route) => {
    const body = route.request().postDataJSON()
    expect(body).toEqual({ key, directory, action: pack.state === "conflict" ? "fold_again" : "eject", preview_digest: pack.preview_digest })
    pack = pack.state === "conflict" ? { ...pack, state: "folded", preview_digest: "folded" } : { ...pack, location: "repo", state: "ejected" }
    return route.fulfill({ json: { pack } })
  })
  await page.goto(projectURL)
  const list = page.getByRole("group", { name: "Project checkouts" })
  await list.getByRole("button", { name: /^feature-one/ }).click({ modifiers: ["ControlOrMeta"] })
  const last = list.getByRole("button", { name: /^feature-two/ })
  await last.click({ modifiers: ["Shift"] })
  await expect(last).toHaveAttribute("aria-pressed", "true")
  await last.press("Backspace")
  const removal = page.getByRole("alertdialog", { name: "Remove 1 worktree?" })
  await expect(removal.getByText(/uncommitted changes/)).toBeVisible()
  await removal.getByRole("button", { name: "Remove", exact: true }).click()
  await expect(list.getByRole("button", { name: /feature-/ })).toHaveCount(0)

  await expect(page.getByRole("button", { name: "Conflict", exact: true })).toBeVisible()
  const conflict = page.getByRole("alert").filter({ hasText: "2 added, 1 changed" })
  await expect(conflict.getByRole("button", { name: "Use the repo's" })).toBeVisible()
  await conflict.getByRole("button", { name: "Fold again" }).click()
  await page.getByRole("alertdialog").getByRole("button", { name: "Fold", exact: true }).click()
  await page.getByRole("button", { name: "In agentpack", exact: true }).click()
  await page.getByRole("menuitem", { name: "Eject to repo…" }).click()
  await expect(page.getByRole("button", { name: "In repo", exact: true })).toBeVisible()
  const projectCheckouts = page.getByRole("group", { name: "Project checkouts" })
  await projectCheckouts.getByRole("button", { name: directory + " main", exact: true }).click({ button: "right" })
  await page.getByRole("menuitem", { name: "Forget…" }).click()
  await expect(page.getByText(`Gateway machine · ${clone}`, { exact: true })).toBeVisible()
  await expect(projectCheckouts).toBeHidden()
})
