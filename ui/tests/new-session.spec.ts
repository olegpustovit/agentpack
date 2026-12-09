import { expect, test } from "@playwright/test"
import { mockAPI, newChatPicker, pickNewChatProject, projectRow, session, setNewChatTransport } from "./helpers"

test.beforeEach(async ({ page }) => {
  await mockAPI(page)
})

test("one field accepts home and absolute paths, and both back controls restore project search", async ({ page }) => {
  await page.goto("/sessions?new=1")
  await newChatPicker(page, "Project").click()
  const search = page.getByRole("textbox", { name: "Filter project" })
  const path = page.getByRole("textbox", { name: "Folder path" })
  await search.pressSequentially("~/")
  await expect(path).toHaveValue("~/")
  await path.press("Escape")
  await expect(search).toBeFocused()
  await search.press("/")
  await expect(path).toHaveValue("/")
  await page.getByRole("button", { name: "‹ Projects" }).click()
  await expect(search).toBeFocused()
  await expect(search).toBeVisible()
})

test.describe("projects on two machines", () => {
  test.beforeEach(async ({ page }) => {
    await page.route("**/api/nodes", (route) => route.fulfill({ json: [{ id: "birch", name: "Birch", online: true }] }))
    await page.route((url) => url.pathname === "/api/projects", (route) => {
      const peer = new URL(route.request().url()).searchParams.get("node") === "birch"
      return route.fulfill({ json: peer
        ? [projectRow("/srv/site", [{ harness: "claude" }]), projectRow("/srv/docs")]
        : [projectRow("/work/site", [{ harness: "claude" }]), projectRow("/work/tools")] })
    })
  })

  test("choosing a browsing machine preserves the selected project target", async ({ page }) => {
    await page.goto("/sessions?new=1&machine=birch")
    const machine = newChatPicker(page, "Machine")
    await expect(machine).toHaveAccessibleName("Machine: Birch")
    await newChatPicker(page, "Project").click()
    await page.getByRole("button", { name: "Browse folders…" }).click()
    const path = page.getByRole("textbox", { name: "Folder path" })
    await expect(path).toBeFocused()
    await page.getByRole("button", { name: "on Gateway machine" }).click()
    await expect(page.getByText("Gateway machine · /home/viewer", { exact: true })).toBeVisible()
    await path.press("Escape")
    await expect(page.getByRole("textbox", { name: "Filter project" })).toBeFocused()
    await page.keyboard.press("Escape")
    await expect(machine).toHaveAccessibleName("Machine: Birch")
  })

})

test("launch names follow the task, terminal and in-place resume states", async ({ page }) => {
  await page.route("**/api/agent-sessions**", (route) => route.fulfill({
    json: { sessions: [{ id: "native-1", title: "Review logs", cwd: "/work/previous" }] },
  }))
  await page.goto("/sessions?new=1")
  const sheet = page.getByRole("form", { name: "New chat" })
  const action = (name: string) => sheet.getByRole("button", { name, exact: true })
  const first = sheet.getByRole("textbox", { name: "First message" })
  await expect(action("Start")).toBeDisabled()
  await first.fill("Keep the draft")
  await expect(action("Start")).toBeEnabled()
  await setNewChatTransport(page, "terminal")
  await expect(action("Open terminal")).toBeEnabled()
  await setNewChatTransport(page, "chat")
  await expect(first).toHaveValue("Keep the draft")
  await first.clear()
  await sheet.getByRole("button", { name: "Resume", exact: true }).click()
  await expect(action("Resume")).toHaveCount(0)
  await action("Review logs").click()
  await expect(action("Resume")).toBeEnabled()
  await sheet.getByRole("textbox", { name: "Message to send after resuming" }).fill("Keep the draft")
  await expect(action("Resume and send")).toBeEnabled()
  await action("Start fresh instead").click()
  await expect(first).toHaveValue("Keep the draft")
  await expect(action("Start")).toBeEnabled()
})

test("composer offers snapshot model, reasoning, and agent slash commands while preserving Cmd/Ctrl+Enter and IME", async ({ page }) => {
  const snapshotQueries: URLSearchParams[] = []
  const starts: unknown[] = []
  await page.route("**/api/agent-snapshot**", (route) => {
    snapshotQueries.push(new URL(route.request().url()).searchParams)
    return route.fulfill({
      json: {
        config: {
          configOptions: [
            {
              type: "select",
              id: "model",
              name: "Model",
              category: "model",
              currentValue: "gpt-5.4",
              options: [
                { value: "gpt-5.4", name: "GPT-5.4" },
                { value: "gpt-5.3-codex", name: "GPT-5.3 Codex" },
                { value: "legacy", name: "Legacy", disabledReason: "Plan limit" },
              ],
            },
            {
              type: "select",
              id: "reasoning_effort",
              name: "Reasoning",
              category: "thought_level",
              currentValue: "medium",
              options: [
                { value: "low", name: "Low" },
                { value: "medium", name: "Medium" },
                { value: "high", name: "High" },
              ],
            },
          ],
        },
        commands: {
          availableCommands: [
            { name: "goal", description: "Active chat goal" },
            { name: "fork", description: "Active chat fork" },
            { name: "terminal", description: "Active chat terminal" },
            { name: "compact", description: "Active chat compact" },
            { name: "review", description: "Review changes", input: { hint: "scope" } },
            { name: "agentpack-bundle:ponytail", description: "Least new code" },
          ],
        },
      },
    })
  })
  await page.route(/\/api\/sessions(\?.*)?$/, (route) => {
    if (route.request().method() !== "POST") return route.fallback()
    starts.push(route.request().postDataJSON())
    return route.fulfill({ json: { ...session, id: "created-chat", transport: "acp" } })
  })
  await page.goto("/sessions?new=1")
  const sheet = page.getByRole("form", { name: "New chat" })
  const model = sheet.locator('[data-slot="model-effort"]')
  await expect(model).toContainText("GPT-5.4")
  expect(snapshotQueries[0]?.get("model_fallback")).toBe("1")
  expect(snapshotQueries[0]?.get("definition_root")).toBe("/work/previous")
  await model.click()
  await page.getByRole("button", { name: "GPT-5.4", exact: true }).click()
  await expect(page.getByRole("menuitemradio", { name: /Legacy/ })).toBeDisabled()
  await page.getByRole("menuitemradio", { name: "GPT-5.3 Codex", exact: true }).click()
  const reasoning = page.getByRole("slider", { name: "Reasoning" })
  if (!await reasoning.isVisible()) await model.click()
  await reasoning.press("End")
  await expect(model).toContainText("high")
  await page.keyboard.press("Escape")

  const first = sheet.getByRole("textbox", { name: "First message" })
  await first.click()
  await first.pressSequentially("/")
  const hints = sheet.locator('[data-slot="composer-hints"]')
  await expect(hints).toBeVisible()
  await expect(hints).toContainText("/review")
  await expect(hints).toContainText("/agentpack-bundle:ponytail")
  for (const blocked of ["/goal", "/fork", "/terminal", "/compact"]) {
    await expect(hints).not.toContainText(blocked)
  }
  await first.press("Escape")
  await expect(hints).toHaveCount(0)
  await expect(sheet).toBeVisible()

  await first.fill("Check ")
  await first.pressSequentially("/")
  await expect(hints).toBeVisible()
  await first.press("ArrowDown")
  await first.press("Tab")
  await expect(first).toHaveValue("Check /agentpack-bundle:ponytail ")
  await expect(sheet.locator("mark[data-command]")).toHaveText("/agentpack-bundle:ponytail")

  // Composing IME keys must not pick hints or submit the sheet.
  await first.fill("Check /agentpack-bundle:ponytail /re")
  await expect(hints).toBeVisible()
  await first.evaluate((element) => {
    element.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", ctrlKey: true, isComposing: true, bubbles: true, cancelable: true }))
  })
  expect(starts).toHaveLength(0)

  // Ctrl+Enter submits even while slash hints are open.
  await first.press("Control+Enter")
  await expect.poll(() => starts).toHaveLength(1)
  expect(starts[0]).toMatchObject({
    directory: "/work/previous",
    harness: "codex",
    mode: "default",
    transport: "acp",
    config: { model: "gpt-5.3-codex", reasoning_effort: "high" },
    first_message: "Check /agentpack-bundle:ponytail /re",
  })
})

test("images attach to the first message, and an older machine says Needs update", async ({ page }) => {
  const starts: { first_images?: Record<string, unknown>[] }[] = []
  let answer = { status: 404, body: "not found" }
  await page.route(/\/api\/sessions(\?.*)?$/, (route) => {
    if (route.request().method() !== "POST") return route.fallback()
    starts.push(route.request().postDataJSON())
    return route.fulfill(answer)
  })
  await page.goto("/sessions?new=1")
  const sheet = page.getByRole("form", { name: "New chat" })
  const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==", "base64")
  const attach = () => sheet.locator('input[type="file"]').setInputFiles({ name: "shot.png", mimeType: "image/png", buffer: png })
  const row = sheet.getByText("Image attached · shot.png")
  const send = sheet.getByRole("button", { name: "Start" })
  await expect(sheet.getByRole("button", { name: "Attach files" })).toBeEnabled()
  await attach()
  await expect(row).toBeVisible()
  await expect(sheet.locator("img[src^='blob:']")).toBeVisible()
  await send.click()
  const thread = page.getByLabel("Conversation", { exact: true })
  await expect(thread).toContainText("Needs update")
  await expect(thread.getByRole("img", { name: "shot.png" })).toBeVisible()
  expect(starts[0]?.first_images).toEqual([{ name: "shot.png", width: 1, height: 1, data: png.toString("base64") }])

  answer = { status: 422, body: "Could not prepare chat" }
  await thread.getByRole("button", { name: "Retry" }).click()
  await expect(thread).toContainText("Could not prepare chat")
  expect(starts).toHaveLength(2)
  expect(starts[1]?.first_images).toEqual(starts[0]?.first_images)

})

test("a reload during a claim replays the first message and attachment with the same ID", async ({ page }) => {
  const starts: Record<string, unknown>[] = []
  let release!: () => void
  const firstClaim = new Promise<void>((resolve) => { release = resolve })
  await page.route(/\/api\/sessions(\?.*)?$/, async (route) => {
    if (route.request().method() !== "POST") return route.fallback()
    const body = route.request().postDataJSON()
    starts.push(body)
    if (starts.length === 1) {
      await firstClaim
      return route.abort().catch(() => undefined)
    }
    await route.fulfill({ json: { ...session, id: body.id, transport: "acp", conversation_state: "starting" } })
  })
  await page.goto("/sessions?new=1")
  const sheet = page.getByRole("form", { name: "New chat" })
  await sheet.getByRole("textbox", { name: "First message" }).fill("Review the repro")
  await sheet.locator('input[type="file"]').setInputFiles({ name: "repro.txt", mimeType: "text/plain", buffer: Buffer.from("example") })
  try {
    await sheet.getByRole("button", { name: "Start", exact: true }).click()
    await expect.poll(() => starts).toHaveLength(1)
    await expect(page).toHaveURL("/sessions/local/" + starts[0]?.id)
    await page.reload()
    await expect.poll(() => starts).toHaveLength(2)
    expect(starts[1]).toEqual(starts[0])
    expect(starts[1]).toMatchObject({ first_message: "Review the repro", first_images: [{ name: "repro.txt", data: "ZXhhbXBsZQ==" }] })
  } finally {
    release()
  }
})

test("model and reasoning options stay scoped to machine, project, agent, and mode, and hide in terminal", async ({ page }) => {
  const starts: unknown[] = []
  await page.route("**/api/nodes", (route) => route.fulfill({ json: [{ id: "birch", name: "Birch", online: true }] }))
  await page.route((url) => url.pathname === "/api/projects", (route) => {
    const peer = new URL(route.request().url()).searchParams.get("node") === "birch"
    return route.fulfill({
      json: peer
        ? [projectRow("/srv/alpha", [{ harness: "codex" }], { last_used: "2026-10-26T10:30:00Z" })]
        : [
            projectRow("/work/alpha", [{ harness: "codex" }], {
              last_used: "2026-10-27T10:30:00Z",
              modes: [
                { name: "default", off_packages: [], partial_packages: [], off_mcp: [] },
                { name: "review", off_packages: [], partial_packages: [], off_mcp: [] },
              ],
            }),
            projectRow("/work/beta", [{ harness: "codex" }], { last_used: "2026-10-25T10:30:00Z" }),
          ],
    })
  })
  await page.route("**/api/agent-snapshot**", (route) => {
    const q = new URL(route.request().url()).searchParams
    const key = `${q.get("owner")}|${q.get("definition_root")}|${q.get("harness")}|${q.get("mode")}`
    if (q.get("harness") === "claude") {
      return route.fulfill({
        json: {
          config: {
            configOptions: [
              { type: "select", id: "model", category: "model", currentValue: "sonnet", options: [{ value: "sonnet", name: "Sonnet" }, { value: "opus", name: "Opus" }] },
            ],
          },
        },
      })
    }
    const label = key.includes("review") ? "GPT-5.4 Review" : key.includes("beta") ? "GPT-5.4 Beta" : key.includes("birch") ? "GPT-5.4 Birch" : "GPT-5.4 Local"
    return route.fulfill({
      json: {
        config: {
          configOptions: [
            { type: "select", id: "model", category: "model", currentValue: "default-model", options: [{ value: "default-model", name: label }, { value: "alt-model", name: "Alt Model" }] },
            { type: "select", id: "effort", category: "thought_level", currentValue: "medium", options: [{ value: "medium", name: "Medium" }, { value: "high", name: "High" }] },
          ],
        },
      },
    })
  })
  await page.route(/\/api\/sessions(\?.*)?$/, (route) => {
    if (route.request().method() !== "POST") return route.fallback()
    starts.push(route.request().postDataJSON())
    return route.fulfill({ json: { ...session, id: "created-term", transport: "terminal" } })
  })
  await page.goto("/sessions?new=1")
  const sheet = page.getByRole("form", { name: "New chat" })
  const config = sheet.locator('[data-slot="model-effort"]')
  await expect(config).toHaveAccessibleName("GPT-5.4 Local, Medium effort")
  await config.click()
  await page.locator('[data-ui="composer.model"]').click()
  await page.getByRole("menuitemradio", { name: "Alt Model", exact: true }).click()
  await page.getByRole("slider").press("End")
  await page.keyboard.press("Escape")
  await expect(config).toHaveAccessibleName("Alt Model, High effort")

  await sheet.getByRole("button", { name: /^Mode:/ }).click()
  await page.getByRole("button", { name: "review", exact: true }).click()
  await expect(config).toHaveAccessibleName("GPT-5.4 Review, Medium effort")

  await newChatPicker(page, "Agent").click()
  await page.getByRole("button", { name: "Claude", exact: true }).click()
  await expect(config).toHaveAccessibleName("Sonnet")
  await newChatPicker(page, "Agent").click()
  await page.getByRole("button", { name: "Codex", exact: true }).click()
  await sheet.getByRole("button", { name: /^Mode:/ }).click()
  await page.getByRole("button", { name: "Default mode", exact: true }).click()
  await expect(config).toHaveAccessibleName("Alt Model, High effort")

  await newChatPicker(page, "Machine").click()
  await page.getByRole("button", { name: "Birch", exact: true }).click()
  await expect(config).toHaveAccessibleName("GPT-5.4 Birch, Medium effort")
  await pickNewChatProject(page, /beta/)
  await expect(config).toHaveAccessibleName("GPT-5.4 Beta, Medium effort")

  await setNewChatTransport(page, "terminal")
  await expect(config).toHaveCount(0)
  await sheet.getByRole("button", { name: "Open terminal", exact: true }).click()
  await expect.poll(() => starts).toHaveLength(1)
  expect(starts[0]).toMatchObject({ transport: "terminal" })
  expect(starts[0]).not.toHaveProperty("model")
  expect(starts[0]).not.toHaveProperty("effort")
  expect(starts[0]).not.toHaveProperty("config")
})

test("composer loads and caches @ tracked file hints on demand, scopes by machine/project, and tolerates old peers", async ({ page }) => {
  const fileRequests: { node: string | null; directory: string | null }[] = []
  const starts: unknown[] = []
  await page.route("**/api/nodes", (route) => route.fulfill({ json: [
    { id: "birch", name: "Birch", online: true },
    { id: "legacy", name: "Legacy", online: true },
  ] }))
  await page.route((url) => url.pathname === "/api/projects", (route) => {
    const node = new URL(route.request().url()).searchParams.get("node")
    return route.fulfill({
      json: node === "birch"
        ? [projectRow("/srv/birch-app", [{ harness: "codex" }], { last_used: "2026-10-26T10:30:00Z" })]
        : node === "legacy"
          ? [projectRow("/srv/legacy-app", [{ harness: "codex" }], { last_used: "2026-10-25T10:30:00Z" })]
          : [projectRow("/work/local-app", [{ harness: "codex" }], { last_used: "2026-10-27T10:30:00Z" })],
    })
  })
  await page.route((url) => url.pathname === "/api/projects/files", (route) => {
    const q = new URL(route.request().url()).searchParams
    const node = q.get("node")
    const directory = q.get("directory")
    fileRequests.push({ node, directory })
    if (node === "legacy") return route.fulfill({ status: 404, body: "404 page not found\n" })
    if (node === "birch") return route.fulfill({ json: { files: ["cmd/birch/main.go", "docs/deploy.md"], truncated: false } })
    return route.fulfill({ json: { files: ["README.md", "src/app.ts", "src/api.ts"], truncated: false } })
  })
  await page.route(/\/api\/sessions(\?.*)?$/, (route) => {
    if (route.request().method() !== "POST") return route.fallback()
    starts.push(route.request().postDataJSON())
    return route.fulfill({ json: { ...session, id: "created-at", transport: "acp" } })
  })

  await page.goto("/sessions?new=1")
  const sheet = page.getByRole("form", { name: "New chat" })
  const first = sheet.getByRole("textbox", { name: "First message" })
  const hints = sheet.locator('[data-slot="composer-hints"]')

  // Opening the sheet and typing text without a leading/whitespace @ never queries project files.
  await first.click()
  await first.fill("Contact dev@example.com about ")
  expect(fileRequests).toHaveLength(0)

  // Typing @ queries once for the selected folder; further filtering reuses the cached list.
  await first.pressSequentially("@sr")
  await expect(hints).toBeVisible()
  await expect(hints).toContainText("Project files")
  await expect(hints).toContainText("@src/app.ts")
  await expect(hints).toContainText("@src/api.ts")
  await expect(hints).not.toContainText("README.md")
  expect(fileRequests).toEqual([{ node: null, directory: "/work/local-app" }])

  await first.press("ArrowDown")
  await page.clock.install()
  await page.clock.pauseAt(Date.now() + 1_000)
  await first.press("Tab")
  await expect(first).toHaveValue("Contact dev@example.com about @src/api.ts ")
  await expect(hints).toHaveCount(0)

  // Start the next mention before the browser paints the accepted one.
  await first.pressSequentially("@")
  await page.clock.runFor(32)
  await first.pressSequentially("re")
  await page.clock.resume()
  await expect(first).toHaveValue("Contact dev@example.com about @src/api.ts @re")
  // Reopening @ reuses the cache; Escape dismisses only the hints menu.
  await expect(hints).toContainText("@README.md")
  expect(fileRequests).toHaveLength(1)
  await first.press("Escape")
  await expect(hints).toHaveCount(0)
  await expect(sheet).toBeVisible()

  // Switching to a peer project queries that peer with ?node= and scopes hints to it.
  await pickNewChatProject(page, /birch-app/)
  await first.fill("Check @")
  await expect(hints).toContainText("@cmd/birch/main.go")
  await expect(hints).not.toContainText("@src/api.ts")
  expect(fileRequests).toEqual([
    { node: null, directory: "/work/local-app" },
    { node: "birch", directory: "/srv/birch-app" },
  ])

  // Old peer returning 404 stays functional, caches the fallback, and still launches.
  await pickNewChatProject(page, /legacy-app/)
  await first.fill("Inspect @foo")
  await expect.poll(() => fileRequests).toHaveLength(3)
  expect(fileRequests[2]).toEqual({ node: "legacy", directory: "/srv/legacy-app" })
  await expect(hints).toHaveCount(0)
  await first.pressSequentially("bar")
  expect(fileRequests).toHaveLength(3)
  await first.press("Control+Enter")
  await expect.poll(() => starts).toHaveLength(1)
  expect(starts[0]).toMatchObject({ directory: "/srv/legacy-app", first_message: "Inspect @foobar" })
})

test.describe("unified GitHub search", () => {
  const account = { id: "gh-1", login: "octo-dev", name: "Octo", owners: ["octo-dev", "acme-labs"] }
  const repos = [
    { owner: "octo-dev", name: "agentpack", private: true, default_branch: "dev", clone_url: "https://github.com/octo-dev/agentpack.git", pushed_at: "2026-01-02T00:00:00Z" },
    { owner: "acme-labs", name: "gateway", private: true, default_branch: "main", clone_url: "https://github.com/acme-labs/gateway.git", pushed_at: "2026-01-01T00:00:00Z" },
  ]

  async function mockGithub(page: import("@playwright/test").Page, opts?: { accounts?: unknown[]; found?: ReturnType<typeof projectRow>[] }) {
    await page.route("**/api/github/accounts", (route) => route.fulfill({ json: { accounts: opts?.accounts ?? [account] } }))
    await page.route("**/api/github/repos**", (route) => route.fulfill({ json: { repos } }))
    await page.route("**/api/github/branches**", (route) => route.fulfill({ json: { branches: ["dev", "main"], default_branch: "dev" } }))
    await page.route("**/api/github/checkout**", (route) => route.fulfill({ json: { path: "/Users/dev/.agentpack/projects/agentpack", reuse: false } }))
    if (opts?.found) {
      await page.route("**/api/folders/found", (route) => route.fulfill({ json: opts.found }))
    }
  }

  test("project search finds local and GitHub results and dedupes an already-found repo", async ({ page }) => {
    await mockGithub(page, {
      found: [projectRow("/srv/agentpack", [{ harness: "claude" }], {
        last_used: "",
        project_origin: "github.com/octo-dev/agentpack",
      })],
    })
    await page.goto("/sessions?new=1")
    await newChatPicker(page, "Project").click()
    const search = page.getByRole("textbox", { name: "Filter project" })
    await search.fill("agent")
    const projects = page.getByRole("dialog", { name: "Project", exact: true })
    await expect(projects.getByRole("button", { name: /agentpack/ }).first()).toBeVisible()
    await expect(projects.getByRole("button", { name: /gateway/ })).toBeVisible()
    // agentpack is already Found, so it must not also appear under On GitHub.
    await expect(projects.getByRole("button", { name: /GitHub · octo-dev/ })).toHaveCount(0)
    await expect(projects.getByRole("button", { name: /GitHub · acme-labs/ })).toBeVisible()
  })

  test("one repository can use either checkout or clone on another machine", async ({ page }) => {
    const origin = "github.com/octo-dev/agentpack"
    await mockGithub(page)
    await page.route("**/api/nodes", (route) => route.fulfill({ json: [
      { id: "birch", name: "Birch", online: true },
      { id: "cedar", name: "Cedar", online: true },
    ] }))
    await page.route((url) => url.pathname === "/api/projects", (route) => route.fulfill({
      json: new URL(route.request().url()).searchParams.has("node") ? [] : [
        projectRow("/work/alias", [{ harness: "codex" }], { project_origin: origin }),
      ],
    }))
    await page.route((url) => url.pathname === "/api/folders/found", (route) => route.fulfill({
      json: new URL(route.request().url()).searchParams.get("node") === "birch" ? [
        projectRow("/srv/checkout", [], { last_used: "", project_origin: origin }),
      ] : [],
    }))
    await page.route("**/api/github/checkout**", (route) => route.fulfill({
      json: { path: "/opt/projects/agentpack", reuse: false },
    }))

    await page.goto("/sessions?new=1")
    const sheet = page.getByRole("form", { name: "New chat" })
    const projects = page.getByRole("dialog", { name: "Project", exact: true })
    await newChatPicker(page, "Project").click()
    const repo = projects.getByRole("button", { name: /^agentpack( |$)/ })
    await expect(repo).toHaveCount(1)
    await expect(repo).toContainText("Birch")
    await repo.click()
    const machine = sheet.getByRole("button", { name: /^Machine:/ })
    await machine.click()
    await page.getByRole("button", { name: "Birch", exact: true }).click()
    await expect(machine).toHaveAccessibleName("Machine: Birch")
    await machine.click()
    await page.getByRole("button", { name: /Cedar/ }).click()
    await expect(sheet.getByText("Clones on Cedar as @octo-dev.")).toBeVisible()
    const posted = page.waitForRequest((request) => request.method() === "POST" && new URL(request.url()).pathname === "/api/sessions")
    await sheet.getByRole("button", { name: "Clone and start chat" }).click()
    const launch = await posted
    expect(new URL(launch.url()).searchParams.get("node")).toBe("cedar")
    expect(launch.postDataJSON()).toMatchObject({
      directory: "/opt/projects/agentpack",
      github: { account: "gh-1", owner: "octo-dev", name: "agentpack", branch: "dev" },
    })
  })

  test("GitHub Send opens the Antigravity chat while checkout lookup and start are still pending", async ({ page }) => {
    await mockGithub(page)
    await page.route("**/api/git-identities", (route) => route.fulfill({ json: {
      default: "personal", identities: [{ id: "personal", name: "Personal", email: "me@example.com" }, { id: "gh-1", name: "Octo", email: "octo@example.com" }],
    } }))
    await page.route((url) => url.pathname === "/api/git-identity" && url.searchParams.get("remote") === "github.com/octo-dev/agentpack",
      (route) => route.fulfill({ json: { identity: "gh-1", via: "github", target: "octo-dev" } }))
    let release!: () => void
    const blocked = new Promise<void>((resolve) => { release = resolve })
    let checkoutRequests = 0
    const trace = "c3df5ab8fcfd7437805b6d74a6f8fff7"
    await page.route((url) => url.pathname === "/api/github/checkout", async (route) => {
      if (++checkoutRequests === 1) return route.fulfill({ status: 504, body: "Checkout lookup timed out", headers: { "X-Agentpack-Trace": trace } })
      await blocked
      await route.fallback()
    })
    await page.route("**/api/sessions", async (route) => {
      if (route.request().method() !== "POST") return route.fallback()
      await blocked
      await route.abort().catch(() => undefined)
    })
    await page.goto("/sessions?new=1")
    const sheet = page.getByRole("form", { name: "New chat" })
    await pickNewChatProject(page, /agentpack/)
    await newChatPicker(page, "Agent").click()
    await page.getByRole("button", { name: "Antigravity", exact: true }).click()
    await expect(sheet.getByRole("combobox", { name: "Git identity" })).toContainText("Git: Octo")
    const first = sheet.getByRole("textbox", { name: "First message" })
    await first.fill("Review the clone")
    await expect(sheet.getByRole("alert")).toContainText(trace)
    await sheet.getByRole("button", { name: "Retry", exact: true }).click()
    await expect(first).toHaveValue("Review the clone")
    const posted = page.waitForRequest((request) => request.method() === "POST" && new URL(request.url()).pathname === "/api/sessions")
    try {
      await sheet.getByRole("button", { name: "Start", exact: true }).click()
      await expect(sheet).toBeHidden()
      const thread = page.getByLabel("Conversation", { exact: true })
      await expect(thread.getByText("Review the clone")).toBeVisible()
      await expect(thread.locator('[data-slot="thread-working"]')).toContainText("Cloning octo-dev/agentpack")
      await expect(page.getByRole("textbox", { name: /message/i })).toBeEditable()
      const body = (await posted).postDataJSON()
      expect(body).toMatchObject({
        harness: "agy",
        transport: "acp",
        first_message: "Review the clone",
        github: { account: "gh-1", owner: "octo-dev", name: "agentpack", branch: "dev" },
      })
      await expect(page).toHaveURL("/sessions/local/" + body.id)
    } finally {
      release()
    }
  })
})
