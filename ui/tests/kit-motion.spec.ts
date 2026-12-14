import { expect, test } from "@playwright/test"
import { mockAPI, session } from "./helpers"

test.beforeEach(async ({ page }) => {
  await mockAPI(page)
})

test("a page sets its title and feeds the rest", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "no-preference" })
  await page.goto("/sessions")
  await page.getByRole("navigation", { name: "Views", exact: true }).getByRole("link", { name: "System" }).click()
  const title = page.getByRole("heading", { name: "Usage" })
  await expect(title).toHaveCSS("animation-name", "m-set")
  await expect(title).toHaveCSS("animation-duration", "0.32s")
  // The title row does not feed as well: one motion per element.
  await expect(page.locator(".page > section > div").first()).toHaveCSS("animation-name", "none")
})

test("reduced motion crossfades without travel", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" })
  await page.goto("/usage")
  const title = page.getByRole("heading", { name: "Usage" })
  await expect(title).toHaveCSS("animation-name", "m-fade")
  await expect(title).toHaveCSS("animation-duration", "0.12s")
})

test("menus come out of their word on the spring", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "no-preference" })
  await page.goto("/sessions")
  await page.getByRole("button", { name: /^More actions for/ }).first().click()
  const menu = page.getByRole("menu")
  await expect(menu).toHaveCSS("animation-duration", "0.2s")
  await expect(menu).toHaveCSS("animation-timing-function", /^linear\(/)
})

test("list rows slide to their new places", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "no-preference" })
  await page.goto("/sessions")
  const list = page.getByRole("navigation", { name: "Chats" })
  await expect(list.locator("[data-row-key]").nth(1)).toBeVisible()
  const moving = await list.evaluate(async (nav) => {
    const [first, second] = nav.querySelectorAll<HTMLElement>("[data-row-key]")
    // Each row's own wrapper, as React moves it on a reorder.
    const item = (node: Element) => { while (node.parentElement!.querySelectorAll("[data-row-key]").length === 1) node = node.parentElement!; return node }
    item(second!).after(item(first!))
    await Promise.resolve()
    return first!.getAnimations().flatMap((animation) => (animation.effect as KeyframeEffect).getKeyframes().map((frame) => frame.translate))
  })
  // The newest animation: the first cascade may still be running.
  expect(moving.at(-2) ?? moving[0]).toMatch(/^0(px)? -\d+px$/)
})

test("a sent message rises from the composer", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "no-preference" })
  await page.route("**/api/sessions", (route) => route.fulfill({ json: [{ ...session, id: "chat-one", transport: "acp" }] }))
  await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({ body: "", contentType: "application/x-ndjson" }))
  await page.route("**/api/sessions/*/conversation/prompt", () => undefined)
  await page.goto("/sessions/local/chat-one")
  // The lift lasts under half a second, so record it as it starts.
  await page.evaluate(() => {
    const animate = Element.prototype.animate
    Element.prototype.animate = function (frames, options) {
      if (this.matches("[data-motion=send]")) (this as HTMLElement).dataset.rose = String((frames as Keyframe[])[0]!.translate)
      return animate.call(this, frames, options)
    }
  })
  const composer = page.getByRole("textbox", { name: "Message" })
  await composer.fill("Ship it")
  await composer.press("Enter")
  await expect(page.locator("[data-motion=send]")).toHaveAttribute("data-rose", /^0 \d/)
})

test("a phone pushes the chat in and sends the list off as a copy", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "no-preference" })
  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto("/sessions")
  await page.evaluate(() => {
    new MutationObserver(() => {
      if (document.querySelector("body > [data-ghost]")) document.body.dataset.left = "yes"
    }).observe(document.body, { childList: true })
  })
  await page.locator('[data-row-key="local:local-one"]').click()
  await expect(page.locator("[data-slot=page]")).toHaveCSS("animation-name", "m-push")
  await expect(page.locator("body")).toHaveAttribute("data-left", "yes")
  await expect(page.locator("body > [data-ghost]")).toHaveCount(0)
})

test("a group wipes closed, and what arrived once holds still", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "no-preference" })
  await page.goto("/sessions")
  await page.evaluate(() => document.body.insertAdjacentHTML("beforeend",
    '<div style="position:fixed;top:0;left:0;z-index:99"><details open><summary>Steps</summary><p>body</p></details><p class="thread-enter">new</p></div>'))
  await expect(page.locator(".thread-enter")).toHaveAttribute("data-landed", "")
  await expect(page.locator(".thread-enter")).toHaveCSS("animation-name", "none")
  const details = page.locator("details").last()
  expect(await details.evaluate((node) => {
    node.querySelector("summary")!.click()
    return node.querySelector("p")!.getAnimations().map((animation) => animation.id)
  })).toContain("close")
  await expect(details).not.toHaveAttribute("open")
})

test("a confirmation leaves on its exit before it unmounts", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "no-preference" })
  await page.goto("/sessions")
  await page.locator('[data-row-key="local:local-one"]').click({ button: "right" })
  await page.getByRole("menuitem", { name: "Stop agent…" }).click()
  const alert = page.getByRole("alertdialog")
  await expect(alert).toBeVisible()
  await alert.evaluate((node) => new MutationObserver(() => { if (node.hasAttribute("data-closed")) document.body.dataset.exit = getComputedStyle(node).animationName })
    .observe(node, { attributes: true }))
  await page.keyboard.press("Escape")
  await expect(page.locator("body")).toHaveAttribute("data-exit", "m-sheet-out")
  await expect(alert).toHaveCount(0)
})
