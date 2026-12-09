import { expect, test } from "@playwright/test"
import { mockAPI, projectRow } from "./helpers"

const trustmind = "/work/trustmind"
const alpha = "/work/alpha"
const trustmindURL = `/sessions/project/local/${encodeURIComponent(trustmind)}`
const alphaURL = `/sessions/project/local/${encodeURIComponent(alpha)}`
const engID = "9c9c9c9c9c9c9c9c9c9c9c9c9c9c9c9c"
const engRev = "5e1d0a7c".padEnd(64, "0")
const hash = (seed: string) => "sha256-tree-v2:" + seed.padEnd(64, "a").slice(0, 64)

type TestItem = {
  id: string
  kind: "skill" | "command" | "agent"
  name: string
  paths: string[]
  content_hash: string
  blockers: { code: string; path: string; target?: string }[]
  duplicates: { module: string; commit: string; match: "exact" | "name_collision" }[]
  saved: { id: string; name: string; revision: string; state: "saved" | "changed" }[]
}

const makeItem = (kind: TestItem["kind"], name: string, extra: Partial<TestItem> = {}): TestItem => ({
  id: `${kind}:${name}`,
  kind,
  name,
  paths: [kind === "skill" ? `.claude/skills/${name}` : `.claude/${kind}s/${name}.md`],
  content_hash: hash(name.replace(/[^a-f0-9]/g, "b")),
  blockers: [],
  duplicates: [],
  saved: [],
  ...extra,
})

test("local items show states, hide Move when disallowed, show name_taken inline, retry via Hud, and save again", async ({ page }) => {
  await mockAPI(page)
  const items: TestItem[] = [
    makeItem("skill", "build"),
    makeItem("skill", "investigate", { saved: [{ id: engID, name: "trustmind-eng", revision: engRev, state: "changed" }] }),
    makeItem("skill", "scout", { saved: [{ id: engID, name: "trustmind-eng", revision: engRev, state: "saved" }] }),
    makeItem("skill", "plan", { blockers: [{ code: "outside_reference", path: ".claude/skills/plan/SKILL.md", target: ".claude/harness-core/plan.md" }] }),
    makeItem("skill", "analyze-proxy-log", { duplicates: [{ module: "github.com/acme/agentpack-bundle", commit: "c058b4aa", match: "exact" }] }),
    makeItem("command", "deep-review", { saved: [{ id: engID, name: "trustmind-eng", revision: engRev, state: "saved" }] }),
  ]
  const saves: Record<string, unknown>[] = []
  let failNewToolsOnce = true

  await page.route("**/api/projects", (route) => route.fulfill({ json: [projectRow(trustmind, [{ harness: "claude" }])] }))
  await page.route((url) => url.pathname === "/api/projects/artifacts", (route) =>
    route.fulfill({ json: { directory: trustmind, items, extracted: [], extraction: { allowed: false } } }))
  await page.route((url) => url.pathname === "/api/library/packages", (route) => {
    if (route.request().method() !== "POST") return route.fallback()
    const body = route.request().postDataJSON() as Record<string, unknown>
    saves.push(body)
    if (body.name === "taken-pkg") {
      return route.fulfill({ status: 409, json: { code: "name_taken", message: "A package named taken-pkg already exists." } })
    }
    if (body.name === "new-tools" && failNewToolsOnce) {
      failNewToolsOnce = false
      return route.fulfill({ status: 503, headers: { "X-Agentpack-Trace": "trace-save-503" }, json: { error: "Library unavailable" } })
    }
    const id = String(body.package_id ?? "4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e")
    const pkgName = String(body.name ?? "trustmind-eng")
    const nextRev = "7a7a7a7a".padEnd(64, "0")
    const ids = (body.items as { id: string }[]).map((entry) => entry.id)
    for (const item of items) {
      if (ids.includes(item.id)) item.saved = [{ id, name: pkgName, revision: nextRev, state: "saved" }]
    }
    return route.fulfill({ json: { id, module: `library/${id}`, name: pkgName, revision: nextRev, spec: `library/${id}`, changed: true } })
  })

  await page.goto(trustmindURL)
  const local = page.getByRole("region", { name: "In this repo" })
  await expect(local.getByText("Changed", { exact: true })).toBeVisible()
  await expect(local.getByText("same as agentpack-bundle")).toBeVisible()
  await expect(local.getByText("links to .claude/harness-core/plan.md")).toBeVisible()

  // Select unsaved skill -> Move button hidden when extraction is disallowed.
  await local.getByRole("checkbox", { name: "build" }).click()
  const nameInput = local.getByRole("textbox", { name: "Package name" })
  await expect(nameInput).toHaveValue("trustmind-eng")
  await expect(local.getByRole("button", { name: "Move out of repo" })).toHaveCount(0)

  // 409 name_taken stays inline under the name field and keeps selection + name.
  await nameInput.fill("taken-pkg")
  await local.getByRole("button", { name: "Save to Library" }).click()
  await expect(local.getByText("A package named taken-pkg already exists.")).toBeVisible()
  await expect(nameInput).toHaveValue("taken-pkg")
  await expect(page.locator('[data-slot="activity"]')).toHaveCount(0)

  // Transient 503 goes to Hud with Retry and reuses operation_id on retry.
  await nameInput.fill("new-tools")
  await expect(local.getByText("A package named taken-pkg already exists.")).toHaveCount(0)
  await local.getByRole("button", { name: "Save to Library" }).click()
  const activity = page.locator('[data-slot="activity"]')
  await expect(activity).toContainText("Couldn't save new-tools. Library unavailable")
  await activity.getByRole("button", { name: "Retry" }).click()
  await expect(local.getByRole("checkbox", { name: "build" })).toContainText("Saved")
  await expect(local.getByRole("checkbox", { name: "build" })).toContainText("new-tools")
  expect(saves[1]?.operation_id).toBe(saves[2]?.operation_id)

  // Changed -> Save to trustmind-eng sends full existing member set and clears Changed.
  await local.getByRole("checkbox", { name: "investigate" }).click()
  await expect(local.getByRole("button", { name: "Save to trustmind-eng" })).toBeVisible()
  await local.getByRole("button", { name: "Save to trustmind-eng" }).click()
  await expect(local.getByText("Changed", { exact: true })).toHaveCount(0)
  expect(saves.at(-1)).toMatchObject({
    package_id: engID,
    expected_revision: engRev,
    items: [
      { id: "skill:investigate" },
      { id: "skill:scout" },
      { id: "command:deep-review" },
    ],
  })
})

test("Move out lists paths, Put back matches receipt module, and another project installs from Library search", async ({ page }) => {
  await page.clock.install()
  await mockAPI(page)
  const libID = "7b7b7b7b7b7b7b7b7b7b7b7b7b7b7b7b"
  const libModule = `library/${libID}`
  let trustmindItems: TestItem[] = [
    makeItem("skill", "build"),
    makeItem("command", "handoff"),
  ]
  let trustmindExtracted: { id: string; module: string; name: string; revision: string; paths: string[]; content_hash: string }[] = []
  // A same-named GitHub package proves Put back matches by receipt.module, not display name.
  const githubSameName = { module: "github.com/other/trustmind-tools", name: "trustmind-tools", kind: "plugin", commit: "1111aaaa", direct: true }
  let trustmindPackages: unknown[] = [githubSameName]
  const alphaPackages: unknown[] = []
  let catalogLibrary: unknown[] = []
  const installRequests: unknown[] = []

  await page.route("**/api/projects", (route) => route.fulfill({
    json: [
      projectRow(trustmind, [{ harness: "claude" }], { packages: trustmindPackages }),
      projectRow(alpha, [{ harness: "claude" }], { packages: alphaPackages }),
    ],
  }))
  await page.route((url) => url.pathname === "/api/projects/artifacts", (route) => {
    const dir = new URL(route.request().url()).searchParams.get("directory")
    return route.fulfill({
      json: dir === trustmind
        ? { directory: trustmind, items: trustmindItems, extracted: trustmindExtracted, extraction: { allowed: true } }
        : { directory: alpha, items: [], extracted: [], extraction: { allowed: false } },
    })
  })
  await page.route((url) => url.pathname === "/api/projects/artifacts/extract", (route) => {
    const body = route.request().postDataJSON() as Record<string, unknown>
    if (!body.preview_digest) {
      return route.fulfill({
        json: { preview_digest: "digest-move-1", paths: trustmindItems.flatMap((i) => i.paths), package_name: body.name, definition: "folded", modes: ["default"] },
      })
    }
    expect(body.preview_digest).toBe("digest-move-1")
    const moved = trustmindItems
    trustmindItems = []
    trustmindExtracted = [{
      id: "receipt-tools",
      module: libModule,
      name: "trustmind-tools",
      revision: engRev,
      paths: moved.flatMap((i) => i.paths),
      content_hash: hash("moved"),
    }]
    trustmindPackages = [
      githubSameName,
      { module: libModule, name: "trustmind-tools", kind: "plugin", commit: engRev, direct: true },
    ]
    catalogLibrary = [{
      kind: "plugin",
      name: "trustmind-tools",
      source: "Library",
      spec: libModule,
      library_id: libID,
      revision: engRev,
      commit: engRev,
      description: "1 skill, 1 command saved from trustmind",
    }]
    return route.fulfill({ json: { id: libID, module: libModule, name: "trustmind-tools", revision: engRev, spec: libModule, changed: true, extracted: true, receipt: "receipt-tools" } })
  })
  await page.route((url) => url.pathname === "/api/projects/artifacts/put-back", (route) => {
    const body = route.request().postDataJSON() as Record<string, unknown>
    if (!body.preview_digest) return route.fulfill({ json: { preview_digest: "digest-put-back-1" } })
    expect(body.receipt).toBe("receipt-tools")
    expect(body.preview_digest).toBe("digest-put-back-1")
    trustmindItems = [makeItem("skill", "build"), makeItem("command", "handoff")]
    trustmindExtracted = []
    trustmindPackages = [githubSameName]
    return route.fulfill({ json: { restored: true, paths: [".claude/skills/build", ".claude/commands/handoff.md"] } })
  })
  await page.route((url) => url.pathname === "/api/library/catalog", (route) => {
    const q = (new URL(route.request().url()).searchParams.get("q") ?? "").toLowerCase()
    const items = catalogLibrary.filter((entry) => JSON.stringify(entry).toLowerCase().includes(q))
    return route.fulfill({ json: { items, sources: [{ name: "Library", count: items.length }] } })
  })
  await page.route("**/api/packages", (route) => {
    if (route.request().method() !== "POST") return route.fallback()
    const body = route.request().postDataJSON() as { directory: string; spec: string }
    installRequests.push(body)
    if (body.directory === alpha) {
      alphaPackages.push({ module: body.spec, name: "trustmind-tools", kind: "plugin", commit: engRev, direct: true })
    }
    return route.fulfill({ json: { installed: true } })
  })

  await page.goto(trustmindURL)
  const local = page.getByRole("region", { name: "In this repo" })
  await local.getByRole("button", { name: "Select all" }).click()
  await local.getByRole("textbox", { name: "Package name" }).fill("trustmind-tools")
  await local.getByRole("button", { name: "Move out of repo" }).click()

  const dialog = page.getByRole("alertdialog", { name: "Move 1 skill, 1 command out of trustmind?" })
  await expect(dialog.getByText(".claude/skills/build")).toBeVisible()
  await expect(dialog.getByText(".claude/commands/handoff.md")).toBeVisible()
  await dialog.getByRole("button", { name: "Move out", exact: true }).click()

  const packagesRegion = page.getByRole("region", { name: "Packages" })
  await expect(packagesRegion.getByText("Library · moved out of this repo")).toBeVisible()
  await expect(packagesRegion.getByRole("button", { name: "Put back" })).toHaveCount(1)
  await expect(packagesRegion.getByRole("button", { name: "Remove trustmind-tools" })).toHaveCount(1)
  await expect(local).toHaveCount(0)

  await packagesRegion.getByRole("button", { name: "Put back" }).click()
  await expect(packagesRegion.getByText("Library · moved out of this repo")).toHaveCount(0)
  await expect(local.getByRole("checkbox", { name: "build" })).toBeVisible()
  await expect(local.getByRole("checkbox", { name: "handoff" })).toBeVisible()

  // Install the Library package in another project via catalog search.
  await page.goto(alphaURL)
  await page.getByRole("searchbox", { name: "Add a package or MCP server" }).fill("trust")
  await page.clock.fastForward(310)
  const results = page.getByRole("region", { name: "Results" })
  const libraryResult = results.locator("[data-context-row]", { hasText: "Plugin · Library" })
  await expect(libraryResult).toContainText("1 skill, 1 command saved from trustmind")
  await libraryResult.getByRole("button", { name: "Install trustmind-tools" }).click()
  await expect(page.getByRole("region", { name: "Packages" }).getByRole("button", { name: "Remove trustmind-tools" })).toBeAttached()
  expect(installRequests).toEqual([{ directory: alpha, spec: libModule, restart: true }])
})

test("older peer 404 on local artifacts shows Needs update", async ({ page }) => {
  await mockAPI(page, { fleet: true })
  await page.route((url) => url.pathname === "/api/projects/artifacts" && url.searchParams.get("node") === "peer-1", (route) =>
    route.fulfill({ status: 404, body: "404 page not found" }))
  await page.goto(`/sessions/project/peer-1/${encodeURIComponent("/srv/alpha")}`)
  const local = page.getByRole("region", { name: "In this repo" })
  await expect(local.getByText("Needs update", { exact: true })).toBeVisible()
  await expect(local.getByText("Update agentpack on Build server to see local skills.")).toBeVisible()
})
