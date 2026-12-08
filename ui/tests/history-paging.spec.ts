import { expect, test } from "@playwright/test"
import { identity, mockAPI, session } from "./helpers"

test("Find searches older pages on request", async ({ page }) => {
  await mockAPI(page)
  await page.route("**/api/sessions?history=1*", async (route) => {
    const query = new URL(route.request().url()).searchParams
    expect(query.has("node")).toBe(false)
    const start = Number(query.get("before")?.split(":")[0] ?? 0)
    const end = Math.min(start + 100, 1001)
    const sessions = Array.from({ length: end - start }, (_, index) => {
      const id = start + index + 1
      return {
        ...session,
        id: `chat-${id}`,
        node_id: identity.node.id,
        transport: "acp",
        name: id === 1001 ? "Older match" : "Another chat",
      }
    })
    await route.fulfill({ json: { sessions, next: end === 1001 ? "" : `${end}:chat-${end}` } })
  })
  await page.goto("/sessions?q=Older")
  const older = page.getByRole("region", { name: "Older chats" })
  for (let page_ = 1; page_ <= 10; page_++) await older.getByRole("button", { name: "Find older" }).click()
  await expect(older.getByRole("link", { name: /Older match/ })).toHaveAttribute("href", "/sessions/local/chat-1001")
})
