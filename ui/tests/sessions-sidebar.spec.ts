import { expect, test } from "@playwright/test"
import { mockAPI, session } from "./helpers"

test("the find shortcut focuses the Build search and Escape closes it", async ({ page }) => {
  await mockAPI(page)
  await page.goto("/sessions")
  await expect(page.getByRole("button", { name: "Find", exact: true })).toBeVisible()
  const search = page.getByRole("textbox", { name: "Find a chat" })
  await page.keyboard.press("ControlOrMeta+f")
  await expect(search).toBeFocused()
  await search.fill("no-such-session")
  await expect(page.getByText("No open chat matches.")).toBeVisible()
  await search.press("Escape")
  await expect(search).toBeHidden()
  await expect(page.getByRole("navigation", { name: "Chats" }).getByRole("link")).toHaveCount(2)
})

test("touch Find is reachable in the Build header", async ({ browser, baseURL }) => {
  const page = await browser.newPage({ baseURL, viewport: { width: 390, height: 844 }, hasTouch: true })
  try {
    await mockAPI(page)
    await page.goto("/sessions")
    const find = page.getByRole("button", { name: "Find", exact: true })
    await expect(find).toBeInViewport()
    await find.tap()
    await expect(page.getByRole("textbox", { name: "Find a chat" })).toBeVisible()
    await expect(page.getByRole("link", { name: "New", exact: true })).toBeInViewport()
  } finally {
    await page.close()
  }
})

test("inline rename saves on Enter, cancels on Esc, and starts from F2", async ({ page }) => {
  await mockAPI(page)
  let name = ""
  await page.route((url) => url.pathname === "/api/sessions/local-one", (route) => {
    if (route.request().method() !== "PATCH") return route.fallback()
    name = route.request().postDataJSON().name
    return route.fulfill({ json: { ...session, name } })
  })
  await page.goto("/sessions")
  const row = page.locator('[data-row-key="local:local-one"]')
  await expect(row).toBeVisible()
  await expect(page.getByRole("textbox", { name: "First message" })).toBeFocused()
  await row.focus()
  await page.keyboard.press("F2")
  const field = page.getByRole("textbox", { name: "Session name" })
  await expect(field).toBeFocused()
  await field.fill("Keep draft")
  await field.press("Escape")
  await expect(field).toBeHidden()
  await expect(row).not.toContainText("Keep draft")

  await row.focus()
  await page.keyboard.press("F2")
  await expect(field).toBeFocused()
  await field.fill("Ship sidebar")
  await field.press("Enter")
  await expect(field).toBeHidden()
  await expect(row).toContainText("Ship sidebar")
  expect(name).toBe("Ship sidebar")
})
