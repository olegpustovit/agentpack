import { expect, test, type Locator } from "@playwright/test"
import { mockAPI } from "./helpers"

test.beforeEach(async ({ page }) => {
  await mockAPI(page)
})

test("switching to System fades the next pane in", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "no-preference" })
  await page.goto("/sessions")
  const system = page.getByRole("navigation", { name: "Views", exact: true }).getByRole("link", { name: "System" })
  await expect(system).toBeVisible()
  const pane = page.locator("main")
  await pane.evaluate((main) => {
    const animate = main.animate.bind(main)
    main.animate = (frames, options) => {
      const animation = animate(frames, options)
      main.animate = animate
      const effect = animation.effect as KeyframeEffect
      const { duration, easing } = effect.getTiming()
      const [firstFrame] = effect.getKeyframes()
      main.dataset.entryMotion = JSON.stringify({ duration, easing, opacity: firstFrame?.opacity, translate: firstFrame?.translate })
      return animation
    }
  })
  await system.click()
  await expect(pane).toHaveAttribute("data-entry-motion", JSON.stringify({
    duration: 200, easing: "cubic-bezier(0.1, 0.9, 0.2, 1)", opacity: "0", translate: "0px 8px",
  }))
})

test("reduced motion skips pane entry", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" })
  await page.goto("/sessions")
  await page.getByRole("navigation", { name: "Views", exact: true }).getByRole("link", { name: "System" }).click()
  await expect(page.getByRole("heading", { name: "Usage" })).toBeVisible()
  expect(await page.locator("main").evaluate((main) => main.getAnimations().length)).toBe(0)
})

test("popovers and menus use the shared popup duration and easing", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "no-preference" })
  async function expectPopupMotion(popup: Locator) {
    await expect(popup).toHaveCSS("animation-duration", "0.12s")
    await expect(popup).toHaveCSS("animation-timing-function", "cubic-bezier(0.1, 0.9, 0.2, 1)")
    await expect(popup).toHaveCSS("--tw-enter-scale", "1")
    await expect(popup).toHaveCSS("--tw-enter-translate-y", /8px/)
  }
  await page.goto("/sessions?new=1")
  await page.getByRole("button", { name: /^Project:/ }).click()
  await expectPopupMotion(page.getByRole("dialog", { name: "Project" }))
  await page.goto("/sessions")
  await page.getByRole("button", { name: /^More actions for/ }).first().click()
  await expectPopupMotion(page.getByRole("menu"))
})
