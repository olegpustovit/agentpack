import { mkdir } from "node:fs/promises"
import { resolve } from "node:path"
import { chromium, expect, webkit } from "@playwright/test"

const title = "Interactive forecast"

async function checkRichHTML(page, { origin, htmlPath, chatPath, cookie, evidence, engine }) {
  const context = page.context()
  await context.addCookies([{ name: "agentpack_session", value: cookie, url: origin }])
  await page.setViewportSize({ width: 1200, height: 900 })
  await page.emulateMedia({ colorScheme: "light", reducedMotion: "reduce" })
  const capture = async (label) => {
    if (!evidence) return
    await mkdir(evidence, { recursive: true })
    await page.screenshot({ path: resolve(evidence, ["wp5", engine, label].join("-") + ".png") })
  }
  const chat = origin + chatPath
  const blob = origin + htmlPath
  const blobURL = new URL(blob)
  const isHTMLResponse = (response) => {
    const url = new URL(response.url())
    return url.origin === origin && url.pathname === blobURL.pathname && url.searchParams.get("view") === "html"
  }
  const response = page.waitForResponse(isHTMLResponse)
  await page.goto(chat)
  const iframe = page.locator('iframe[title="Interactive forecast"]')
  const frame = iframe.contentFrame()
  const root = frame.locator("html")
  const reply = page.locator('[data-slot="agent-message"]').getByText("The forecast is ready.")
  const details = frame.getByRole("button", { name: "Show details" })
  const served = await response
  expect(served.status()).toBe(200)
  expect(served.headers()["content-type"]).toBe("text/html; charset=utf-8")
  await expect(reply).toBeVisible()
  const replyNode = await reply.elementHandle()
  expect(await iframe.evaluate((node, next) => Boolean(node.compareDocumentPosition(next) & Node.DOCUMENT_POSITION_FOLLOWING), replyNode)).toBe(true)
  await expect(iframe).toHaveAttribute("sandbox", "allow-scripts")
  await expect(root).toHaveCSS("color-scheme", "light")
  const light = await root.evaluate((el) => el.style.getPropertyValue("--background"))
  expect(light).not.toBe("")
  await expect(iframe).toHaveCSS("height", "184px")
  await details.hover()
  await expect(frame.locator("#forecast")).toHaveText("Light winds")
  await capture("hover")
  await details.click()
  await expect(frame.locator("#forecast")).toHaveText("18 °C · winds 8 km/h")
  await expect(iframe).toHaveCSS("height", "256px")
  await page.emulateMedia({ colorScheme: "dark" })
  await expect(root).toHaveCSS("color-scheme", "dark")
  await expect.poll(() => root.evaluate((el) => el.style.getPropertyValue("--background"))).not.toBe(light)
  await capture("dark")

  await frame.getByRole("button", { name: "Check sandbox" }).click()
  const expected = { opaque: true, parentDOM: true, storage: true, fetch: true, popup: true }
  await expect(frame.locator("#isolation")).toHaveText(JSON.stringify(expected))
  expect(context.pages()).toHaveLength(1)

  // Exercise the fallback used when native fullscreen is unavailable.
  await page.evaluate(() => Object.defineProperty(document, "fullscreenEnabled", { value: false }))
  const expand = page.getByRole("button", { name: "Expand render" })
  await expand.click()
  const dialog = page.getByRole("dialog", { name: title })
  await dialog.frameLocator("iframe").getByRole("button", { name: "Show details" }).focus()
  await capture("expanded")
  await page.keyboard.press("Escape")
  await expect(dialog).toBeHidden()
  await expect(expand).toBeFocused()

  await page.setViewportSize({ width: 390, height: 844 })
  const reload = page.waitForResponse(isHTMLResponse)
  await page.reload()
  expect((await reload).status()).toBe(200)
  await expect(reply).toBeVisible()
  await expect(frame.locator("#forecast")).toHaveText("18 °C")
  await expect(iframe).toHaveCSS("height", "184px")
  const bounds = await iframe.boundingBox()
  expect(bounds.x).toBeGreaterThanOrEqual(0)
  expect(bounds.x + bounds.width).toBeLessThanOrEqual(390)
  await capture("narrow")

  expect((await page.goto(blob)).status()).toBe(200)
  await page.getByRole("button", { name: "Check sandbox" }).click()
  await expect(page.locator("#isolation")).toHaveText(JSON.stringify({ ...expected, parentDOM: "top-level" }))
  expect(context.pages()).toHaveLength(1)
  return engine + ": gateway history, hover/click, sizing, live theme, dialog/Escape, narrow reload, iframe and direct navigation sandbox passed"
}

{
  const { WP5_ORIGIN: origin, WP5_HTML_PATH: htmlPath, WP5_CHAT_PATH: chatPath, WP5_COOKIE: cookie,
    AGENTPACK_HTML_E2E_ENGINE: engine = "chromium", AGENTPACK_HTML_E2E_EVIDENCE: evidence } = process.env
  const browserType = { chromium, webkit }[engine]
  if (!browserType || !origin || new URL(origin).hostname !== "127.0.0.1" || !htmlPath || !chatPath || !cookie) {
    throw new Error("Run through the local TestRichHTMLBrowser fixture with chromium or webkit")
  }
  const browser = await browserType.launch()
  try {
    const page = await browser.newPage({ serviceWorkers: "block" })
    page.setDefaultTimeout(5000)
    console.log(await checkRichHTML(page, { origin, htmlPath, chatPath, cookie, evidence, engine }))
  } finally {
    await browser.close()
  }
}
