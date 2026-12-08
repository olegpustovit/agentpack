import { readFileSync } from "node:fs"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"
import { expect, test, type Locator, type Page, type Route } from "@playwright/test"
import { conversationImage, mockAPI, projectRow, session } from "./helpers"

const conversationFixture = readFileSync(
  join(dirname(fileURLToPath(import.meta.url)), "../../testdata/acp/full.jsonl"),
  "utf8",
)
const composerFixture = [
  '{"seq":1,"ts":1,"kind":"agent_message_chunk","payload":{"text":{"text":"Ready for your prompt."}}}',
  '{"seq":2,"ts":2,"kind":"tool_call","payload":{"toolCallId":"edit-1","title":"Edit terminal_client.go","kind":"edit","status":"completed","content":[{"type":"diff","path":"internal/network/terminal_client.go","oldText":"old","newText":"new"}]}}',
].join("\n")

// The kit's look is enforced by CSS, which unit tests and role queries cannot see. A cascade mistake
// once made every link blue, every selected row invisible and every font size inert, with all tests green.
const style = (locator: Locator, property: string) =>
  locator.evaluate((element, name) => getComputedStyle(element).getPropertyValue(name), property)

// A token as the element resolves it, in the same form computed colours take.
const token = (locator: Locator, name: string) => locator.evaluate((element, token) => {
  const probe = document.createElement("span")
  probe.style.backgroundColor = `var(${token})`
  element.append(probe)
  const color = getComputedStyle(probe).backgroundColor
  probe.remove()
  return color
}, name)

const transparent = "rgba(0, 0, 0, 0)"

async function desktop(page: Page) {
  await page.setViewportSize({ width: 1440, height: 900 })
  await mockAPI(page)
}

async function chat(page: Page, body: string, row: Record<string, unknown> = {}) {
  await page.route("**/api/sessions", (route) => {
    if (route.request().method() !== "GET") return route.fallback()
    return route.fulfill({ json: [{ ...session, transport: "acp", ...row }] })
  })
  await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({ body, contentType: "application/x-ndjson" }))
  await page.route("**/api/sessions/*/blobs/**", (route) => route.fulfill({ body: conversationImage, contentType: "image/png" }))
}

test.describe("kit styling", () => {
  for (const colorScheme of ["light", "dark"] as const) {
    test(`question forms keep their ink and light field in ${colorScheme}`, async ({ page }) => {
      await page.emulateMedia({ colorScheme })
      await desktop(page)
      await chat(page, JSON.stringify({ seq: 1, ts: 1, kind: "elicitation", payload: {
        elicitationId: "question", prompt: "Choose a workspace", fields: [
          { key: "workspace", title: "Workspace", description: "Where to work", options: [{ value: "local", label: "Local", description: "Use this machine" }] },
          { key: "other", title: "Other" },
        ],
      } }) + "\n")
      await page.goto("/sessions/local/local-one")
      const card = page.locator('[data-slot="elicitation-card"]')
      await expect(card).toBeVisible()
      const ink = await token(card, "--on-signal")
      await expect(card.getByText("Workspace", { exact: true })).toHaveCSS("color", ink)
      await expect(card.getByText("Where to work")).toHaveCSS("color", ink)
      await expect(card.getByText("Use this machine")).toHaveCSS("color", ink)
      const input = card.getByRole("textbox", { name: "Other" })
      await expect(input).toHaveCSS("color", ink)
      await expect(input).toHaveCSS("background-color", "rgb(242, 242, 240)")
      expect(await input.evaluate((element) => getComputedStyle(element, "::placeholder").color)).toBe(ink)
    })

    test(`paper, ink, Source Sans 3 and square corners in ${colorScheme}`, async ({ page }) => {
      await page.emulateMedia({ colorScheme })
      await desktop(page)
      await page.goto("/sessions?new=1")
      const body = page.locator("body")
      await expect(body).toHaveCSS("background-color", colorScheme === "light" ? "rgb(255, 255, 255)" : "rgb(0, 0, 0)")
      await expect(body).toHaveCSS("color", colorScheme === "light" ? "rgb(10, 10, 10)" : "rgb(255, 255, 255)")
      expect(await style(body, "font-family")).toContain("Source Sans 3")
      await expect.poll(() => page.evaluate(() => [...document.fonts].some((face) => face.family.includes("Source Sans 3") && face.status === "loaded"))).toBe(true)
      await expect(page.getByRole("button", { name: "Start" })).toBeVisible()
      expect(await page.evaluate(() => [...document.querySelectorAll("*")].filter((element) => !element.matches("input[type=radio]") && getComputedStyle(element).borderTopLeftRadius !== "0px").length)).toBe(0)
    })
  }

  test("the composer is a rule with no fill", async ({ page }) => {
    await desktop(page)
    await chat(page, composerFixture)
    await page.goto("/sessions/local/local-one")
    const message = page.getByRole("textbox", { name: "Message" })
    await expect(message).toHaveCSS("background-color", transparent)
    await expect(message).toHaveCSS("border-top-width", "0px")
    const rule = message.locator("xpath=ancestor::div[contains(@class,'border-b-2')][1]")
    await expect(rule).toHaveCSS("border-bottom-width", "2px")
    await expect(rule).toHaveCSS("border-top-width", "0px")
    await expect(rule).toHaveCSS("background-color", transparent)
    await expect(page.getByRole("button", { name: "Send" })).toHaveCSS("background-color", transparent)
  })

  test("lime marks only what needs you; selection is an ink bar", async ({ page }) => {
    await desktop(page)
    await page.route("**/api/sessions", (route) => {
      if (route.request().method() !== "GET") return route.fallback()
      return route.fulfill({ json: [
        { ...session, transport: "acp", conversation_state: "needs_you" },
        { ...session, id: "local-two", name: "Another", transport: "acp", conversation_state: "idle" },
      ] })
    })
    await page.goto("/sessions/local/local-two")
    const body = page.locator("body")
    const lime = await token(body, "--signal")
    const painted = () => page.evaluate((color) => [...document.querySelectorAll("*")].filter((element) => getComputedStyle(element).backgroundColor === color).length, lime)
    // The pinned Needs you group repeats the row, so its lime bar shows twice; take the project's row.
    const bar = (id: string) => page.locator(`[data-row-key="local:${id}"]`).last().locator("xpath=../preceding-sibling::span[1]")
    await expect(bar("local-one")).toHaveCSS("background-color", lime)
    await expect(bar("local-one")).toHaveCSS("width", "6px")
    await expect(bar("local-two")).toHaveCSS("background-color", await token(body, "--text"))
    await expect(bar("local-two")).toHaveCSS("width", "3px")
    expect(await painted()).toBe(2)
  })

  test("a root row is 44 px with a full-height count word; a family row is one 32 px line", async ({ page }) => {
    await desktop(page)
    await page.route("**/api/sessions", (route) => route.request().method() === "GET" ? route.fulfill({ json: [
      { ...session, transport: "acp", conversation_state: "idle", title: "Metro redesign" },
      { ...session, id: "kid", transport: "acp", conversation_state: "idle", title: "Metro UI kit tokens", parent_id: "local-one", started_by: { kind: "peer", agent: "codex" } },
    ] }) : route.fallback())
    await page.goto("/sessions")
    const count = page.getByRole("button", { name: "1 chat" })
    await expect(page.locator('[data-row-key="local:local-one"]')).toHaveCSS("height", "44px")
    await expect(count).toHaveCSS("height", "44px")
    expect(await count.evaluate((element) => element.getBoundingClientRect().width)).toBeGreaterThanOrEqual(44)
    await count.click()
    await expect(page.locator('[data-row-key="local:kid"]')).toHaveCSS("height", "32px")
    await expect(page.locator('[data-row-key="local:kid"]')).toContainText("UI kit tokens")
  })

  test("a request is the one lime slab, with ink buttons", async ({ page }) => {
    await desktop(page)
    await chat(page, conversationFixture, { conversation_state: "needs_you" })
    await page.goto("/sessions/local/local-one")
    const card = page.locator('[data-slot="permission-card"]').first()
    const body = page.locator("body")
    await expect(card).toBeVisible()
    const slab = card.locator("xpath=ancestor-or-self::*[contains(concat(' ',@class,' '),' slab ')][1]")
    await expect(slab).toHaveCSS("background-color", await token(body, "--signal"))
    await expect(slab).toHaveCSS("color", "rgb(10, 10, 10)")
  })

  test("buttons come in three levels: ink fill, 2px edge, plain word", async ({ page }) => {
    await desktop(page)
    await page.goto("/system#settings")
    const body = page.locator("body")
    await page.getByRole("button", { name: "Sign out everywhere…" }).click()
    const dialog = page.getByRole("alertdialog")
    const cancel = dialog.getByRole("button", { name: "Cancel" })
    await expect(cancel).toBeFocused()
    await expect(cancel).toHaveCSS("border-top-width", "2px")
    await expect(cancel).toHaveCSS("background-color", transparent)
    await cancel.click()
    await page.goto("/sessions?new=1")
    await expect(page.getByRole("button", { name: "Start" })).toHaveCSS("background-color", await token(body, "--text"))
    const word = page.getByRole("button", { name: "Attach" })
    await expect(word).toHaveCSS("border-top-width", "0px")
    await expect(word).toHaveCSS("background-color", transparent)
  })

  test("the terminal background fills its pane in the active theme", async ({ page }) => {
    await page.emulateMedia({ colorScheme: "dark" })
    await desktop(page)
    await page.routeWebSocket("**/api/sessions/*/terminal*", (ws) => ws.send(JSON.stringify({ type: "attached", attachment: 1, offset: 0, state: session.state })))
    await page.goto("/sessions/local/local-one")
    await expect(page.locator(".xterm-viewport")).toHaveCSS("background-color", "rgb(0, 0, 0)")
  })
})

test.describe("conversation pane", () => {
  test("a long answer option wraps inside its card on a phone", async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 844 })
    await mockAPI(page)
    const label = "Keep one scratchpad per artifact and carry it across every published version of it"
    const body = `${JSON.stringify({ seq: 1, ts: 1, kind: "elicitation", payload: { elicitationId: "q1", prompt: "Where should notes live?", fields: [{ key: "where", options: [{ value: "a", label, description: "Survives republishing" }, { value: "b", label: "Nowhere" }] }] } })}\n`
    await page.route("**/api/sessions", (route) => {
      if (route.request().method() !== "GET") return route.fallback()
      return route.fulfill({ json: [{ ...session, transport: "acp" }] })
    })
    await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({ body, contentType: "application/x-ndjson" }))
    await page.goto("/sessions/local/local-one")
    const card = page.getByRole("region", { name: "Requests from the agent" }).locator('[data-slot="elicitation-card"]')
    const option = card.getByRole("button", { name: /Keep one scratchpad/ })
    await expect(option).toHaveCSS("white-space", "normal")
    await expect(option).toContainText("Survives republishing")
    const [inner, outer] = [(await option.boundingBox())!, (await card.boundingBox())!]
    expect(inner.x + inner.width).toBeLessThanOrEqual(outer.x + outer.width)
    expect(inner.height).toBeGreaterThan(40) // more than one line
    expect(await option.evaluate((element) => element.scrollWidth - element.clientWidth)).toBeLessThanOrEqual(0)
  })

  test("bypass mode is a short red word and the composer starts focused", async ({ page }) => {
    await desktop(page)
    const options = [{ type: "select", id: "mode", name: "Mode", currentValue: "bypassPermissions", options: [{ value: "default", name: "Manual" }, { value: "bypassPermissions", name: "Bypass permissions" }] }]
    const config = JSON.stringify({ seq: 3, ts: Date.now(), kind: "config_option_update", payload: { configOptions: options } })
    await chat(page, composerFixture + "\n" + config)
    await page.goto("/sessions/local/local-one")
    const message = page.getByRole("textbox", { name: "Message" })
    await expect(message).toBeFocused()
    const trigger = page.getByRole("button", { name: "Permissions: Bypass permissions" })
    await expect(trigger).toHaveAttribute("data-danger", "true")
    await expect(trigger).toHaveText("Bypass")
    expect(await style(trigger, "color")).not.toBe(await style(message, "color"))
    await trigger.click()
    // Dangerous modes are their own group.
    await expect(page.getByRole("menu").getByRole("separator")).toHaveCount(1)
  })

  test("reviewing a changed file opens Review over the chat pane and sends line comments as one prompt", async ({ page }) => {
    await desktop(page)
    await page.route("**/api/sessions", (route) => {
      if (route.request().method() !== "GET") return route.fallback()
      return route.fulfill({ json: [{ ...session, transport: "acp" }] })
    })
    await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({ body: composerFixture, contentType: "application/x-ndjson" }))
    const prompts: unknown[] = []
    await page.route("**/api/sessions/*/conversation/prompt", (route) => {
      prompts.push(route.request().postDataJSON())
      return route.fulfill({ json: {} })
    })
    await page.goto("/sessions/local/local-one")
    await page.getByRole("button", { name: "1 file changed" }).click()
    const review = page.locator('[data-slot="review-pane"]')
    await expect(review).toBeVisible()
    expect(await style(review.locator('[data-slot="review-file"] > summary').first(), "position")).toBe("sticky")
    const line = review.locator('[data-slot="review-diff"] .group').last()
    const add = line.locator('[data-slot="diff-comment-add"]')
    expect(await style(add, "opacity")).toBe("0")
    await line.hover()
    await expect.poll(() => style(add, "opacity")).toBe("1")
    await add.click()
    await review.getByRole("textbox", { name: "Comment on internal/network/terminal_client.go:1" }).fill("Clamp the offset.")
    await review.getByRole("button", { name: "Add comment" }).click()
    await review.getByRole("button", { name: "Send 1 comment to Claude" }).click()
    await expect.poll(() => prompts).toEqual([{ text: "internal/network/terminal_client.go:1: Clamp the offset." }])
    await expect(review.getByRole("button", { name: /Send 1 comment/ })).toHaveCount(0)
  })

  test("composer slash menu marks a command behind the text", async ({ page }) => {
    await desktop(page)
    await page.route("**/api/sessions", (route) => {
      if (route.request().method() !== "GET") return route.fallback()
      return route.fulfill({
        json: [
          { ...session, transport: "acp" },
          { ...session, id: "local-two", name: "Another", conversation_state: "idle" },
        ],
      })
    })
    await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({ body: composerFixture, contentType: "application/x-ndjson" }))
    await page.goto("/sessions")
    await page.goto("/sessions/local/local-one")
    // Typing / or @ opens the lists; the row has no buttons for them.
    const message = page.getByRole("textbox", { name: "Message" })
    await message.fill("/")
    await expect(page.locator('[data-slot="composer-hints"]')).toBeVisible()
    await message.fill("/ter")
    await expect(page.locator('[data-slot="composer-hints"]')).toContainText("/terminal")
    // A command is marked behind the textarea, aligned with the text it covers.
    await message.fill("/terminal now")
    const mark = page.locator("mark[data-command]")
    await expect(mark).toHaveText("/terminal")
    expect(await style(mark, "background-color")).not.toBe("rgba(0, 0, 0, 0)")
    expect(await style(mark, "color")).toBe("rgba(0, 0, 0, 0)")
    const [markBox, inputBox] = [await mark.boundingBox(), await message.boundingBox()]
    expect(Math.abs(markBox!.y - inputBox!.y - Number.parseFloat(await style(message, "padding-top")))).toBeLessThan(4)
    await message.fill("")
    await message.fill("@")
    await expect(page.locator('[data-slot="composer-hints"]')).toContainText("terminal_client.go")
    await expect(page.locator('[data-slot="composer-hints"]')).toBeVisible()
  })
})

test.describe("session list behaviour", () => {
  test.skip(({ isMobile }) => isMobile, "desktop keyboard")

  test("?q opens the list already filtered", async ({ page }) => {
    await desktop(page)
    await page.goto("/sessions?q=another")
    await expect(page.locator('[data-row-key="local:local-two"]')).toBeVisible()
    await expect(page.locator('[data-row-key="local:local-one"]')).toHaveCount(0)
  })

  test("opening a session keeps the grouping", async ({ page }) => {
    await desktop(page)
    await page.goto("/sessions?group=project")
    await page.locator('[data-row-key="local:local-one"]').click()
    await expect(page).toHaveURL(/\/sessions\/local\/local-one\?group=project/)
  })

  test("arrows stay in the list while rows open; Enter moves to the terminal", async ({ page }) => {
    await desktop(page)
    await page.routeWebSocket("**/api/sessions/*/terminal*", (ws) => {
      ws.send(JSON.stringify({ type: "attached", attachment: 1, offset: 0, state: session.state }))
      ws.send(JSON.stringify({ type: "replay_complete" }))
    })
    await page.goto("/sessions")
    // The empty pane is New chat, which takes focus once; only then does the row keep it.
    await expect(page.getByRole("textbox", { name: "First message" })).toBeFocused()
    // Projects run A–Z: another-project (local-two) sits above my-project (local-one).
    await page.locator('[data-row-key="local:local-one"]').focus()
    await page.keyboard.press("ArrowUp")
    await expect(page).toHaveURL(/\/sessions\/local\/local-two$/)
    await page.locator(".xterm-helper-textarea").waitFor({ state: "attached" })
    // Opening a row on the way must not steal focus, or the next arrow would be typed into the agent.
    await expect(page.locator('[data-row-key="local:local-two"]')).toBeFocused()
    await page.keyboard.press("Enter")
    await expect(page.locator(".xterm-helper-textarea")).toBeFocused()
  })

  test("clicking a row still moves focus to the terminal", async ({ page }) => {
    await desktop(page)
    await page.routeWebSocket("**/api/sessions/*/terminal*", (ws) => {
      ws.send(JSON.stringify({ type: "attached", attachment: 1, offset: 0, state: session.state }))
      ws.send(JSON.stringify({ type: "replay_complete" }))
    })
    await page.goto("/sessions")
    await page.locator('[data-row-key="local:local-one"]').click()
    await expect(page.locator(".xterm-helper-textarea")).toBeFocused()
  })

  test("a removed package can be undone from the activity line", async ({ page }) => {
    await desktop(page)
    const pin = { module: "github.com/acme/tools", commit: "a".repeat(40), kind: "skill", name: "tools", direct: true }
    const posted: unknown[] = []
    await page.route("**/api/projects", (route) => route.fulfill({ json: [projectRow(session.directory, [], { packages: posted.length === 1 ? [] : [pin] })] }))
    // Remove and its Undo go through the package routes, which any member who can install may use.
    await page.route("**/api/packages", (route) => {
      posted.push({ method: route.request().method(), ...route.request().postDataJSON() })
      return route.fulfill({ json: {} })
    })
    await page.goto(`/sessions/project/local/${encodeURIComponent(session.directory)}`)
    const remove = page.getByRole("button", { name: "Remove tools" })
    const action = remove.locator("..")
    const row = page.getByText("tools", { exact: true })
    expect(await style(action, "opacity")).toBe("0")
    await row.hover()
    await expect(action).toHaveCSS("opacity", "1")
    await remove.click()
    const undo = page.locator('[data-slot="activity"]').filter({ hasText: "Removed tools" }).getByRole("button", { name: "Undo" })
    await undo.click()
    await expect(remove).toBeAttached()
    expect(posted).toEqual([
      expect.objectContaining({ method: "DELETE", directory: session.directory, module: pin.module }),
      expect.objectContaining({ method: "POST", directory: session.directory, spec: `${pin.module}@${pin.commit}` }),
    ])
  })
})
// Peers update on their own schedule, so the gateway routinely talks to older ones.
test.describe("a peer on an older version", () => {
  test.skip(({ isMobile }) => isMobile, "desktop")

  async function oldPeer(page: Page) {
    await desktop(page)
    await page.route("**/api/nodes", (route) => route.fulfill({ json: [{ id: "old", name: "main", online: true }] }))
    const unlessPeer = (json: unknown, peerJson: unknown, status = 200) => (route: Route) =>
      // Go's mux answers a missing route in plain text, not JSON.
      new URL(route.request().url()).searchParams.has("node") ? route.fulfill(typeof peerJson === "string" ? { status, body: peerJson } : { status, json: peerJson }) : route.fulfill({ json })
    // Peer has no /api/projects.
    await page.route("**/api/projects**", unlessPeer([], "404 page not found", 404))
    await page.route("**/api/machine?**", unlessPeer({}, "404 page not found", 404))
    await page.route("**/api/worktrees?**", unlessPeer({ git: true, worktrees: [] }, "404 page not found", 404))
  }

  test("Machines asks for an update, with no raw 404", async ({ page }) => {
    await oldPeer(page)
    await page.goto("/machines/old")
    await expect(page.getByText(/needs update/i).first()).toBeVisible()
    await expect(page.getByText("404")).toHaveCount(0)
  })
})

test("a stop in progress shows on its row until it finishes", async ({ page, isMobile }) => {
  test.skip(isMobile, "desktop")
  await desktop(page)
  let finish = () => {}
  const held = new Promise<void>((resolve) => (finish = resolve))
  await page.route("**/api/sessions/local-one/stop", async (route) => {
    await held
    return route.fulfill({ json: { stopped: true } })
  })
  await page.goto("/sessions")
  const wrapper = page.locator('[data-row-key="local:local-one"]').locator("..")
  await wrapper.hover()
  await wrapper.getByRole("button", { name: /^More actions/ }).click()
  await page.getByRole("menuitem", { name: "Stop agent…" }).click()
  await page.getByRole("alertdialog").getByRole("button", { name: "Stop agent" }).click()
  const pending = wrapper.locator('[data-pending="true"]')
  await expect(pending).toBeVisible()
  await expect(wrapper.getByRole("link")).toBeEnabled()
  finish()
  await expect(pending).toHaveCount(0)
})

