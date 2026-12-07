import { readFileSync } from "node:fs"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"
import { expect, test, type Page } from "@playwright/test"
import { conversationImage, identity, session } from "./helpers"
import { stubWorker } from "./terminal-stub"

const fixturePath = join(dirname(fileURLToPath(import.meta.url)), "../../testdata/acp/full.jsonl")
const fixtureBody = readFileSync(fixturePath, "utf8")

async function sendImagePrompt(page: Page, supportsImages: boolean) {
  let posted: Record<string, unknown> | undefined
  await page.route("**/api/sessions", (route) => {
    if (route.request().method() !== "GET") return route.fallback()
    return route.fulfill({
      json: [{
        ...session,
        id: "chat-one",
        transport: "acp",
        agent_capabilities: { promptCapabilities: { image: supportsImages } },
      }],
    })
  })
  await page.route("**/api/sessions/*/conversation**", (route) =>
    route.fulfill({ body: "", contentType: "application/x-ndjson" }),
  )
  await page.route("**/api/sessions/*/conversation/blobs", (route) => route.fulfill({ json: { sha: "a".repeat(64) } }))
  await page.route("**/api/sessions/*/conversation/prompt", (route) => {
    posted = route.request().postDataJSON() as Record<string, unknown>
    return route.fulfill({ json: { accepted: true } })
  })
  await page.goto("/sessions/local/chat-one")
  await page.locator('input[type="file"]').setInputFiles({
    name: "diagram.png",
    mimeType: "image/png",
    buffer: conversationImage,
  })
  await expect(page.getByText("Image attached")).toBeVisible()
  await page.getByRole("button", { name: "Send" }).click()
  await expect.poll(() => posted).toBeDefined()
  return posted!
}

test.beforeEach(async ({ page }) => {
  await page.route("**/api/config", (route) => route.fulfill({ json: { ui_build_id: "test-build" } }))
  await page.route("**/api/status", (route) => route.fulfill({ json: { claimed: true, legacy: false, email: "owner@example.com", authenticated: true } }))
  await page.route("**/api/identity", (route) => route.fulfill({ json: identity }))
  await page.route("**/api/nodes", (route) => route.fulfill({ json: [] }))
  await page.route("**/api/events", (route) => route.abort())
  await page.route("**/api/sessions", (route) => {
    if (route.request().method() !== "GET") return route.fallback()
    return route.fulfill({ json: [{ ...session, id: "chat-one", transport: "acp" }] })
  })
  await page.route("**/api/sessions/*/conversation**", (route) =>
    route.fulfill({ body: fixtureBody, contentType: "application/x-ndjson" }),
  )
  await page.route("**/api/sessions/*/shells", (route) => route.fulfill({ json: [] }))
  await page.route("**/api/sessions/*/conversation/config-options", (route) => route.fulfill({ json: [] }))
  await page.route("**/api/sessions/*/blobs/**", (route) =>
    route.fulfill({ body: conversationImage, contentType: "image/png" }),
  )
})

test("the Codex context meter leaves usage outside the loaded history unattributed", async ({ page }) => {
  await page.route("**/api/sessions", (route) =>
    route.fulfill({ json: [{ ...session, id: "chat-one", transport: "acp", harness: "codex" }] }),
  )
  const entries = [
    { kind: "prompt", payload: { text: { text: "Read ".repeat(1_600) } } },
    { kind: "tool_call", payload: { toolCallId: "tool-1", kind: "execute", rawOutput: "text\n".repeat(16_000), status: "completed" } },
    { kind: "usage_update", payload: { used: 443_117, size: 475_000 } },
  ]
  const now = Date.now()
  await page.route("**/api/sessions/*/conversation", (route) =>
    route.fulfill({
      headers: { "X-Agentpack-Truncated": "true" },
      contentType: "application/x-ndjson",
      body: entries.map((entry, index) => JSON.stringify({ seq: 100 + index, ts: now + index, ...entry })).join("\n"),
    }),
  )
  await page.goto("/sessions/local/chat-one")
  await page.getByRole("button", { name: "Context 93% full" }).click()
  const meter = page.getByRole("dialog", { name: "Context" })
  await expect(meter.getByText("443k of 475k")).toBeVisible()
  await expect(meter.getByText("Messages").locator("..")).toHaveText("Messages≈ 2k")
  await expect(meter.getByText("Tool activity").locator("..")).toHaveText("Tool activity≈ 20k")
  await expect(meter.getByText("Unattributed").locator("..")).toHaveText("Unattributed≈ 421k")
  await expect(meter).toHaveAccessibleDescription("Estimates cover loaded chat history only. The agent reports total usage.")
})

test("a reply’s report link opens from the chat instead of navigating away", async ({ page, context }) => {
  const path = "/tmp/pxui-results/REPORT.md"
  await page.route("**/api/sessions/*/conversation**", (route) =>
    route.fulfill({
      contentType: "application/x-ndjson",
      body: JSON.stringify({ seq: 1, ts: Date.now(), kind: "agent_message_chunk", payload: {
        text: { text: `[Full results and pin commits](${path})` },
      } }),
    }),
  )
  await context.route((url) => url.pathname === "/api/sessions/chat-one/conversation/file", (route) => {
    expect(new URL(route.request().url()).searchParams.get("path")).toBe(path)
    return route.fulfill({ contentType: "text/plain", body: "# Full results" })
  })
  await page.goto("/sessions/local/chat-one")
  const popup = page.waitForEvent("popup")
  await page.getByRole("link", { name: "Full results and pin commits" }).click()
  await expect((await popup).locator("body")).toHaveText("# Full results")
  await expect(page).toHaveURL(/\/sessions\/local\/chat-one$/)
})

test("agent images, tool screenshots and shown cards render from the blob store", async ({ page }) => {
  const rich = readFileSync(join(dirname(fixturePath), "rich.jsonl"), "utf8")
  await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({ body: rich, contentType: "application/x-ndjson" }))
  await page.goto("/sessions/local/chat-one")
  const card = page.locator('[data-slot="rich-card"]')
  await expect(card.getByText("Nightly e2e")).toBeVisible()
  await expect(card.getByRole("columnheader", { name: "Failed" })).toBeVisible()
  await expect(card.getByRole("cell", { name: "chromium" })).toBeVisible()
  await expect(page.locator('[data-slot="agent-attachments"] img[src*="/blobs/5e5e"]')).toBeVisible()
  // The tool group stays closed; its screenshot and link show beneath it.
  const tool = page.locator('[data-slot="tool-attachments"]')
  await expect(tool.locator('img[src*="/blobs/5e5e"]')).toBeVisible()
  await expect(tool.getByRole("link", { name: "report" })).toHaveAttribute("href", "https://example.com/report.html")
  const preview = card.getByRole("button", { name: /Preview/ })
  await preview.click()
  const dialog = page.getByRole("dialog", { name: "Attached image" })
  await expect(dialog).toBeVisible()
  await expect.poll(() => page.evaluate(() => document.elementFromPoint(1, 1)?.getAttribute("data-slot"))).toBe("dialog-overlay")
  await page.keyboard.press("Escape")
  await expect(dialog).toBeHidden()
  await expect(preview).toBeFocused()
  await preview.click()
  await page.mouse.click(1, 1)
  await expect(dialog).toBeHidden()
})

test("inline HTML renders size, theme, link requests, and expand in a sandbox", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await page.emulateMedia({ colorScheme: "light" })
  const blob = "a".repeat(64)
  const title = "Interactive report"
  await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({
    contentType: "application/x-ndjson",
    body: JSON.stringify({ seq: 1, ts: Date.now(), kind: "rich_block", payload: { title, html: { title, blob: `sha256:${blob}`, height: 320 } } }),
  }))
  await page.route(`**/api/sessions/chat-one/blobs/${blob}?view=html`, (route) => route.fulfill({
    contentType: "text/html; charset=utf-8",
    headers: { "Content-Security-Policy": "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'" },
    body: `<!doctype html><button>Open link</button><output></output><script>
      const request = (method, params, extra) => parent.postMessage({jsonrpc:'2.0', method, params, ...extra}, '*');
      addEventListener('message', ({source, data}) => {
        if (source !== parent) return;
        if (data.method === 'ui/notifications/host-context-changed') {
          document.querySelector('output').textContent = data.params.theme + ':' + Object.keys(data.params.styles.variables).join(',');
        }
        if (data.id === 7 && data.result) document.querySelector('button').textContent = 'Opened';
      });
      request('ui/notifications/size-changed', {height: 120});
      document.querySelector('button').onclick = () => {
        request('ui/open-link', {url:'javascript:void(0)'}, {id: 6});
        request('ui/open-link', {url:'https://example.test/report'}, {id: 7});
      };
    </script>`,
  }))
  await page.addInitScript(() => {
    if (window !== window.top) return
    window.open = (...args) => { document.documentElement.dataset.opened = JSON.stringify(args); return null }
  })
  await page.goto("/sessions/local/chat-one")
  const iframe = page.locator("iframe").and(page.getByTitle(title))
  const frame = iframe.contentFrame()
  await expect(iframe).toHaveAttribute("sandbox", "allow-scripts")
  await expect(iframe).toHaveCSS("height", "120px")
  expect((await iframe.boundingBox())!.width).toBeLessThan(390)
  await expect(frame.locator("output")).toHaveText("light:--background,--foreground,--primary")
  await page.emulateMedia({ colorScheme: "dark" })
  await expect(frame.locator("output")).toContainText("dark:")
  await page.evaluate(() => { document.documentElement.dataset.theme = "light" })
  await expect(frame.locator("output")).toContainText("light:")
  await page.evaluate(() => window.postMessage({ jsonrpc: "2.0", method: "ui/notifications/size-changed", params: { height: 2000 } }, "*"))
  await frame.getByRole("button", { name: "Open link" }).evaluate((button) => (button as HTMLButtonElement).click())
  await expect(page.locator("html")).not.toHaveAttribute("data-opened")
  await expect(iframe).toHaveCSS("height", "120px")
  await frame.getByRole("button", { name: "Open link" }).click()
  await expect(page.locator("html")).toHaveAttribute("data-opened", JSON.stringify(["https://example.test/report", "_blank", "noopener,noreferrer"]))
  await expect(frame.getByRole("button", { name: "Opened" })).toBeVisible()
  await page.getByRole("button", { name: "Expand render" }).click()
  await expect(page.getByRole("button", { name: "Exit fullscreen" })).toBeVisible()
  await expect(frame.getByRole("button", { name: "Opened" })).toBeVisible()
  await page.getByRole("button", { name: "Exit fullscreen" }).click()
  await expect(iframe).toHaveCSS("height", "120px")
  await page.evaluate(() => Object.defineProperty(document, "fullscreenEnabled", { value: false }))
  const expand = page.getByRole("button", { name: "Expand render" })
  await expand.click()
  const dialog = page.getByRole("dialog", { name: title })
  await expect(dialog.locator("iframe")).toBeVisible()
  await page.keyboard.press("Escape")
  await expect(dialog).toBeHidden()
  await expect(expand).toBeFocused()
})

test("conversation thread renders the latest reply, expandable plan, image, and permission card", async ({ page }) => {
  await page.goto("/sessions/local/chat-one")
  await expect(page.getByText("I'll update the reattach path")).toBeVisible()
  await expect(page.getByText("Done. The gateway will resume from the saved offset.")).toBeInViewport()
  const image = page.locator('img[src*="/blobs/"]')
  await expect(image).toBeVisible()
  const plan = page.locator('[data-slot="plan-pill"]')
  await expect(plan).toContainText("Publish the branch")
  await expect(plan).toContainText("1 of 2")
  await expect(page.getByText('"entries"', { exact: false })).toHaveCount(0)
  await expect(plan.locator("ol")).toBeHidden()
  await plan.getByRole("button").first().click()
  await expect(plan.locator("ol")).toBeVisible()
  await expect(plan).toContainText("Reproduce with a restarted gateway")
  await expect(page.locator('[data-slot="permission-card"]')).toBeVisible()
  await expect(page.getByRole("button", { name: "Allow once" })).toBeVisible()
  await expect(page.locator('[data-slot="conversation-inspector"]')).toBeHidden()
  await expect(page.getByRole("button", { name: "Show inspector" })).toBeVisible()
  await expect(page.getByRole("button", { name: "Review changes, 1 file" })).toBeVisible()
})

test("uploads use resource_link unless the agent advertises image blocks", async ({ page }) => {
  const linked = await sendImagePrompt(page, false)
  expect(linked).toEqual({
    text: "",
    resource_link: { sha: "a".repeat(64), name: "diagram.png" },
  })
})

test("agents advertising image blocks receive the image block", async ({ page }) => {
  const sent = await sendImagePrompt(page, true)
  expect(sent).toMatchObject({
    text: "",
    image: { sha: "a".repeat(64), mime: "image/png", width: 640, height: 300 },
  })
  expect(sent).not.toHaveProperty("resource_link")
})

test("generic elicitation shows option labels and answers with the ACP option ID", async ({ page }) => {
  const event = '{"seq":99,"ts":1099,"kind":"elicitation","payload":{"elicitationId":"question-1","prompt":"Choose a workspace","choices":["Local","Remote"],"optionIds":["local-id","remote-id"]}}\n'
  let posted: Record<string, unknown> | undefined
  await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({ body: event, contentType: "application/x-ndjson" }))
  await page.route("**/api/sessions/*/conversation/elicitation", (route) => {
    posted = route.request().postDataJSON() as Record<string, unknown>
    return route.fulfill({ json: { accepted: true } })
  })
  await page.goto("/sessions/local/chat-one")
  const card = page.locator('[data-slot="elicitation-card"]')
  await expect(card).toContainText("Choose a workspace")
  await expect(card.getByRole("button", { name: "Local" })).toBeVisible()
  await card.getByRole("button", { name: "Local" }).click()
  await expect.poll(() => posted).toBeDefined()
  expect(posted).toEqual({ elicitation_id: "question-1", value: "local-id" })
})

test("multi-choice elicitation submits the selected ACP option IDs", async ({ page }) => {
  const event = '{"seq":100,"ts":1100,"kind":"elicitation","payload":{"elicitationId":"question-2","prompt":"Choose destinations","choices":["Local","Remote"],"optionIds":["local-id","remote-id"],"allowMultiple":true}}\n'
  let posted: Record<string, unknown> | undefined
  await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({ body: event, contentType: "application/x-ndjson" }))
  await page.route("**/api/sessions/*/conversation/elicitation", (route) => {
    posted = route.request().postDataJSON() as Record<string, unknown>
    return route.fulfill({ json: { accepted: true } })
  })
  await page.goto("/sessions/local/chat-one")
  const card = page.locator('[data-slot="elicitation-card"]')
  await card.getByRole("button", { name: "Remote" }).click()
  await card.getByRole("button", { name: "Local" }).click()
  await card.getByRole("button", { name: "Submit" }).click()
  await expect.poll(() => posted).toBeDefined()
  expect(posted).toEqual({ elicitation_id: "question-2", value: '["remote-id","local-id"]' })
})

test("AskUserQuestion form answers every question and leaves the composer usable", async ({ page }) => {
  const fields = [
    { key: "question_0", title: "Commit", description: "Commit the work?", options: [{ value: "Commit everything", label: "Commit everything" }, { value: "Don't commit", label: "Don't commit" }] },
    { key: "question_0_custom", title: "Other" },
    { key: "question_1", title: "Login", multiple: true, options: [{ value: "Linear", label: "Linear" }, { value: "Skip", label: "Skip" }] },
  ]
  const event = JSON.stringify({ seq: 101, ts: 1101, kind: "elicitation", payload: { elicitationId: "question-3", prompt: "Please answer the following questions.", fields } }) + "\n"
  let posted: Record<string, unknown> | undefined
  await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({ body: event, contentType: "application/x-ndjson" }))
  await page.route("**/api/sessions/*/conversation/elicitation", (route) => {
    posted = route.request().postDataJSON() as Record<string, unknown>
    return route.fulfill({ json: { accepted: true } })
  })
  await page.goto("/sessions/local/chat-one")
  const card = page.locator('[data-slot="elicitation-card"]')
  await expect(card).toContainText("Commit the work?")
  await expect(page.locator('[data-ui="composer.attach"]')).toBeEnabled()
  await card.getByRole("button", { name: "Commit everything" }).click()
  const other = card.getByRole("textbox", { name: "Other" })
  await other.fill("and push")
  await card.getByRole("button", { name: "Linear" }).click()
  await other.press("ControlOrMeta+Enter")
  await expect.poll(() => posted).toBeDefined()
  expect(JSON.parse(posted!.value as string)).toEqual({ question_0: "Commit everything", question_0_custom: "and push", question_1: ["Linear"] })
})

test("ACP mode fallback shows and updates only actual mode state when configOptions is absent", async ({ page }) => {
  let posted: Record<string, unknown> | undefined
  await page.route("**/api/sessions/*/conversation**", (route) =>
    route.fulfill({ body: "", contentType: "application/x-ndjson" }),
  )
  await page.route("**/api/sessions/*/conversation/config-options", (route) => route.fulfill({
    json: {
      modes: {
        currentModeId: "plan",
        availableModes: [{ id: "default", name: "Default" }, { id: "plan", name: "Plan" }],
      },
    },
  }))
  await page.route("**/api/sessions/*/conversation/config", (route) => {
    posted = route.request().postDataJSON() as Record<string, unknown>
    return route.fulfill({ json: { accepted: true } })
  })
  await page.goto("/sessions/local/chat-one")
  const permissions = page.getByRole("button", { name: "Permissions: Plan" })
  await expect(permissions).toContainText("Plan")
  // No model or effort to show: the button only names the agent, and holds Continue with.
  await expect(page.locator('[data-slot="composer-controls"] [data-slot="model-effort"]')).toHaveText("Claude")
  await permissions.click()
  await page.getByRole("menuitemradio", { name: "Default" }).click()
  await expect.poll(() => posted).toBeDefined()
  expect(posted).toEqual({ key: "mode", value: "default" })
})

test("Fast mode keeps its telemetry ID and sends a JSON boolean", async ({ page }) => {
  let posted: Record<string, unknown> | undefined
  await page.route("**/api/sessions/*/conversation**", (route) =>
    route.fulfill({ body: "", contentType: "application/x-ndjson" }),
  )
  await page.route("**/api/sessions/*/conversation/config-options", (route) => route.fulfill({
    json: {
      configOptions: [{ type: "boolean", id: "fast", name: "Fast mode", currentValue: false }],
    },
  }))
  await page.route("**/api/sessions/*/conversation/config", (route) => {
    posted = route.request().postDataJSON() as Record<string, unknown>
    return route.fulfill({ json: { accepted: true } })
  })
  await page.goto("/sessions/local/chat-one")
  await page.locator('[data-slot="composer-controls"] [data-slot="model-effort"]').click()
  await page.locator('[data-slot="popover-content"]').getByRole("button", { name: "Options" }).click()
  const toggle = page.getByRole("menuitemcheckbox", { name: "Fast mode" })
  await expect(toggle).toHaveAttribute("data-ui", "composer.fast")
  await expect(toggle).toHaveAttribute("aria-checked", "false")
  await toggle.click()
  await expect.poll(() => posted).toBeDefined()
  expect(posted).toEqual({ key: "fast", value: true })
})

test("only a named choice can answer a permission request", async ({ page }) => {
  const answers: Record<string, unknown>[] = []
  await page.route("**/api/sessions/*/conversation/permission", (route) => {
    answers.push(route.request().postDataJSON() as Record<string, unknown>)
    return route.fulfill({ json: { accepted: true } })
  })
  await page.goto("/sessions/local/chat-one")
  const card = page.locator('[data-slot="permission-card"]').first()
  await page.getByRole("button", { name: "Show inspector" }).focus()
  await page.keyboard.press("1")
  expect(answers).toHaveLength(0)
  await card.focus()
  await page.keyboard.press("1")
  await page.keyboard.press("Enter")
  await page.keyboard.press("Space")
  expect(answers).toHaveLength(0)
  await card.getByRole("button", { name: "Allow once" }).focus()
  await page.keyboard.press("Enter")
  await expect.poll(() => answers.length).toBe(1)
  expect(answers[0]).toMatchObject({ request_id: "p1", option_id: "allow" })
})

test("resolved permission and elicitation cards show their result without answer buttons", async ({ page }) => {
  await page.route("**/api/sessions/*/conversation**", (route) =>
    route.fulfill({
      body: `${fixtureBody}{"seq":24,"ts":1023,"kind":"permission_result","payload":{"requestId":"p1","optionId":"allow"}}\n{"seq":25,"ts":1024,"kind":"elicitation_result","payload":{"elicitationId":"e1","value":"Direct"}}\n`,
      contentType: "application/x-ndjson",
    }),
  )
  await page.goto("/sessions/local/chat-one")
  const permission = page.locator('[data-slot="permission-card"]')
  const elicitation = page.locator('[data-slot="elicitation-card"]')
  await expect(permission).toContainText("Answered: Allow once")
  await expect(permission.getByRole("button")).toHaveCount(0)
  await expect(elicitation).toContainText("Answered: Direct")
  await expect(elicitation.getByRole("button")).toHaveCount(0)
})

test("remembered permissions retain the agent's choices and show native review guidance", async ({ page }) => {
  const options = [
    { id: "once", kind: "allow_once", label: "Grant for this turn with strict auto review" },
    { id: "session", kind: "allow_always", label: "Allow for this session" },
    { id: "remember", kind: "allow_always", label: "Always allow" },
    { id: "cancel", kind: "reject_once", label: "No, and tell Codex what to do differently" },
  ]
  const entries: object[] = [{
    seq: 1, ts: 1, kind: "permission_request", payload: { requestId: "remember-1", tool: "execute", summary: "Run the test suite", options },
  }]
  await page.route("**/api/sessions/chat-one/conversation**", (route) => route.fulfill({
    body: entries.map((entry) => JSON.stringify(entry)).join("\n") + "\n", contentType: "application/x-ndjson",
  }))
  await page.route("**/api/sessions/chat-one/conversation/config-options", (route) => route.fulfill({ json: [] }))
  await page.route("**/api/sessions/chat-one/conversation/permission", (route) => {
    expect(route.request().postDataJSON()).toEqual({ request_id: "remember-1", option_id: "remember" })
    entries.push({ seq: 2, ts: 2, kind: "permission_result", payload: { requestId: "remember-1", optionId: "remember" } })
    return route.fulfill({ json: { accepted: true } })
  })
  await page.goto("/sessions/local/chat-one")
  for (const { label } of options) {
    await expect(page.getByRole("button", { name: label, exact: true })).toBeVisible()
  }
  await page.getByRole("button", { name: "Always allow", exact: true }).click()
  await expect(page.getByText(/Answered: Always allow/)).toBeVisible()
  await page.reload()
  await page.getByText("Review remembered permission", { exact: true }).click()
  await expect(page.getByText(/run \/permissions in Claude Code/)).toBeVisible()
  await expect(page.getByRole("link", { name: "Claude Code permissions" })).toHaveAttribute("href", "https://code.claude.com/docs/en/permissions#manage-permissions")
  await expect(page.getByRole("link", { name: "Codex command rules" })).toHaveAttribute("href", "https://developers.openai.com/codex/rules")
})

test("the phone request dock preserves a draft and reports an answer from another viewer", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await page.route("**/api/config", (route) => route.fulfill({ json: { conversation_events: true } }))
  await page.addInitScript(() => {
    class Feed extends EventTarget {
      static CLOSED = 2
      readyState = 1
      constructor(url: URL | string) {
        super()
        if (String(url).includes("session=chat-one")) Reflect.set(window, "chatFeed", this)
      }
      close() {}
    }
    Object.defineProperty(window, "EventSource", { value: Feed })
  })
  await page.goto("/sessions/local/chat-one")
  const dock = page.getByRole("region", { name: "Requests from the agent" })
  const composer = page.getByRole("textbox", { name: "Message" })
  await composer.fill("My draft")
  await expect(dock).toContainText("Request 1 of 2")
  await dock.getByRole("button", { name: "Next request" }).click()
  await expect(dock).toContainText("Request 2 of 2")
  await dock.getByRole("button", { name: "Previous request" }).click()
  await expect(composer).toHaveValue("My draft")
  await page.waitForFunction(() => Boolean(Reflect.get(window, "chatFeed")))
  await page.evaluate(() => Reflect.get(window, "chatFeed").dispatchEvent(new MessageEvent("conversation", {
    data: JSON.stringify({ seq: 99, ts: 1099, kind: "permission_result", payload: { requestId: "p1", optionId: "allow" } }),
  })))
  await expect(dock).toContainText("Answered elsewhere")
  await expect(dock.getByRole("button", { name: "Allow once" })).toHaveCount(0)
})

test("a working activity row without a thought aligns counts next to the chevron", async ({ page }) => {
  const now = Date.now()
  const entries = [
    { seq: 1, ts: now, kind: "prompt", payload: { text: { text: "Check the queue" } } },
    { seq: 2, ts: now, kind: "tool_call", payload: { toolCallId: "one", title: "Read worker.go", kind: "read", status: "completed" } },
    { seq: 3, ts: now, kind: "tool_call", payload: { toolCallId: "two", title: "Search queue", kind: "search", status: "completed" } },
  ]
  await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({
    body: entries.map((entry) => JSON.stringify(entry)).join("\n") + "\n",
    contentType: "application/x-ndjson",
  }))
  await page.goto("/sessions/local/chat-one")
  await expect(page.locator('[data-slot="thread-working"]')).toBeVisible()
  const summary = page.locator('[data-slot="tool-group"] > summary')
  const counts = summary.getByText("1 read · 1 search")
  await expect(counts).toBeVisible()
  const [chevron, label] = await Promise.all([summary.locator("svg").boundingBox(), counts.boundingBox()])
  expect(label!.x - (chevron!.x + chevron!.width)).toBeLessThanOrEqual(8)
  await summary.press("Enter")
  await expect(summary).toHaveAttribute("aria-expanded", "true")
})

test("a long thought title leaves the activity counts readable beside the chevron", async ({ page }) => {
  const entries = [
    { seq: 1, ts: 1000, kind: "agent_thought_chunk", payload: { text: { text: "Checking whether the hourly bucketing and the heatmap both use the viewer's local day boundary on a UTC runner, which would split one hour across two days" } } },
    { seq: 2, ts: 2000, kind: "tool_call", payload: { toolCallId: "one", title: "bun run test", kind: "execute", status: "completed", rawInput: { command: "bun run test" } } },
  ]
  await page.setViewportSize({ width: 390, height: 844 })
  await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({ body: entries.map((entry) => JSON.stringify(entry)).join("\n") + "\n", contentType: "application/x-ndjson" }))
  await page.goto("/sessions/local/chat-one")
  const summary = page.locator('[data-slot="tool-group"] > summary')
  const counts = summary.getByText("1 command")
  for (const width of [390, 1440]) {
    await page.setViewportSize({ width, height: 844 })
    for (const colorScheme of ["light", "dark"] as const) {
      await page.emulateMedia({ colorScheme })
      // Crossing the phone breakpoint remounts the pane, so measure until the new tree has settled.
      await expect(async () => {
        const [chevron, label, box] = await Promise.all([summary.locator("svg").boundingBox(), summary.locator("span").first().boundingBox(), counts.boundingBox()])
        expect(label!.x - (chevron!.x + chevron!.width)).toBeLessThanOrEqual(8)
        expect(box!.width).toBeGreaterThan(40)
      }).toPass()
    }
  }
})

test("history keeps diff and terminal output collapsed until opened", async ({ page }) => {
  await page.goto("/sessions/local/chat-one")
  const group = page.locator('[data-slot="tool-group"]')
  await expect(group).not.toHaveAttribute("open")
  await expect(group.locator(":scope > summary")).toContainText("Checking worker HTTP and gateway compression.")
  await expect(group.locator(":scope > summary")).toContainText("1 command · 2 reads · 2 searches · 1 file changed")
  await group.locator(":scope > summary").click()
  const explore = group.locator('[data-slot="explore-row"]')
  await expect(explore).not.toHaveAttribute("open")
  await expect(explore).toContainText("Explored")
  await expect(group.locator("[data-tool-row]")).toHaveCount(2)
  await explore.locator(":scope > summary").click()
  await expect(group.locator("[data-tool-row]")).toHaveCount(6)
  const diff = page.locator('[data-slot="tool-diff-block"]')
  const terminal = page.locator('[data-slot="tool-terminal-block"]')
  await expect(diff).not.toHaveAttribute("open")
  await expect(terminal).not.toHaveAttribute("open")
  await expect(page.locator('[data-slot="tool-terminal"]')).toHaveCount(0)
  await terminal.locator(":scope > summary").click()
  await expect(page.locator('[data-slot="tool-terminal"]')).toContainText("ok")
})

test("the script summary truncates and opens nested output by keyboard", async ({ page }) => {
  const command = `cat ${"long".repeat(90)}.txt`
  const code = "return 42 // script source"
  const cellId = "0123456789abcdef"
  const scriptId = `script-cell-${cellId}`
  const entries = [
    { kind: "tool_call", payload: { toolCallId: scriptId, title: "execute", rawInput: { code }, status: "in_progress" } },
    { kind: "tool_call", payload: { toolCallId: "nested", title: command, kind: "execute", rawInput: { command }, _cell: scriptId, status: "in_progress" } },
    { kind: "tool_call_update", payload: { toolCallId: "nested", _cell: scriptId, rawOutput: "nested output", status: "completed" } },
    { kind: "tool_call_update", payload: { toolCallId: scriptId, rawOutput: { cell_id: cellId, running: true }, status: "in_progress" } },
    { kind: "tool_call", payload: { toolCallId: "wait", title: "mcp__agentpack__wait_cell", rawInput: { cell_id: cellId }, status: "in_progress" } },
    { kind: "tool_call_update", payload: { toolCallId: scriptId, rawOutput: { cell_id: cellId, output: "script log", result: 42 }, status: "completed", content: [{ type: "content", content: { type: "image", blob: "a".repeat(64), mimeType: "image/png" } }] } },
    { kind: "tool_call_update", payload: { toolCallId: "wait", rawOutput: "42", status: "completed" } },
    { kind: "turn_end", payload: { stopReason: "end_turn" } },
  ]
  await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({
    body: entries.map((entry, index) => JSON.stringify({ ...entry, seq: index + 1, ts: index + 1 })).join("\n") + "\n",
    contentType: "application/x-ndjson",
  }))
  await page.goto("/sessions/local/chat-one")
  // Scripts sit in the collapsed activity group between messages.
  await page.locator('[data-slot="tool-group"] > summary').press("Enter")
  const card = page.locator('[data-slot="script-card"]')
  const summary = card.locator(":scope > summary")
  const nested = card.locator('[data-slot="tool-terminal-block"] > summary')
  const image = page.locator('[data-slot="tool-attachments"] img')
  await expect(summary).toHaveText(`Ran ${command}`)
  await expect(nested).toBeHidden()
  await expect(image).toBeVisible()
  expect(await summary.locator("span").evaluate((text) => (
    getComputedStyle(text).textOverflow === "ellipsis" && text.scrollWidth > text.clientWidth
  ))).toBe(true)
  await summary.press("Enter")
  await expect(summary).toBeFocused()
  await expect(nested).toBeVisible()
  await expect(card.locator("[data-tool-row]")).toHaveCount(1)
  await expect(card.locator('[data-slot="script-source"]')).toContainText("script source")
  expect(await card.locator('[data-slot="script-source"] pre').evaluate((pre) => getComputedStyle(pre).whiteSpace)).toBe("pre-wrap")
  await expect(card.locator('[data-slot="script-output"], [data-slot="script-result"]')).toHaveCount(0)
  await nested.press("Space")
  await expect(card.locator('[data-slot="tool-terminal"]')).toContainText("nested output")
  await summary.press("Space")
  await expect(nested).toBeHidden()
  await expect(summary).toBeFocused()
})

test("/terminal reopens a stopped chat as a terminal session", async ({ page }) => {
  let posted: unknown
  let release!: () => void
  const response = new Promise<void>((resolve) => { release = resolve })
  await page.route("**/api/sessions", async (route) => {
    if (route.request().method() === "POST") {
      posted = route.request().postDataJSON()
      await response
      return route.fulfill({ json: { ...session, id: "term-one", transport: "terminal", state: { ...session.state, running: true } } })
    }
    if (route.request().method() !== "GET") return route.fallback()
    return route.fulfill({
      json: [{ ...session, id: "chat-one", transport: "acp", state: { ...session.state, running: false } }],
    })
  })
  await page.goto("/sessions/local/chat-one")
  await expect(page.getByRole("alert")).toHaveCount(0)
  // The toolbar has no Chat/Terminal switch; the composer command is the way.
  await expect(page.getByRole("group", { name: "Session view" })).toHaveCount(0)
  await page.getByRole("textbox", { name: "Message" }).fill("/terminal")
  await page.keyboard.press("Enter")
  await expect(page).toHaveURL(/\/sessions\/local\/session-[a-f0-9]{32}$/)
  await expect(page.getByText("Opening terminal…")).toBeVisible()
  release()
  await expect(page).toHaveURL(/term-one/)
  expect(posted).toMatchObject({ transport: "terminal", directory: session.directory })
})

test("a bookmarked older chat opens outside the recent list", async ({ page }) => {
  await page.route("**/api/sessions", (route) => route.fulfill({ json: [] }))
  await page.route("**/api/sessions/chat-one", (route) => route.fulfill({
    json: { ...session, id: "chat-one", transport: "acp", ended_at: session.started_at, state: { ...session.state, running: false } },
  }))
  await page.goto("/sessions/local/chat-one")
  await expect(page.getByText("Done. The gateway will resume from the saved offset.")).toBeInViewport()
})

test("a fork opens the claimed chat while its request is pending", async ({ page }) => {
  let release!: () => void
  const response = new Promise<void>((resolve) => { release = resolve })
  const source = {
    ...session, id: "chat-one", transport: "acp", agent_session_id: "native-chat",
    agent_capabilities: { sessionCapabilities: { fork: {} } },
  }
  await page.route("**/api/sessions", (route) => route.fulfill({ json: [source] }))
  const ids: string[] = []
  await page.route("**/api/sessions/chat-one/fork", async (route) => {
    ids.push(route.request().postDataJSON().id)
    await response
    if (ids.length === 1) return route.fulfill({ status: 502, body: "Fork outcome unavailable" })
    await route.fulfill({ status: 409, body: "Cannot fork" })
  })
  await page.goto("/sessions/local/chat-one")
  await page.getByRole("textbox", { name: "Message" }).fill("/fork")
  await page.keyboard.press("Enter")
  await expect(page).toHaveURL(/\/sessions\/local\/session-[0-9a-f]{32}$/)
  await expect.poll(() => ids[0]).toMatch(/^session-[0-9a-f]{32}$/)
  await expect(page).toHaveURL(new RegExp(`${ids[0]}$`))
  release()
  await expect(page).toHaveURL(/\/sessions\/local\/chat-one$/)
  await page.getByRole("button", { name: "Retry", exact: true }).click()
  await expect.poll(() => ids.length).toBe(2)
  expect(ids[1]).toBe(ids[0])
  await expect(page.getByText("Couldn't fork conversation: Cannot fork")).toBeVisible()
  await expect(page).toHaveURL(/\/sessions\/local\/chat-one$/)
})

test("a streamed permission result resolves the card without another snapshot", async ({ page }) => {
  let snapshots = 0
  let resolveAnswer!: () => void
  const answered = new Promise<void>((resolve) => { resolveAnswer = resolve })
  await page.route("**/api/sessions/chat-one/conversation**", async (route) => {
    const url = new URL(route.request().url())
    if (url.pathname.endsWith("/config-options")) return route.fulfill({ json: [] })
    if (!url.searchParams.has("stream")) {
      snapshots++
      return route.fulfill({ body: fixtureBody, contentType: "application/x-ndjson" })
    }
    await answered
    return route.fulfill({
      body: 'id: 99\ndata: {"seq":99,"ts":1099,"kind":"permission_result","payload":{"requestId":"p1","optionId":"allow"}}\n\n',
      contentType: "text/event-stream",
    })
  })
  await page.route("**/api/sessions/*/conversation/permission", async (route) => {
    await route.fulfill({ json: { accepted: true } })
    resolveAnswer()
  })
  await page.goto("/sessions/local/chat-one")
  const allow = page.getByRole("button", { name: "Allow once" })
  await expect(allow).toBeVisible()
  const before = snapshots
  await allow.click()
  await expect(page.getByText(/Answered: Allow once/)).toBeVisible()
  expect(snapshots).toBe(before)
})

test("a failed permission answer restores the choices", async ({ page }) => {
  let release!: () => void
  const response = new Promise<void>((resolve) => { release = resolve })
  const ids: string[] = []
  await page.route("**/api/sessions/*/conversation/permission", async (route) => {
    ids.push(route.request().headers()["idempotency-key"] ?? "")
    if (ids.length > 1) return route.fulfill({ json: { accepted: true } })
    await response
    await route.fulfill({ status: 409, body: "Answer rejected" })
  })
  await page.goto("/sessions/local/chat-one")
  const allow = page.getByRole("button", { name: "Allow once" })
  await allow.click()
  await expect(page.getByText("Sending answer…")).toBeVisible()
  await expect(allow).toHaveCount(0)
  release()
  await expect(allow).toBeEnabled()
  await page.getByRole("button", { name: "Retry", exact: true }).click()
  await expect(page.getByText(/Answered: Allow once/)).toBeVisible()
  expect(ids).toEqual([expect.stringMatching(/^[a-f0-9]{32}$/), ids[0]])
})

test("escape closes message context menu without posting permission", async ({ page }) => {
  let permissionPosts = 0
  await page.route("**/api/sessions/*/conversation/permission", (route) => {
    permissionPosts += 1
    return route.fallback()
  })
  await page.goto("/sessions/local/chat-one")
  await page.getByText("I'll update the reattach path").click({ button: "right" })
  await expect(page.getByRole("menuitem", { name: "Copy" })).toBeVisible()
  await page.keyboard.press("1")
  await expect(page.getByRole("menuitem", { name: "Copy" })).toBeVisible()
  await page.keyboard.press("Escape")
  await expect(page.getByRole("menuitem", { name: "Copy" })).toHaveCount(0)
  expect(permissionPosts).toBe(0)
  const card = page.locator('[data-slot="permission-card"]').first()
  await card.focus()
  await page.keyboard.press("Escape")
  // Enter on the card itself never answers (CHT-01).
  await page.keyboard.press("Enter")
  expect(permissionPosts).toBe(0)
  await expect(page.getByRole("button", { name: "Allow once" })).toBeVisible()
})

test("phone chat detail uses Back and opens the session inspector on demand", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto("/sessions/local/chat-one")
  await expect(page.getByText("I'll update the reattach path")).toBeVisible()
  const tabs = page.getByRole("navigation", { name: "Tabs" })
  await expect(tabs).toBeHidden()
  await expect(page.getByRole("link", { name: /Back to Sessions/i })).toBeVisible()
  await expect(page.getByRole("button", { name: "Chat", exact: true })).toHaveCount(0)
  await expect(page.getByRole("button", { name: "Terminal", exact: true })).toHaveCount(0)
  const inspector = page.locator('[data-slot="conversation-inspector"]')
  await expect(inspector).toBeHidden()
  await page.getByRole("button", { name: "Show inspector" }).click()
  await expect(inspector).toBeVisible()
  expect((await inspector.boundingBox())?.width).toBe(272)
  await page.getByRole("button", { name: "Hide inspector" }).click()
  await expect(inspector).toBeHidden()
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBeTruthy()
})

test("a missing pane chunk reloads once, then offers Reload instead of loading forever", async ({ page }) => {
  let loads = 0
  page.on("load", () => { loads += 1 })
  await page.route("**/conversation-pane-*.js", (route) => route.fulfill({ status: 404, body: "" }))
  await page.goto("/sessions/local/chat-one")
  await expect(page.getByRole("button", { name: "Reload" })).toBeVisible()
  expect(loads).toBe(2)
})

test("a stalled pane chunk offers Reload after 15 s", async ({ page }) => {
  await page.clock.install()
  await page.route("**/conversation-pane-*.js", () => {}) // never answered
  await page.goto("/sessions/local/chat-one")
  await expect(page.getByText("Loading conversation…")).toBeAttached()
  await page.clock.fastForward(16_000)
  await expect(page.getByRole("button", { name: "Reload" })).toBeVisible()
})

test("scrolling up loads earlier history and keeps the reader in place", async ({ page }) => {
  const line = (seq: number) =>
    JSON.stringify(seq % 2
      ? { seq, ts: seq, kind: "user_message_chunk", payload: { text: { text: `Question ${seq}` } } }
      : { seq, ts: seq, kind: "agent_message_chunk", payload: { text: { text: `Answer ${seq}\n\nwith a second paragraph` } } })
  const body = (from: number, to: number) => Array.from({ length: to - from + 1 }, (_, i) => `${line(from + i)}\n`).join("")
  const befores: string[] = []
  await page.route("**/api/sessions/*/conversation**", (route) => {
    const before = new URL(route.request().url()).searchParams.get("before")
    if (!before) return route.fulfill({ body: body(41, 80), contentType: "application/x-ndjson", headers: { "X-Agentpack-Truncated": "true" } })
    befores.push(before)
    return route.fulfill({ body: body(1, 40), contentType: "application/x-ndjson" })
  })
  await page.goto("/sessions/local/chat-one")
  const thread = page.getByRole("region", { name: "Conversation" }).or(page.getByLabel("Conversation", { exact: true })).first()
  await expect(page.getByText("Answer 80")).toBeInViewport()
  await expect(page.getByText("Question 1", { exact: true })).toHaveCount(0)

  await thread.evaluate((element) => (element.scrollTop = 0))
  await expect(page.getByText("Beginning of conversation")).toHaveCount(1)
  await expect(page.getByText("Question 1", { exact: true })).toHaveCount(1)
  // The message the reader was on stays on screen; older ones are above it.
  await expect(page.getByText("Question 41", { exact: true })).toBeInViewport()
  expect(befores).toEqual(["41"])
})

test("a first page that starts mid-turn loads back to the turn's prompt", async ({ page }) => {
  await page.route("**/api/sessions/*/conversation**", (route) => {
    const before = new URL(route.request().url()).searchParams.get("before")
    const entry = before
      ? { seq: 1, ts: 1, kind: "prompt", payload: { text: { text: "Audit the app" } } }
      : { seq: 2, ts: 2, kind: "agent_message_chunk", payload: { text: { text: "Still working" } } }
    return route.fulfill({ body: JSON.stringify(entry) + "\n", contentType: "application/x-ndjson", headers: before ? {} : { "X-Agentpack-Truncated": "true" } })
  })
  await page.goto("/sessions/local/chat-one")
  await expect(page.getByText("Still working")).toBeVisible()
  await expect(page.getByText("Audit the app")).toBeVisible()
})

const subagentsBody = readFileSync(join(dirname(fileURLToPath(import.meta.url)), "../../testdata/acp/subagents.jsonl"), "utf8")

test("attached images survive switching chats and coming back", async ({ page }) => {
  await page.route("**/api/sessions", (route) => {
    if (route.request().method() !== "GET") return route.fallback()
    return route.fulfill({ json: [{ ...session, id: "chat-one", transport: "acp" }, { ...session, id: "chat-two", transport: "acp", name: "Other chat" }] })
  })
  await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({ body: "", contentType: "application/x-ndjson" }))
  await page.route("**/api/sessions/*/conversation/config-options", (route) => route.fulfill({ json: [] }))
  await page.route("**/api/sessions/*/conversation/blobs", (route) => route.fulfill({ json: { sha: "b".repeat(64) } }))
  await page.goto("/sessions/local/chat-one")
  await page.getByRole("textbox", { name: "Message" }).evaluate((input, bytes) => {
    const clipboardData = new DataTransfer()
    clipboardData.items.add(new File([Uint8Array.from(bytes)], "diagram.png", { type: "image/png" }))
    input.dispatchEvent(new ClipboardEvent("paste", { bubbles: true, cancelable: true, clipboardData }))
  }, [...conversationImage])
  await expect(page.getByText("Image attached · diagram.png")).toBeVisible()
  await page.goto("/sessions/local/chat-two")
  await expect(page.getByText("Image attached")).toHaveCount(0)
  await page.goto("/sessions/local/chat-one")
  await expect(page.getByText("Image attached · diagram.png")).toBeVisible()
  // The restored preview comes from the server, not a dead blob: URL.
  await expect(page.locator(`img[src*="/blobs/${"b".repeat(64)}"]`)).toBeVisible()
})

test("a PDF can be attached and sent without a message", async ({ page }) => {
  const sha = "c".repeat(64)
  const pdf = Buffer.from("%PDF-1.7\n")
  await page.route("**/api/sessions/*/conversation**", (route) =>
    route.fulfill({ body: "", contentType: "application/x-ndjson" }),
  )
  await page.route("**/api/sessions/*/conversation/blobs", (route) => {
    expect(route.request().postDataBuffer()).toEqual(pdf)
    return route.fulfill({ json: { sha, mime: "application/pdf" } })
  })
  let posted: unknown
  await page.route("**/api/sessions/*/conversation/prompt/images", (route) => {
    posted = route.request().postDataJSON()
    return route.fulfill({ json: { accepted: true } })
  })
  await page.goto("/sessions/local/chat-one")
  const dataTransfer = await page.evaluateHandle(() => {
    const data = new DataTransfer()
    data.items.add(new File(["%PDF-1.7\n"], "report.pdf", { type: "application/pdf" }))
    return data
  })
  const message = page.getByRole("textbox", { name: "Message" })
  await message.dispatchEvent("dragover", { dataTransfer })
  await message.dispatchEvent("drop", { dataTransfer })
  await expect(page.getByText("File attached · report.pdf")).toBeVisible()
  await page.getByRole("button", { name: "Send", exact: true }).click()
  await expect.poll(() => posted).toMatchObject({ text: "", images: [{ sha, name: "report.pdf", width: 0, height: 0 }] })
})

test("history replay does not animate", async ({ page }) => {
  await page.clock.install()
  await page.goto("/sessions/local/chat-one")
  await expect(page.getByText("Done. The gateway will resume from the saved offset.")).toBeVisible()
  await expect(page.locator(".thread-enter, .tool-enter")).toHaveCount(0)
})

test("subagents show as cards, open in the main view, and Back returns", async ({ page }) => {
  await page.route("**/api/sessions", (route) => {
    if (route.request().method() !== "GET") return route.fallback()
    return route.fulfill({ json: [{ ...session, id: "chat-one", transport: "acp", subagents: [{ id: "sub-review", title: "Review", state: "running", started_at: Date.now() }] }] })
  })
  await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({ body: subagentsBody, contentType: "application/x-ndjson" }))
  await page.route("**/api/sessions/*/conversation/config-options", (route) => route.fulfill({ json: [] }))
  await page.goto("/sessions/local/chat-one")
  const cards = page.locator('[data-slot="subagent-card"]')
  await expect(cards).toHaveCount(2)
  await expect(page.getByText("2 subagents")).toBeVisible()
  // Child output stays in the child.
  await expect(page.getByText("Searching the worker routes.")).toHaveCount(0)

  await page.getByRole("button", { name: "Open Explore" }).click()
  await expect(page).toHaveURL(/sub=sub-explore/)
  await expect(page.getByText("Searching the worker routes.")).toBeVisible()
  await expect(page.locator('[data-slot="subagent-task"]')).toContainText("Find where POST /conversation/cancel is handled.")
  await page.getByRole("button", { name: "Back to the conversation" }).click()
  await expect(page).not.toHaveURL(/sub=/)

  // From the sidebar child row, then Esc.
  await page.locator('[data-subagent-row="sub-review"]').click()
  await expect(page).toHaveURL(/sub=sub-review/)
  await page.locator("body").press("Escape")
  await expect(page).not.toHaveURL(/sub=/)
})

test("phone: a subagent's sidebar row opens it full-screen", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await page.route("**/api/sessions", (route) => {
    if (route.request().method() !== "GET") return route.fallback()
    return route.fulfill({ json: [{ ...session, id: "chat-one", transport: "acp", subagents: [{ id: "sub-review", title: "Review", state: "running" }] }] })
  })
  await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({ body: subagentsBody, contentType: "application/x-ndjson" }))
  await page.route("**/api/sessions/*/conversation/config-options", (route) => route.fulfill({ json: [] }))
  await page.goto("/sessions")
  await page.getByRole("button", { name: "All sessions" }).click()
  await page.locator('[data-subagent-row="sub-review"]').click()
  await expect(page).toHaveURL(/sub=sub-review/)
  await expect(page.getByText("Running the cancel tests.")).toBeVisible()
})

test("Enter queues while the agent works and ⌘Enter steers", async ({ page }) => {
  const posts: Record<string, unknown>[] = []
  await page.route("**/api/sessions", (route) => {
    if (route.request().method() !== "GET") return route.fallback()
    return route.fulfill({ json: [{ ...session, id: "chat-one", transport: "acp" }] })
  })
  const working = [
    { seq: 1, ts: 1000, kind: "prompt", payload: { text: { text: "Go" } } },
    { seq: 2, ts: 1001, kind: "agent_message_chunk", payload: { text: { text: "On it" } } },
    { seq: 3, ts: 1002, kind: "queued_prompt", payload: { queueId: "q1", text: { text: "Then add tests" } } },
  ].map((entry) => JSON.stringify(entry)).join("\n")
  await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({ body: working, contentType: "application/x-ndjson" }))
  await page.route("**/api/sessions/*/conversation/config-options", (route) => route.fulfill({ json: [] }))
  await page.route("**/api/sessions/*/conversation/prompt", (route) => {
    posts.push(route.request().postDataJSON() as Record<string, unknown>)
    return route.fulfill({ json: { accepted: true, queued: "q2" } })
  })
  await page.goto("/sessions/local/chat-one")
  await expect(page.locator('[data-slot="prompt-queue"]')).toContainText("Then add tests")
  await expect(page.getByRole("button", { name: "Send now" })).toBeVisible()
  const message = page.getByRole("textbox", { name: "Message" })
  await message.fill("queue me")
  await message.press("Enter")
  await expect.poll(() => posts.length).toBe(1)
  expect(posts[0]).toMatchObject({ text: "queue me" })
  expect(posts[0]!.steer).toBeUndefined()
  await message.fill("/comp")
  await expect(page.getByRole("option", { name: /\/compact/ })).toBeVisible()
  await message.press("ControlOrMeta+Enter")
  await expect.poll(() => posts.length).toBe(2)
  expect(posts[1]).toMatchObject({ text: "/comp", steer: true })
  let steered = ""
  let release!: () => void
  const response = new Promise<void>((resolve) => { release = resolve })
  await page.route("**/api/sessions/*/conversation/queue/*/steer", async (route) => {
    steered = route.request().url()
    await response
    return route.fulfill({ status: 409, body: "Cannot steer" })
  })
  await message.fill("")
  await page.getByRole("button", { name: "Send now" }).click()
  await expect(page.getByText("Steering next:", { exact: true })).toBeVisible()
  await expect.poll(() => steered).toContain("/queue/q1/steer")
  release()
  await expect(page.getByRole("button", { name: "Send now" })).toBeEnabled()
  expect(posts).toHaveLength(2)
})

// OWNER REQUIREMENT: removed once by an audit (fdc2f019) together with its test; do not remove either.
test("OWNER REQUIREMENT: Enter on an empty composer sends the queued message now", async ({ page }) => {
  const posts: Record<string, unknown>[] = []
  const steers: string[] = []
  const working = [
    { seq: 1, ts: 1000, kind: "prompt", payload: { text: { text: "Go" } } },
    { seq: 2, ts: 1001, kind: "queued_prompt", payload: { queueId: "q1", text: { text: "Then add tests" } } },
  ].map((entry) => JSON.stringify(entry)).join("\n")
  await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({ body: working, contentType: "application/x-ndjson" }))
  await page.route("**/api/sessions/*/conversation/config-options", (route) => route.fulfill({ json: [] }))
  await page.route("**/api/sessions/*/conversation/prompt", (route) => {
    posts.push(route.request().postDataJSON() as Record<string, unknown>)
    return route.fulfill({ json: { accepted: true, queued: "q2" } })
  })
  let release!: () => void
  const response = new Promise<void>((resolve) => { release = resolve })
  await page.route("**/api/sessions/*/conversation/queue/*/steer", async (route) => {
    steers.push(route.request().url())
    await response
    return route.fulfill({ json: {} })
  })
  await page.goto("/sessions/local/chat-one")
  const message = page.getByRole("textbox", { name: "Message" })
  await expect(message).toHaveAttribute("placeholder", "Queue a message")
  await message.press("Enter")
  await expect(page.getByText("Steering next:", { exact: true })).toBeVisible()
  await expect.poll(() => steers).toEqual([expect.stringContaining("/queue/q1/steer")])
  release()
  await expect(page.getByRole("button", { name: "Send now" })).toBeEnabled()

  // Holding Enter after typing sends the typed message once, and the repeat does not also send the queued one.
  await message.fill("one more")
  await page.keyboard.down("Enter")
  await expect(message).toHaveValue("")
  await page.keyboard.down("Enter")
  await page.keyboard.up("Enter")
  await expect.poll(() => posts.length).toBe(1)
  expect(posts[0]!.steer).toBeUndefined()
  expect(steers).toHaveLength(1)
})

test("an open question queues Enter, and sending now dismisses it", async ({ page }) => {
  const posts: Record<string, unknown>[] = []
  let steers = 0
  await page.route("**/api/config", (route) => route.fulfill({ json: { conversation_events: true } }))
  await page.addInitScript(() => {
    class Feed extends EventTarget {
      static CLOSED = 2
      readyState = 1
      constructor(url: URL | string) {
        super()
        if (String(url).includes("session=chat-one")) Reflect.set(window, "chatFeed", this)
      }
      close() {}
    }
    Object.defineProperty(window, "EventSource", { value: Feed })
  })
  await page.route("**/api/sessions", (route) => {
    if (route.request().method() !== "GET") return route.fallback()
    return route.fulfill({ json: [{ ...session, id: "chat-one", transport: "acp", agent_capabilities: { steering: true } }] })
  })
  const held = [
    { seq: 1, ts: 1000, kind: "prompt", payload: { text: { text: "Go" } } },
    { seq: 2, ts: 1001, kind: "permission_request", payload: { requestId: "p1", tool: "Bash", summary: "Run tests", options: [{ id: "allow", label: "Allow once" }] } },
    { seq: 3, ts: 1002, kind: "queued_prompt", payload: { queueId: "q1", text: { text: "Then add tests" } } },
  ].map((entry) => JSON.stringify(entry)).join("\n")
  await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({ body: held + "\n", contentType: "application/x-ndjson" }))
  await page.route("**/api/sessions/*/conversation/config-options", (route) => route.fulfill({ json: [] }))
  await page.route("**/api/sessions/*/conversation/prompt", (route) => {
    posts.push(route.request().postDataJSON() as Record<string, unknown>)
    return route.fulfill({ json: { accepted: true, queued: "q2" } })
  })
  await page.route("**/api/sessions/*/conversation/queue/*/steer", (route) => {
    steers++
    return route.fulfill({ json: {} })
  })
  await page.goto("/sessions/local/chat-one")
  const dismisses = "Send now dismisses the question and sends."
  const message = page.getByRole("textbox", { name: "Message" })
  await expect(message).toHaveAttribute("placeholder", "Queue a message")
  await expect(page.locator('[data-slot="prompt-queue"]')).toContainText(dismisses)
  await expect(page.getByRole("button", { name: "Send now" })).toHaveAttribute("title", dismisses)
  await message.press("Enter")
  await message.fill("after the answer")
  await expect(page.getByRole("button", { name: "Queue", exact: true })).toHaveAttribute("title", new RegExp(dismisses))
  await message.press("Enter")
  await expect.poll(() => posts.length).toBe(1)
  expect(posts[0]!.steer).toBeUndefined()
  await message.fill("do this instead")
  await message.press("Control+Enter")
  await expect.poll(() => posts.length).toBe(2)
  expect(posts[1]).toMatchObject({ text: "do this instead", steer: true })
  expect(steers).toBe(0)

  // The worker cancels the turn, then sends the message: the dismissed question just goes away.
  const dock = page.getByRole("region", { name: "Requests from the agent" })
  await expect(dock).toBeVisible()
  await page.waitForFunction(() => Boolean(Reflect.get(window, "chatFeed")))
  await page.evaluate(() => {
    for (const entry of [
      { seq: 4, ts: 1003, kind: "permission_result", payload: { requestId: "p1", cancelled: true } },
      { seq: 5, ts: 1004, kind: "turn_end", payload: { stopReason: "cancelled" } },
      { seq: 6, ts: 1005, kind: "prompt", payload: { text: { text: "do this instead" } } },
    ]) Reflect.get(window, "chatFeed").dispatchEvent(new MessageEvent("conversation", { data: JSON.stringify(entry) }))
  })
  await expect(dock).toHaveCount(0)
})

test("⌘Enter submits the composer even while slash hints are open", async ({ page }) => {
  const posts: Record<string, unknown>[] = []
  const commands = '{"seq":1,"ts":1000,"kind":"available_commands_update","payload":{"availableCommands":[{"name":"ponytail","description":"Minimal change"}]}}\n'
  await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({ body: commands, contentType: "application/x-ndjson" }))
  await page.route("**/api/sessions/*/conversation/config-options", (route) => route.fulfill({ json: [] }))
  await page.route("**/api/sessions/*/conversation/prompt", (route) => {
    posts.push(route.request().postDataJSON() as Record<string, unknown>)
    return route.fulfill({ json: { accepted: true } })
  })
  await page.goto("/sessions/local/chat-one")
  const message = page.getByRole("textbox", { name: "Message" })
  await message.fill("fix this /pony")
  await expect(page.locator('[data-slot="composer-hints"]')).toBeVisible()
  await message.press("ControlOrMeta+Enter")
  await expect.poll(() => posts.length).toBe(1)
  expect(posts[0]).toMatchObject({ text: "fix this /pony" })
})

test("the composer continues a chat with another agent", async ({ page }) => {
  let body: unknown
  await page.route("**/api/sessions", (route) => {
    if (route.request().method() !== "GET") return route.fallback()
    return route.fulfill({ json: [{ ...session, id: "chat-one", transport: "acp", harness: "claude" }] })
  })
  await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({ body: "", contentType: "application/x-ndjson" }))
  await page.route("**/api/sessions/*/conversation/config-options", (route) => route.fulfill({ json: [] }))
  await page.route("**/api/agents", (route) => route.fulfill({
    json: { agents: [{ harness: "grok", installed: false, signed_in: false }] },
  }))
  await page.route("**/api/sessions/chat-one/harness", (route) => {
    body = route.request().postDataJSON()
    return route.fulfill({ json: { ...session, id: "chat-one", transport: "acp", harness: "codex" } })
  })
  await page.goto("/sessions/local/chat-one")
  await page.locator('[data-slot="composer-controls"]').getByRole("button", { name: "Claude", exact: true }).click()
  await page.locator('[data-slot="popover-content"]').getByRole("button", { name: "Options" }).click()
  await page.getByRole("menuitem", { name: "Continue with" }).click()
  await expect(page.getByRole("menuitemradio", { name: "Claude" })).toBeDisabled()
  await expect(page.getByRole("menuitemradio", { name: /Grok · Not installed/ })).toBeDisabled()
  await page.getByRole("menuitemradio", { name: "Codex" }).click()
  const review = page.getByRole("alertdialog", { name: "Switch to Codex?" })
  await expect(review).toContainText("Your next message goes to Codex with a summary of this conversation.")
  expect(body).toBeUndefined()
  await review.getByRole("button", { name: "Switch to Codex" }).click()
  await expect.poll(() => body).toEqual({ harness: "codex" })
})

test("creating a pull request confirms the push and leaves a link after reload", async ({ page }) => {
  const url = "https://github.com/example/gateway/compare/main...fix/login-loop"
  let pushes = 0
  await page.route("**/api/sessions/chat-one/git", (route) => route.fulfill({
    json: { available: true, worktree: true, branch: "fix/login-loop", ahead: 1 },
  }))
  await page.route("**/api/sessions/chat-one/git/pr", (route) => {
    pushes++
    return route.fulfill({ json: { pushed: true, created: false, url } })
  })
  await page.goto("/sessions/local/chat-one")
  await page.getByRole("button", { name: "Chat actions" }).click()
  await page.getByRole("menuitem", { name: "Create pull request…" }).click()
  const confirm = page.getByRole("alertdialog", { name: "Create pull request?" })
  await expect(confirm).toContainText("Pushes branch fix/login-loop to origin.")
  expect(pushes).toBe(0)
  await confirm.getByRole("button", { name: "Create pull request" }).click()
  await expect.poll(() => pushes).toBe(1)
  await page.reload()
  await page.getByRole("button", { name: "Chat actions" }).click()
  await expect(page.getByRole("menuitem", { name: "Open GitHub compare" })).toHaveAttribute("href", url)
  expect(pushes).toBe(1)
})

test("a starting chat shows the last agent choices before its worker is ready", async ({ page }) => {
  await page.route("**/api/sessions", (route) => route.fulfill({
    json: [{ ...session, id: "chat-one", transport: "acp", conversation_state: "starting", state: { ...session.state, running: false } }],
  }))
  await page.route("**/api/sessions/chat-one/conversation**", (route) =>
    route.fulfill({ body: "", contentType: "application/x-ndjson" }),
  )
  await page.route("**/api/agent-snapshot?*", (route) => route.fulfill({
    json: {
      config: {
        configOptions: [{
          type: "select", id: "model", name: "Model", category: "model", currentValue: "sonnet",
          options: [{ value: "sonnet", name: "Sonnet" }, { value: "opus", name: "Opus" }],
        }],
      },
      commands: { availableCommands: [{ name: "review" }] },
    },
  }))
  let posted: unknown
  await page.route("**/api/sessions/chat-one/conversation/config", (route) => {
    posted = route.request().postDataJSON()
    return route.fulfill({ json: { accepted: true } })
  })
  await page.goto("/sessions/local/chat-one")
  const control = page.locator('[data-slot="composer-controls"] [data-slot="model-effort"]')
  await expect(control).toHaveAttribute("title", "Provisional until the agent starts")
  await control.click()
  await page.locator('[data-slot="popover-content"]').getByRole("button", { name: "Sonnet" }).click()
  await page.getByRole("menuitemradio", { name: "Opus" }).click()
  await expect.poll(() => posted).toEqual({ key: "model", value: "opus" })
  await expect(control).toHaveText("Opus")
})

test("a starting chat accepts messages without offering to interrupt startup", async ({ page }) => {
  await page.route("**/api/sessions", (route) => route.fulfill({
    json: [{ ...session, id: "chat-one", transport: "acp", conversation_state: "starting" }],
  }))
  const queued = { seq: 1, ts: 1000, kind: "queued_prompt", payload: { queueId: "first", text: { text: "First message" } } }
  await page.route("**/api/sessions/chat-one/conversation**", (route) =>
    route.fulfill({ body: JSON.stringify(queued) + "\n", contentType: "application/x-ndjson" }),
  )
  let posted: unknown
  await page.route("**/api/sessions/chat-one/conversation/prompt", (route) => {
    posted = route.request().postDataJSON()
    return route.fulfill({ json: { accepted: true, queued: route.request().headers()["idempotency-key"] } })
  })
  await page.goto("/sessions/local/chat-one")
  await expect(page.getByRole("list", { name: "Queued messages" })).toContainText("First message")
  await expect(page.getByRole("button", { name: "Send now" })).toHaveCount(0)
  const composer = page.getByRole("textbox", { name: "Message" })
  await composer.fill("A follow-up before startup finishes")
  await expect(page.getByRole("button", { name: "Queue", exact: true })).toBeEnabled()
  await composer.press("Control+Enter")
  await expect.poll(() => posted).toEqual({ text: "A follow-up before startup finishes" })
})

test("a sent message shows before the gateway answers, and a failure puts it back in the composer", async ({ page }) => {
  const ids: Array<string | undefined> = []
  let release: (() => void) | undefined
  const idle = [
    { seq: 1, ts: 1000, kind: "prompt", payload: { text: { text: "Go" } } },
    { seq: 2, ts: 1001, kind: "turn_end", payload: { stopReason: "end_turn" } },
  ].map((entry) => JSON.stringify(entry)).join("\n")
  await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({ body: idle, contentType: "application/x-ndjson" }))
  await page.route("**/api/sessions/*/conversation/config-options", (route) => route.fulfill({ json: [] }))
  await page.route("**/api/sessions/*/conversation/prompt", (route) => new Promise<void>((resolve) => {
    ids.push(route.request().headers()["idempotency-key"])
    release = () => resolve(route.fulfill({ status: 500, body: "agent unavailable" }))
  }))
  await page.goto("/sessions/local/chat-one")
  const message = page.getByRole("textbox", { name: "Message" })
  await message.fill("ship the fix")
  await message.press("Enter")
  const thread = page.getByLabel("Conversation")
  await expect(message).toHaveValue("")
  await expect(thread.getByText("ship the fix")).toBeVisible()
  await expect.poll(() => release).toBeDefined()
  release!()
  await expect(message).toHaveValue("ship the fix")
  await expect(thread.getByText("ship the fix")).toHaveCount(0)
  await page.getByRole("button", { name: "Retry", exact: true }).click()
  await expect(message).toHaveValue("")
  await expect(thread.getByText("ship the fix")).toBeVisible()
  await expect.poll(() => ids.length).toBe(2)
  expect(ids[0]).toMatch(/^[a-f0-9]{32}$/)
  expect(ids[1]).toBe(ids[0])
  release!()
  await expect(message).toHaveValue("ship the fix")
})

test("the replicated session row shows a turn before its log arrives", async ({ page }) => {
  await page.route("**/api/sessions", (route) => route.fulfill({
    json: [{ ...session, id: "chat-one", transport: "acp", conversation_state: "working" }],
  }))
  await page.route("**/api/sessions/chat-one/conversation", () => undefined)
  let cancels = 0
  await page.route("**/api/sessions/chat-one/conversation/cancel", (route) => {
    cancels += 1
    return route.fulfill({ json: {} })
  })
  await page.goto("/sessions/local/chat-one")
  await expect(page.getByRole("button", { name: "Stop turn", exact: true })).toBeVisible()
  // ⌘. / Ctrl+. stops the turn even when the composer isn't focused; Escape no longer does (CHT-02).
  await page.locator("body").press("Escape")
  await page.locator("body").press("ControlOrMeta+Period")
  await expect.poll(() => cancels).toBe(1)
})

test("a stopped chat shows why it stopped, not an update banner", async ({ page }) => {
  await page.route("**/api/sessions", (route) => {
    if (route.request().method() !== "GET") return route.fallback()
    return route.fulfill({ json: [{ ...session, id: "chat-one", harness: "agy", transport: "acp", ended_at: session.started_at, state: { ...session.state, running: false, exit_code: 1 } }] })
  })
  const notice = { sessionUpdate: "notice", severity: "error", title: "Could not start agy", description: "Antigravity is not signed in on gigacomp." }
  await page.route("**/api/sessions/*/conversation**", (route) =>
    route.fulfill({ body: `${JSON.stringify({ seq: 1, ts: 1, kind: "notice", payload: notice })}\n`, contentType: "application/x-ndjson" }),
  )
  // A stopped chat has no worker, so the gateway has nothing to answer options with.
  await page.route("**/api/sessions/*/conversation/config-options", (route) => route.fulfill({ status: 404, body: "session unavailable" }))
  await page.goto("/sessions/local/chat-one")
  await expect(page.getByText("Antigravity is not signed in on gigacomp.")).toBeVisible()
  await expect(page.getByText(/needs an update/)).toHaveCount(0)
})

test("archived chat shows saved history without resume or terminal controls", async ({ page }) => {
  await page.route("**/api/sessions", (route) => route.fulfill({
    json: [{ ...session, id: "chat-one", transport: "acp", archived_at: "2026-11-24T20:00:00Z", ended_at: session.started_at, state: { ...session.state, running: false } }],
  }))
  await page.goto("/sessions/local/chat-one")
  await expect(page.getByText("In History · read-only", { exact: true }).first()).toBeVisible()
  await expect(page.getByRole("textbox", { name: "Message" })).toHaveCount(0)
  await expect(page.getByRole("button", { name: "Resume", exact: true })).toHaveCount(0)
  await expect(page.getByRole("button", { name: "Terminal", exact: true })).toHaveCount(0)
})

test("expired Claude sign-in on a running chat leaves the restart to the gateway", async ({ page }) => {
  await page.clock.install()
  const step = { id: "claude-login", url: "https://claude.ai/oauth/authorize", input: "code", state: "waiting" }
  const notice = {
    seq: 3, ts: 3, kind: "notice", payload: {
      title: "The agent could not run this prompt",
      description: '{"code":-32000,"message":"Authentication required"}',
    },
  }
  await page.route("**/api/sessions", (route) => route.fulfill({
    json: [{ ...session, id: "chat-one", harness: "claude", transport: "acp", conversation_state: "idle", state: { ...session.state, running: true } }],
  }))
  await page.route("**/api/sessions/chat-one/conversation", (route) => route.fulfill({
    body: JSON.stringify(notice) + "\n", contentType: "application/x-ndjson",
  }))
  await page.route("**/api/agents", (route) => route.fulfill({
    json: { agents: [{ harness: "claude", installed: true, signed_in: false, methods: [{ id: "claudeai", label: "Claude account" }] }] },
  }))
  await page.route("**/api/agents/claude/login", (route) => route.fulfill({ json: step }))
  let pasted: unknown, restarted: unknown
  await page.route("**/api/agents/claude/login/claude-login", (route) => {
    if (route.request().method() === "POST") pasted = route.request().postDataJSON()
    return route.fulfill({ json: { ...step, state: pasted ? "done" : "waiting" } })
  })
  await page.route("**/api/sessions/chat-one/restart", (route) => {
    restarted = route.request().postDataJSON()
    return route.fulfill({ json: { restarted: true } })
  })
  await page.goto("/sessions/local/chat-one")
  const card = page.getByRole("group", { name: "Sign in to Claude" })
  await card.getByRole("button", { name: "Sign in with Claude account" }).click()
  await card.getByLabel(/Paste the code/).fill("test-code")
  await card.getByRole("button", { name: "Continue" }).click()
  await expect.poll(() => pasted).toEqual({ input: "test-code" })
  await page.clock.runFor(2500)
  // The gateway restarts every chat that waited for this sign-in, on every machine; this tab must not too.
  expect(restarted).toBeUndefined()
})

test("a chat whose agent isn't signed in signs it in and then starts", async ({ page }) => {
  await page.clock.install()
  await page.route("**/api/sessions", (route) => {
    if (route.request().method() !== "GET") return route.fallback()
    return route.fulfill({ json: [{ ...session, id: "chat-one", harness: "agy", transport: "acp", ended_at: session.started_at, state: { ...session.state, running: false, exit_code: 1 } }] })
  })
  const notice = { sessionUpdate: "notice", severity: "error", title: "Could not start agy", description: "Antigravity is not signed in on gigacomp.", code: "auth_required", harness: "agy", methods: [{ id: "google", label: "Google account" }] }
  await page.route("**/api/sessions/*/conversation**", (route) =>
    route.fulfill({ body: `${JSON.stringify({ seq: 1, ts: 1, kind: "notice", payload: notice })}\n`, contentType: "application/x-ndjson" }),
  )
  const step = { id: "login-1", url: "https://accounts.google.com/o/oauth2/auth?x=1", input: "url", state: "waiting" }
  let started: unknown, pasted: unknown, resumed: unknown
  let signedIn = false
  await page.route("**/api/agents/agy/login", (route) => {
    started = route.request().postDataJSON()
    return route.fulfill({ json: step })
  })
  await page.route("**/api/agents/agy/login/login-1", (route) => {
    if (route.request().method() === "POST") {
      pasted = route.request().postDataJSON()
      signedIn = true
    }
    return route.fulfill({ json: { ...step, state: signedIn ? "done" : "waiting" } })
  })
  await page.route("**/api/sessions/chat-one/resume", (route) => {
    resumed = route.request().postDataJSON()
    return route.fulfill({ json: { ...session, id: "chat-one", harness: "agy", transport: "acp", conversation_state: "starting" } })
  })
  await page.goto("/sessions/local/chat-one")
  await page.getByRole("textbox", { name: "Message" }).fill("hello agy")
  const card = page.getByRole("group", { name: "Sign in to Antigravity" })
  await expect(card).toContainText("Antigravity is not signed in on gigacomp.")
  await card.getByRole("button", { name: "Sign in with Google account" }).click()
  expect(started).toEqual({ method: "google" })
  await expect(card.getByRole("link", { name: "Open sign-in page" })).toHaveAttribute("href", step.url)
  await card.getByLabel(/Paste the address the page lands on/).fill("https://antigravity.google/oauth-callback?code=abc")
  await card.getByRole("button", { name: "Continue" }).click()
  await expect.poll(() => pasted).toEqual({ input: "https://antigravity.google/oauth-callback?code=abc" })
  await page.clock.runFor(2500)
  await expect.poll(() => resumed).toEqual({ text: "" })
  await expect(page.getByRole("textbox", { name: "Message" })).toHaveValue("hello agy")
})

test("a message to a stopped chat resumes that chat", async ({ page }) => {
  const stopped = { ...session, id: "chat-one", transport: "acp", agent_session_id: "agent-1", ended_at: session.started_at, state: { ...session.state, running: false } }
  let resumed: unknown
  let release!: () => void
  const response = new Promise<void>((resolve) => { release = resolve })
  await page.route("**/api/sessions", (route) => route.fulfill({ json: [resumed ? { ...stopped, ended_at: undefined, conversation_state: "starting" } : stopped] }))
  await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({ body: "", contentType: "application/x-ndjson" }))
  await page.route("**/api/sessions/chat-one/resume", async (route) => {
    await response
    resumed = route.request().postDataJSON()
    return route.fulfill({ json: { ...stopped, ended_at: undefined, conversation_state: "starting" } })
  })
  await page.goto("/sessions/local/chat-one")
  const composer = page.getByRole("textbox", { name: "Message" })
  await expect(page.getByText(/^Stopped · /)).toBeVisible()
  await expect(page.getByRole("button", { name: "Resume", exact: true })).toBeVisible()
  await composer.fill("continue")
  await page.keyboard.press("Enter")
  await expect(composer).toHaveValue("continue")
  await expect(page.getByLabel("Conversation", { exact: true }).getByText("continue", { exact: true })).toBeVisible()
  release()
  await expect.poll(() => resumed).toEqual({ text: "continue" })
  await expect(composer).toHaveValue("")
  await expect(page).toHaveURL(/\/sessions\/local\/chat-one/)
  await expect(page.getByPlaceholder("Queue a message while the agent connects…")).toBeVisible()
})

test("an Oh My Pi chat switches to a role's model and thinking from the model menu", async ({ page }) => {
  const posted: Record<string, unknown>[] = []
  await page.route("**/api/sessions", (route) => {
    if (route.request().method() !== "GET") return route.fallback()
    return route.fulfill({ json: [{ ...session, id: "chat-one", harness: "omp", transport: "acp" }] })
  })
  await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({ body: "", contentType: "application/x-ndjson" }))
  await page.route("**/api/sessions/*/conversation/config-options", (route) => route.fulfill({
    json: {
      configOptions: [
        { type: "select", id: "model", name: "Model", category: "model", currentValue: "anthropic/opus", options: [
          { value: "anthropic/opus", name: "Claude Opus" },
          { value: "anthropic/haiku", name: "Claude Haiku" },
          { value: "openai/gpt", name: "GPT", disabledReason: "Provider sign-in required" },
        ] },
        { type: "select", id: "thinking", name: "Thinking", category: "thought_level", currentValue: "high", options: [{ value: "low", name: "Low" }, { value: "high", name: "High" }] },
      ],
    },
  }))
  await page.route("**/api/omp/settings", (route) => route.fulfill({ json: { version: "18.20.2", schema: [], values: {}, network: { "modelRoles.smol": "anthropic/haiku:low", "modelRoles.slow": "openai/gpt:xhigh" } } }))
  await page.route("**/api/sessions/*/conversation/config", (route) => {
    posted.push(route.request().postDataJSON() as Record<string, unknown>)
    return route.fulfill({ json: { accepted: true } })
  })
  await page.goto("/sessions/local/chat-one")
  await page.locator('[data-slot="composer-controls"] [data-slot="model-effort"]').click()
  await page.locator('[data-slot="popover-content"]').getByRole("button", { name: "Claude Opus" }).click()
  await expect(page.getByRole("menuitem", { name: /Thinking/ })).toHaveCount(0)
  await expect(page.getByRole("menuitemradio", { name: /GPT · Provider sign-in required/ })).toBeDisabled()
  await page.getByRole("menuitem", { name: /^Fast/ }).click()
  await expect.poll(() => posted).toEqual([{ key: "model", value: "anthropic/haiku" }, { key: "thinking", value: "low" }])
})

test("a hidden chat reconnects from the last sequence it received", async ({ page }) => {
  const cursors: string[] = []
  const entry = (seq: number, text: string) => JSON.stringify({
    seq,
    ts: seq,
    kind: "agent_message_chunk",
    payload: { text: { type: "text", text } },
  })
  await page.addInitScript(() => {
    let visibility = "visible"
    Object.defineProperty(document, "visibilityState", { get: () => visibility })
    document.addEventListener("test-hide", () => {
      visibility = "hidden"
      document.dispatchEvent(new Event("visibilitychange"))
    })
    document.addEventListener("test-show", () => {
      visibility = "visible"
      document.dispatchEvent(new Event("visibilitychange"))
    })
  })
  await page.route("**/api/sessions/chat-one/conversation**", (route) => {
    const url = new URL(route.request().url())
    if (url.pathname.endsWith("/config-options")) return route.fulfill({ json: [] })
    if (!url.searchParams.has("stream")) return route.fulfill({
      body: entry(1, "Initial message") + "\n",
      contentType: "application/x-ndjson",
    })
    cursors.push(url.searchParams.get("since") ?? "")
    if (cursors.length > 1) return route.abort()
    return route.fulfill({
      body: `id: 2\ndata: ${entry(2, "Streamed message")}\n\n`,
      contentType: "text/event-stream",
    })
  })
  await page.goto("/sessions/local/chat-one")
  await expect(page.getByText(/Streamed message/)).toBeVisible()
  await page.evaluate(() => {
    document.dispatchEvent(new Event("test-hide"))
    document.dispatchEvent(new Event("test-show"))
  })
  await expect.poll(() => cursors).toEqual(["1", "2"])
})

test("the offline cache writes changed queries and skips a streaming chat", async ({ page }) => {
  await page.route("**/api/sessions/chat-one/conversation**", (route) => {
    const url = new URL(route.request().url())
    if (!url.searchParams.has("stream")) return route.fallback()
    return route.fulfill({ body: ": ping\n\n", contentType: "text/event-stream" })
  })
  await page.goto("/sessions/local/chat-one")
  await expect(page.getByText("I'll update the reattach path")).toBeVisible()
  const readCache = () => page.evaluate(() => new Promise<Array<{ key: unknown[]; at: number }>>((resolve, reject) => {
    const opening = indexedDB.open("agentpack-cache", 2)
    opening.onerror = () => reject(opening.error)
    opening.onsuccess = () => {
      const db = opening.result
      const tx = db.transaction("entries")
      const request = tx.objectStore("entries").getAll()
      tx.oncomplete = () => {
        db.close()
        resolve(request.result.map((row) => ({ key: row.query.queryKey, at: row.query.dehydratedAt })))
      }
      tx.onerror = () => reject(tx.error)
    }
  }))
  await page.evaluate(() => window.dispatchEvent(new Event("pagehide")))
  await expect.poll(async () => (await readCache()).some(({ key }) => key.includes("sessions"))).toBe(true)
  expect((await readCache()).filter(({ key }) => key[0] === "conversation")).toEqual([])
  const entries = await readCache()
  await page.evaluate(() => {
    Object.defineProperty(document, "visibilityState", { value: "hidden" })
    document.dispatchEvent(new Event("visibilitychange"))
  })
  await expect.poll(async () => (await readCache()).filter(({ key }) => key[0] === "conversation").length).toBe(1)
  const status = (rows: typeof entries) => rows.find(({ key }) => key[0] === "status")
  expect(status(entries)).toBeDefined()
  expect(status(await readCache())).toEqual(status(entries))
})

test("a live conversation uses the shared events connection", async ({ page }) => {
  const cursors: string[] = []
  let perChatStreams = 0
  await page.route("**/api/config", (route) => route.fulfill({ json: { conversation_events: true, ui_build_id: "multiplexed" } }))
  await page.route("**/api/sessions/chat-one/conversation**", (route) => {
    const url = new URL(route.request().url())
    if (url.pathname.endsWith("/config-options")) return route.fulfill({ json: [] })
    if (url.searchParams.has("stream")) {
      perChatStreams++
      return route.abort()
    }
    return route.fulfill({
      body: '{"seq":5,"ts":1,"kind":"agent_message_chunk","payload":{"text":{"text":"Local snapshot"}}}\n',
      contentType: "application/x-ndjson",
    })
  })
  await page.route("**/api/events?*", (route) => {
    const url = new URL(route.request().url())
    if (url.searchParams.get("session") !== "chat-one") return route.fallback()
    cursors.push(url.searchParams.get("since") ?? "")
    return route.fulfill({
      body: 'event: conversation\nid: chat-one:6\ndata: {"seq":6,"ts":2,"kind":"agent_message_chunk","payload":{"text":{"text":" and live tail"}}}\n\n',
      contentType: "text/event-stream",
    })
  })
  await page.goto("/sessions/local/chat-one")
  await expect(page.getByText("Local snapshot and live tail")).toBeVisible()
  expect(cursors[0]).toBe("5")
  expect(perChatStreams).toBe(0)
})

test("a long conversation starts at the latest turn and renders only nearby rows", async ({ page }) => {
  await page.route("**/api/sessions", (route) => route.fulfill({
    json: [{ ...session, id: "chat-one", transport: "acp", state: { ...session.state, running: false } }],
  }))
  const longChat = Array.from({ length: 120 }, (_, index) => [
    { seq: index * 3 + 1, ts: index * 3, kind: "prompt", payload: { text: { text: `Question ${index}` } } },
    { seq: index * 3 + 2, ts: index * 3 + 1, kind: "agent_message_chunk", payload: { text: { text: `Reply number ${index}` } } },
    { seq: index * 3 + 3, ts: index * 3 + 2, kind: "turn_end", payload: {} },
  ]).flat().map((entry) => JSON.stringify(entry)).join("\n")
  await page.route("**/api/sessions/chat-one/conversation", (route) => route.fulfill({
    body: longChat, contentType: "application/x-ndjson",
  }))
  await page.goto("/sessions/local/chat-one")
  await expect(page.getByText("Reply number 119", { exact: true })).toBeInViewport()
  expect(await page.locator("[data-thread-virtual] > [data-index]").count()).toBeLessThan(50)
  await page.getByLabel("Conversation", { exact: true }).evaluate((element) => { element.scrollTop = 0 })
  await expect(page.getByText("Question 0", { exact: true })).toBeInViewport()
  const conversation = page.getByLabel("Conversation", { exact: true })
  await conversation.evaluate((element) => { element.scrollTop = element.scrollHeight })
  const message = page.getByRole("textbox", { name: "Message" })
  let fail!: () => void
  await page.route("**/api/sessions/chat-one/conversation/prompt", (route) => new Promise<void>((resolve) => {
    fail = () => resolve(route.fulfill({ status: 500, body: "agent unavailable" }))
  }))
  await message.fill("Pending at the end")
  await message.press("Enter")
  await expect(conversation.getByText("Pending at the end")).toBeVisible()
  fail()
  await expect(message).toHaveValue("Pending at the end")
  await expect(conversation.getByText("Reply number 119", { exact: true })).toBeVisible()
  await expect(page.getByText(/This view couldn't be shown/)).toHaveCount(0)
})

test("chat stream stays responsive over ten simulated seconds @timing", async ({ page, browserName }) => {
  if (browserName === "chromium") {
    const cdp = await page.context().newCDPSession(page)
    await cdp.send("Emulation.setCPUThrottlingRate", { rate: 4 })
  }
  await page.route("**/api/config", (route) => route.fulfill({ json: { ui_build_id: "timing", conversation_events: true, conversation_config_log: true } }))
  await page.addInitScript(() => {
    class Feed extends EventTarget {
      onopen: (() => void) | null = null
      constructor(url: URL | string) {
        super()
        if (String(url).includes("session=chat-one")) Reflect.set(window, "benchChatFeed", this)
        queueMicrotask(() => this.onopen?.())
      }
      close() {}
    }
    Reflect.set(window, "EventSource", Feed)
  })
  await page.route("**/api/sessions/chat-one/conversation", (route) => route.fulfill({
    body: [
      { seq: 1, ts: 1, kind: "prompt", payload: { text: { text: "Start streaming" } } },
      { seq: 2, ts: 2, kind: "agent_message_chunk", payload: { text: { text: "First reply" } } },
    ].map((entry) => JSON.stringify(entry)).join("\n"),
    contentType: "application/x-ndjson",
  }))
  await page.goto("/sessions/local/chat-one")
  await expect(page.getByText("First reply", { exact: true })).toBeVisible()
  await page.waitForFunction(() => Boolean(Reflect.get(window, "benchChatFeed")))
  await page.clock.install()
  await page.evaluate(() => {
    const tasks: number[] = []
    const observer = PerformanceObserver.supportedEntryTypes.includes("longtask")
      ? new PerformanceObserver((entries) => tasks.push(...entries.getEntries().map((entry) => entry.duration)))
      : undefined
    observer?.observe({ entryTypes: ["longtask"] })
    Reflect.set(window, "benchChatTasks", () => [
      ...tasks, ...(observer?.takeRecords().map((entry) => entry.duration) ?? []),
    ])
    const feed = Reflect.get(window, "benchChatFeed")
    let seq = 2
    const timer = setInterval(() => {
      ++seq
      const text = seq === 102 ? "end-of-stream" : "chunk "
      feed.dispatchEvent(new MessageEvent("conversation", {
        data: JSON.stringify({ seq, ts: Date.now(), kind: "agent_message_chunk", payload: { text: { type: "text", text } } }),
      }))
      if (seq === 102) clearInterval(timer)
    }, 100)
  })
  for (let second = 0; second < 10; second++) await page.clock.runFor(1000)
  await expect(page.getByText(/end-of-stream/)).toBeVisible()
  const longTasks = await page.evaluate(() => Reflect.get(window, "benchChatTasks")())
  if (browserName === "chromium") expect(longTasks).toEqual([])
})

test("an empty composer recalls sent messages newest first, including earlier pages", async ({ page }) => {
  await page.route("**/api/sessions/*/conversation**", (route) => {
    const before = new URL(route.request().url()).searchParams.has("before")
    const seq = before ? 1 : 2
    const entry = { seq, ts: seq, kind: "prompt", payload: { text: { text: before ? "Older prompt" : "/compact latest prompt" } } }
    return route.fulfill({
      body: JSON.stringify(entry) + "\n",
      contentType: "application/x-ndjson",
      headers: before ? {} : { "X-Agentpack-Truncated": "true" },
    })
  })
  await page.goto("/sessions/local/chat-one")
  await expect(page.getByText("/compact latest prompt")).toBeVisible()
  const composer = page.getByRole("textbox", { name: "Message" })
  await composer.press("ArrowUp")
  await expect(composer).toHaveValue("/compact latest prompt")
  await composer.press("ArrowUp")
  await expect(composer).toHaveValue("Older prompt")
  await composer.press("ArrowDown")
  await expect(composer).toHaveValue("/compact latest prompt")
  await composer.press("ArrowDown")
  await expect(composer).toHaveValue("")
  await page.reload()
  await expect(page.getByText("/compact latest prompt")).toBeVisible()
  await composer.press("ArrowUp")
  await expect(composer).toHaveValue("/compact latest prompt")
  await composer.fill("New draft")
  await composer.press("ArrowUp")
  await expect(composer).toHaveValue("New draft")
})

test("up on an empty composer walks the project's typed prompts, skipping agent messages", async ({ page }) => {
  await page.route("**/api/sessions", (route) => route.fulfill({
    json: [{ ...session, id: "chat-one", transport: "acp" }, { ...session, id: "chat-two", transport: "acp" }],
  }))
  await page.route("**/api/sessions/*/conversation**", (route) => {
    const two = route.request().url().includes("chat-two")
    const entries = two
      ? [{ seq: 1, ts: 300, kind: "prompt", payload: { text: { text: "Second chat prompt" } } }]
      : [
          { seq: 1, ts: 100, kind: "prompt", payload: { text: { text: "First chat prompt" } } },
          { seq: 2, ts: 200, kind: "prompt", payload: { text: { text: "From an agent" }, from: { session: "x", task: "t", kind: "ask" } } },
        ]
    return route.fulfill({ body: entries.map((entry) => JSON.stringify(entry)).join("\n"), contentType: "application/x-ndjson" })
  })
  await page.route("**/api/sessions/*/conversation/prompt", (route) => route.fulfill({ json: { accepted: true } }))
  await page.goto("/sessions/local/chat-one")
  const composer = page.getByRole("textbox", { name: "Message" })
  await expect(page.getByText("First chat prompt")).toBeVisible()
  await composer.fill("Typed here")
  await composer.press("Enter")
  await page.goto("/sessions/local/chat-two")
  await expect(page.getByText("Second chat prompt")).toBeVisible()
  for (const expected of ["Typed here", "Second chat prompt"]) {
    await composer.press("ArrowUp")
    await expect(composer).toHaveValue(expected)
  }
  await composer.press("ArrowUp")
  await expect(composer).toHaveValue("Second chat prompt")
  await composer.press("ArrowDown")
  await composer.press("ArrowDown")
  await expect(composer).toHaveValue("")
})

test("a chat opens at the end and a reader who scrolls up is not pulled down by new output", async ({ page }) => {
  await page.addInitScript(() => {
    class Feed extends EventTarget {
      onopen: (() => void) | null = null
      constructor(url: URL | string) {
        super()
        if (String(url).includes("session=chat-one")) Reflect.set(window, "chatFeed", this)
        queueMicrotask(() => this.onopen?.())
      }
      close() {}
    }
    Reflect.set(window, "EventSource", Feed)
  })
  await page.route("**/api/config", (route) => route.fulfill({ json: { ui_build_id: "scroll", conversation_events: true } }))
  const tall = Array.from({ length: 30 }, (_, index) => `Paragraph ${index}`).join("\n\n")
  await page.route("**/api/sessions/chat-one/conversation", (route) => route.fulfill({
    body: Array.from({ length: 12 }, (_, index) => [
      { seq: index * 2 + 1, ts: index * 2 + 1, kind: "prompt", payload: { text: { text: `Question ${index}` } } },
      { seq: index * 2 + 2, ts: index * 2 + 2, kind: "agent_message_chunk", payload: { text: { text: `${tall}\n\nEnd ${index}` } } },
    ]).flat().map((entry) => JSON.stringify(entry)).join("\n"),
    contentType: "application/x-ndjson",
  }))
  await page.goto("/sessions/local/chat-one")
  const thread = page.getByLabel("Conversation", { exact: true })
  const distance = () => thread.evaluate((element) => element.scrollHeight - element.scrollTop - element.clientHeight)
  await expect.poll(distance).toBeLessThan(8)
  await page.waitForFunction(() => Boolean(Reflect.get(window, "chatFeed")))
  const stream = (seq: number) => page.evaluate((seq) => Reflect.get(window, "chatFeed").dispatchEvent(new MessageEvent("conversation", {
    data: JSON.stringify({ seq, ts: seq, kind: "agent_message_chunk", payload: { text: { type: "text", text: "\n\nmore output" } } }),
  })), seq)
  await thread.hover()
  await page.mouse.wheel(0, -60)
  await expect.poll(distance).toBeGreaterThan(8)
  const top = await thread.evaluate((element) => element.scrollTop)
  for (let seq = 25; seq < 30; seq++) await stream(seq)
  await expect(page.getByText("more output").last()).toBeAttached()
  expect(await thread.evaluate((element) => element.scrollTop)).toBe(top)
  await thread.evaluate((element) => { element.scrollTop = element.scrollHeight })
  await stream(30)
  await expect.poll(distance).toBeLessThan(8)
})

test("⌘J opens the chat terminal and hides it without disconnecting", async ({ page }) => {
  const shell = { ...session, id: "shell-one", transport: "shell", harness: "shell", parent_id: "chat-one" }
  await page.route("**/api/sessions", (route) => {
    if (route.request().method() !== "POST") return route.fallback()
    expect(route.request().postDataJSON()).toEqual({ transport: "shell", parent_id: "chat-one", place: "chat" })
    return route.fulfill({ json: shell })
  })
  const { conns } = await stubWorker(page)
  await page.goto("/sessions/local/chat-one")
  const composer = page.locator("#conversation-message")
  await composer.focus()
  await page.keyboard.press("ControlOrMeta+j")
  const terminal = page.locator(".xterm-helper-textarea")
  await expect(terminal).toBeFocused()
  await expect(page.getByRole("region", { name: "Terminal" }).locator('[aria-busy="false"]')).toBeAttached()
  await page.keyboard.press("p")
  await expect.poll(() => conns[0]?.sent).toContain("p")

  await page.keyboard.press("ControlOrMeta+j")
  await expect(composer).toBeFocused()
  await expect(page.getByRole("region", { name: "Terminal" })).toBeHidden()
  expect(conns[0]?.closed).toBe(false)
  await page.keyboard.press("ControlOrMeta+j")
  await expect(terminal).toBeFocused()
  expect(conns).toHaveLength(1)
})

test("chat terminal tabs move focus and selection with the keyboard", async ({ page }) => {
  let closed: string | undefined
  await page.route("**/api/sessions/chat-one/shells", (route) => route.fulfill({
    json: [
      { ...session, id: "shell-1", transport: "shell", harness: "shell", parent_id: "chat-one", directory: "/work/app", state: { ...session.state, shell_command: "running" } },
      { ...session, id: "shell-2", transport: "shell", harness: "shell", parent_id: "chat-one", directory: "/var/logs", state: { ...session.state, shell_command: "idle" } },
    ],
  }))
  await page.route("**/api/sessions/*/stop", (route) => {
    closed = new URL(route.request().url()).pathname.split("/")[3]
    return route.fulfill({ json: { stopped: true } })
  })
  await stubWorker(page)
  await page.goto("/sessions/local/chat-one")
  await page.getByRole("button", { name: "Chat actions" }).click()
  await page.getByRole("menuitem", { name: "Terminal" }).click()
  const tabs = page.getByRole("tablist", { name: "Terminals" })
  const logs = tabs.getByRole("tab", { name: "logs" })
  const app = tabs.getByRole("tab", { name: "app" })
  await expect(logs).toHaveAttribute("aria-selected", "true")
  await logs.press("Home")
  await expect(app).toBeFocused()
  await expect(app).toHaveAttribute("aria-selected", "true")
  await expect(page.getByRole("tabpanel", { name: "app" })).toHaveAttribute("id", (await app.getAttribute("aria-controls"))!)
  await page.getByRole("button", { name: "Close app terminal" }).click()
  const confirm = page.getByRole("alertdialog", { name: "Close app terminal?" })
  await expect(confirm).toBeVisible()
  expect(closed).toBeUndefined()
  await confirm.getByRole("button", { name: "Cancel" }).click()
  await app.press("ArrowRight")
  await expect(logs).toBeFocused()
  await expect(logs).toHaveAttribute("aria-selected", "true")
  await expect(page.getByRole("tabpanel", { name: "logs" })).toContainText("/var/logs")
  await expect(page.getByRole("tabpanel", { name: "logs" }).locator('[aria-busy="false"]')).toBeAttached()
  await page.getByRole("button", { name: "Close logs terminal" }).click()
  await expect.poll(() => closed).toBe("shell-2")
  await page.getByRole("button", { name: "Hide terminal" }).click()
  await expect(page.getByRole("textbox", { name: "Message" })).toBeFocused()
})

test("the goal bar resumes, clears, and offers Undo", async ({ page }) => {
  const goal = {
    objective: "Ship it",
    state: "paused",
    engine: "native",
    last_reason: "stopped by the user",
  }
  let current = { ...goal }
  let action: unknown
  let set: unknown
  await page.route("**/api/sessions", (route) => {
    if (route.request().method() !== "GET") return route.fallback()
    return route.fulfill({ json: [{ ...session, id: "chat-one", transport: "acp", goal: current }] })
  })
  await page.route("**/api/sessions/*/conversation**", (route) => {
    if (route.request().url().includes("/goal")) return route.fallback()
    const body = [
      JSON.stringify({ seq: 1, ts: 1, kind: "goal_update", payload: current }),
    ].join("\n") + "\n"
    return route.fulfill({ body, contentType: "application/x-ndjson" })
  })
  await page.route("**/api/sessions/*/conversation/goal", async (route) => {
    const method = route.request().method()
    if (method === "PATCH") {
      action = route.request().postDataJSON()
      current = { ...current, state: "active", last_reason: undefined as unknown as string }
    } else if (method === "DELETE") {
      action = { clear: true }
      current = { ...current, state: "cleared" }
    } else if (method === "POST") {
      set = route.request().postDataJSON()
      current = { ...goal, state: "active", last_reason: undefined as unknown as string, ...(set as object) }
    }
    return route.fulfill({ json: { ok: true } })
  })
  await page.goto("/sessions/local/chat-one")
  const bar = page.locator('[data-slot="goal-pill"]')
  await expect(bar).toContainText("Goal paused")
  await bar.getByRole("button", { name: "Resume", exact: true }).click()
  await expect.poll(() => action).toEqual({ action: "resume" })
  current = { ...goal, state: "paused", last_reason: "stopped by the user" }
  action = undefined
  await page.reload()
  await expect(bar).toContainText("Goal paused")
  await bar.getByRole("button", { name: "Goal actions" }).click()
  await page.getByRole("menuitem", { name: "Clear" }).click()
  await expect.poll(() => action).toEqual({ clear: true })
  await expect(page.getByRole("button", { name: "Undo", exact: true })).toBeVisible()
  await page.getByRole("button", { name: "Undo", exact: true }).click()
  await expect.poll(() => set).toMatchObject({ objective: "Ship it" })
})

test("a growing diff keeps the inspector closed while the toolbar changes button shows the count", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.addInitScript(() => {
    class Feed extends EventTarget {
      onopen: (() => void) | null = null
      constructor(url: URL | string) {
        super()
        if (String(url).includes("session=chat-one")) Reflect.set(window, "diffFeed", this)
        queueMicrotask(() => this.onopen?.())
      }
      close() {}
    }
    Reflect.set(window, "EventSource", Feed)
  })
  await page.route("**/api/config", (route) => route.fulfill({ json: { ui_build_id: "diff-grow", conversation_events: true } }))
  await page.route("**/api/sessions/chat-one/git", (route) => route.fulfill({
    json: { available: true, worktree: true, branch: "feat/review", ahead: 1, dirty: 0, untracked: 0 },
  }))
  await page.route("**/api/sessions/chat-one/conversation**", (route) => {
    if (route.request().url().endsWith("/config-options")) return route.fulfill({ json: [] })
    return route.fulfill({
      body: JSON.stringify({ seq: 1, ts: 1, kind: "prompt", payload: { text: { text: "Edit two files" } } }) + "\n",
      contentType: "application/x-ndjson",
    })
  })
  await page.goto("/sessions/local/chat-one")
  const inspector = page.locator('[data-slot="conversation-inspector"]')
  await expect(inspector).toBeHidden()
  await expect(page.locator('[data-ui="toolbar.review"]')).toHaveCount(0)
  await page.waitForFunction(() => Boolean(Reflect.get(window, "diffFeed")))

  const pushDiff = (seq: number, path: string) => page.evaluate(([seq, path]) => {
    Reflect.get(window, "diffFeed").dispatchEvent(new MessageEvent("conversation", {
      data: JSON.stringify({
        seq, ts: seq, kind: "tool_call",
        payload: { toolCallId: `edit-${seq}`, title: `Edit ${path}`, kind: "edit", status: "completed", content: [{ type: "diff", path, oldText: "a\n", newText: "b\n" }] },
      }),
    }))
  }, [seq, path] as const)

  await pushDiff(2, "src/first.go")
  await expect(page.getByRole("button", { name: "Review changes, 1 file" })).toContainText("1")
  await expect(inspector).toBeHidden()

  await pushDiff(3, "src/second.go")
  await expect(page.getByRole("button", { name: "Review changes, 2 files" })).toContainText("2")
  await expect(inspector).toBeHidden()

  // User choice persists across reloads.
  await page.getByRole("button", { name: "Show inspector" }).click()
  await expect(inspector).toBeVisible()
  await page.reload()
  await expect(inspector).toBeVisible()
  await page.getByRole("button", { name: "Hide inspector" }).click()
  await expect(inspector).toBeHidden()
})

test("Review navigates files with j/k and brackets, collapses files, and Esc keeps chat scroll", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 })
  const filler = Array.from({ length: 4 }, (_, index) => [
    { seq: index * 2 + 1, ts: index * 2 + 1, kind: "prompt", payload: { text: { text: `Note ${index}` } } },
    { seq: index * 2 + 2, ts: index * 2 + 2, kind: "agent_message_chunk", payload: { text: { text: `Reply ${index}\n\n${"line\n\n".repeat(12)}` } } },
  ]).flat()
  const base = filler.length
  const entries = [
    ...filler,
    { seq: base + 1, ts: base + 1, kind: "tool_call", payload: { toolCallId: "t1", title: "Edit older.go", kind: "edit", status: "completed", content: [{ type: "diff", path: "src/older.go", oldText: "v0\n", newText: "v1\n" }] } },
    { seq: base + 2, ts: base + 2, kind: "prompt", payload: { text: { text: "Next turn edits" } } },
    { seq: base + 3, ts: base + 3, kind: "tool_call", payload: { toolCallId: "t2", title: "Edit alpha.go", kind: "edit", status: "completed", content: [{ type: "diff", path: "src/alpha.go", oldText: "oldA\n", newText: "newA\n" }] } },
    { seq: base + 4, ts: base + 4, kind: "tool_call", payload: { toolCallId: "t3", title: "Edit beta.go", kind: "edit", status: "completed", content: [{ type: "diff", path: "src/beta.go", oldText: "oldB\n", newText: "newB\n" }] } },
  ]
  await page.route("**/api/sessions/chat-one/conversation**", (route) => {
    if (route.request().url().endsWith("/config-options")) return route.fulfill({ json: [] })
    return route.fulfill({ body: entries.map((entry) => JSON.stringify(entry)).join("\n") + "\n", contentType: "application/x-ndjson" })
  })
  await page.goto("/sessions/local/chat-one")
  const thread = page.getByLabel("Conversation", { exact: true })
  await expect.poll(() => thread.evaluate((el) => el.scrollHeight > el.clientHeight)).toBe(true)
  await thread.evaluate((el) => { el.scrollTop = 120 })
  const savedTop = await thread.evaluate((el) => el.scrollTop)
  expect(savedTop).toBeGreaterThan(0)

  await page.getByRole("button", { name: "Review changes, 3 files" }).click()
  await expect(page).toHaveURL(/review=(?:1|%221%22)/)
  const review = page.locator('[data-slot="review-pane"]')
  await expect(review).toBeVisible()
  await expect(review.getByRole("heading", { name: /Changes · 3 files/ })).toBeVisible()
  const nav = review.getByRole("navigation", { name: "Changed files" })
  const older = nav.getByRole("button", { name: /older\.go/ })
  const alpha = nav.getByRole("button", { name: /alpha\.go/ })
  await expect(older).toHaveAttribute("aria-current", "true")

  await page.keyboard.press("j")
  await expect(alpha).toHaveAttribute("aria-current", "true")
  await expect(page).toHaveURL(/file=src%2Falpha\.go/)
  await page.keyboard.press("k")
  await expect(older).toHaveAttribute("aria-current", "true")
  await page.keyboard.press("]")
  await expect(alpha).toHaveAttribute("aria-current", "true")
  await page.keyboard.press("[")
  await expect(older).toHaveAttribute("aria-current", "true")

  // Collapsible file section.
  const alphaDetails = review.locator('details[data-file="src/alpha.go"]')
  await expect(alphaDetails).toHaveAttribute("open", "")
  await alphaDetails.locator("> summary").click()
  await expect(alphaDetails).not.toHaveAttribute("open")


  // Esc closes Review and preserves the chat scroll position.
  await page.keyboard.press("Escape")
  await expect(review).toHaveCount(0)
  await expect(page).not.toHaveURL(/review=/)
  expect(await thread.evaluate((el) => el.scrollTop)).toBe(savedTop)

  // Deep link to a file from an earlier turn selects it.
  await page.goto("/sessions/local/chat-one?review=1&file=src%2Folder.go")
  await expect(review).toBeVisible()
  await expect(nav.getByRole("button", { name: /older\.go/ })).toHaveAttribute("aria-current", "true")
  await review.getByRole("button", { name: "Done" }).click()
  await expect(review).toHaveCount(0)
})

test("a model retry counts down to the agent's wait and Retry now stops the turn, then resends the prompt", async ({ page }) => {
  const now = new Date("2026-12-02T14:38:00Z").getTime()
  await page.clock.install({ time: now })
  const retry = { sessionUpdate: "retry_status", title: "Model at capacity", details: "Selected model is at capacity. Please try a different model.", attempt: 1, maxAttempts: 5 }
  const entries = [
    { seq: 1, ts: now - 5_000, kind: "prompt", payload: { text: { text: "Fix the import" } } },
    { seq: 2, ts: now - 4_000, kind: "retry_status", payload: retry },
    { seq: 3, ts: now - 1_000, kind: "retry_status", payload: { ...retry, retryAt: now + 339_000 } },
  ]
  const calls: string[] = []
  await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({
    body: entries.map((entry) => JSON.stringify(entry)).join("\n") + "\n",
    contentType: "application/x-ndjson",
  }))
  for (const action of ["cancel", "prompt"]) {
    await page.route(`**/api/sessions/chat-one/conversation/${action}`, (route) => {
      calls.push(`${action} ${route.request().postData() ?? ""}`)
      return route.fulfill({ json: { accepted: true } })
    })
  }
  await page.goto("/sessions/local/chat-one")
  const status = page.locator('[data-slot="thread-retry"]')
  await expect(status).toContainText("Selected model is at capacity. Please try a different model.")
  // Loading takes real time; from a fixed instant the countdown is exact.
  await page.clock.pauseAt(now + 10_000)
  await expect(status).toContainText("Model at capacity: retrying 1/5 in 5m 29s")
  await page.clock.runFor(60_000)
  await expect(status).toContainText("retrying 1/5 in 4m 29s")
  await status.getByRole("button", { name: "Retry now" }).click()
  await expect.poll(() => calls.map((call) => call.split(" ")[0])).toEqual(["cancel", "prompt"])
  expect(calls[1]).toContain("Fix the import")
})
