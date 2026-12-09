import { expect, test } from "@playwright/test"
import { fleetNodes, identity, mockAPI, projectRow, session } from "./helpers"

test("Move to… opens the sheet and posts the chosen machine", async ({ page, isMobile }) => {
  test.skip(isMobile, "desktop")
  await mockAPI(page)
  const peer = fleetNodes[0]!
  const chat = {
    ...session,
    id: "local-move",
    transport: "acp",
    conversation_state: "idle",
    directory: "/work/my-project",
    node_id: identity.node.id,
  }
  await page.route("**/api/nodes", (route) => route.fulfill({ json: [peer] }))
  await page.route(/\/api\/sessions(?:\?.*)?$/, (route) => route.fulfill({ json: [chat] }))
  await page.route(/\/api\/projects(?:\?.*)?$/, (route) => {
    const node = new URL(route.request().url()).searchParams.get("node")
    const directory = node ? `/srv/my-project` : "/work/my-project"
    return route.fulfill({ json: [projectRow(directory, [{ harness: "claude" }], { git: { head: "abc", dirty: 0, origin: "github.com/acme/my-project" } })] })
  })
  await page.route(`**/api/sessions/${chat.id}/git**`, (route) => route.fulfill({
    json: { available: true, removed: false, parked: false, branch: "ap/sidebars", head: "abc", ahead: 3, behind: 0, dirty: 2, untracked: 1, worktree: true, merged: false, added: 0, deleted: 0, gh: false },
  }))
  let movedTo = ""
  await page.route(`**/api/sessions/${chat.id}/move`, async (route) => {
    movedTo = route.request().postDataJSON().to
    return route.fulfill({ json: { moved: true } })
  })

  await page.goto("/sessions")
  const row = page.locator(`[data-row-key="local:${chat.id}"]`).locator("..")
  await row.hover()
  await row.getByRole("button", { name: "More actions" }).click()
  await page.getByRole("menuitem", { name: "Move to…" }).click()
  const sheet = page.getByRole("dialog", { name: "Move to another machine" })
  await expect(sheet).toBeVisible()
  await expect(sheet.getByText(`Has my-project`)).toBeVisible()
  await expect(sheet.getByText("ap/sidebars · 3 commits · 3 changed files")).toBeVisible()
  await sheet.getByRole("radio", { name: new RegExp(peer.name) }).check()
  await sheet.getByRole("button", { name: "Move" }).click()
  await expect(sheet).toBeHidden()
  await expect.poll(() => movedTo).toBe(peer.id)
})
