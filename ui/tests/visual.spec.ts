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
const style = (locator: Locator, property: string, pseudo?: string) =>
  locator.evaluate((element, [name, pseudoElement]) => getComputedStyle(element, pseudoElement).getPropertyValue(name!), [property, pseudo] as const)

const backgroundToken = (locator: Locator, token: string) => locator.evaluate((element, name) => {
  const probe = document.createElement("span")
  probe.style.backgroundColor = `var(${name})`
  element.append(probe)
  const color = getComputedStyle(probe).backgroundColor
  probe.remove()
  return color
}, token)

const contrast = (locator: Locator, property: "color" | "borderTopColor") => locator.evaluate((element, color) => {
  const context = document.createElement("canvas").getContext("2d", { willReadFrequently: true })!
  const pixel = () => context.getImageData(0, 0, 1, 1).data
  const paint = (value: string) => {
    context.fillStyle = value
    context.fillRect(0, 0, 1, 1)
  }
  const luminance = ([r, g, b]: Uint8ClampedArray) => {
    const channel = (component: number) => {
      const s = component / 255
      return s <= .04045 ? s / 12.92 : ((s + .055) / 1.055) ** 2.4
    }
    return .2126 * channel(r!) + .7152 * channel(g!) + .0722 * channel(b!)
  }
  paint(getComputedStyle(element)[color])
  const foreground = luminance(pixel())
  const layers: string[] = []
  let surface: Element | null = color === "color" ? element : element.parentElement
  while (surface) {
    const background = getComputedStyle(surface).backgroundColor
    layers.push(background)
    context.clearRect(0, 0, 1, 1)
    paint(background)
    if (pixel()[3] === 255) break
    surface = surface.parentElement
  }
  context.clearRect(0, 0, 1, 1)
  for (const layer of layers.reverse()) paint(layer)
  const background = luminance(pixel())
  return (Math.max(foreground, background) + .05) / (Math.min(foreground, background) + .05)
}, property)

const transparent = "rgba(0, 0, 0, 0)"

async function desktop(page: Page) {
  await page.setViewportSize({ width: 1440, height: 900 })
  await mockAPI(page)
}

async function openToolsPackage(page: Page) {
  await desktop(page)
  await page.route("**/api/library/packages**", (route) => route.fulfill({ json: [{
    id: "tools", module: "github.com/acme/tools", owner: "acme", repo: "tools", kind: "plugin", name: "Tools", commit: "a".repeat(40),
  }] }))
  await page.goto("/library/package/github.com/acme/tools")
}

test.describe("kit styling", () => {
  test.skip(({ isMobile }) => isMobile, "desktop chrome")

  test("settings form groups have inset hairlines, padded rows and trailing controls", async ({ page }) => {
    await desktop(page)
    await page.goto("/settings/sharing")
    const group = page.locator('[data-slot="form-group"]').filter({ hasText: "Tailnet" })
    const box = group.locator(":scope > div").nth(1)
    const rows = box.locator('[data-slot="form-row"]')
    const first = rows.nth(0)
    const second = rows.nth(1)
    await expect(box).toHaveCSS("border-radius", "10px")
    // At 1× device scale a positive fractional border occupies one device pixel.
    const hairline = await page.evaluate(() => `${Math.max(0.5, 1 / devicePixelRatio)}px`)
    await expect(box).toHaveCSS("border-top-width", hairline)
    await expect(first).toHaveCSS("border-top-width", "0px")
    await expect(second).toHaveCSS("border-top-width", hairline)
    await expect(first).toHaveCSS("padding", "6px 12px")
    const alignment = await first.evaluate((row) => {
      const toggle = row.querySelector('[role="switch"]')!.getBoundingClientRect()
      const bounds = row.getBoundingClientRect()
      return { inset: bounds.right - toggle.right, centerOffset: (bounds.top + bounds.bottom - toggle.top - toggle.bottom) / 2 }
    })
    expect(alignment.inset).toBeCloseTo(12)
    expect(alignment.centerOffset).toBeCloseTo(0, 1)
  })


  test("base rules do not outrank utilities", async ({ page }) => {
    await desktop(page)
    await page.goto("/sessions")
    const row = page.locator('[data-row-key="local:local-one"]')
    await expect(row).toBeVisible()
    // Link text takes the foreground, not an accent link colour.
    expect(await style(row, "color")).toBe(await page.locator("body").evaluate((body) => getComputedStyle(body).color))
    // A real font-size utility: the toolbar subtitle is the 11 px token.
    await expect(page.getByText("2 sessions on 1 machine")).toBeVisible()
    expect(await style(page.getByText("2 sessions on 1 machine"), "font-size")).toBe("11px")
  })

  test("the selected row is painted and keeps contrast off focus", async ({ page }) => {
    await desktop(page)
    await page.goto("/sessions/local/local-one")
    const row = page.locator('[data-row-key="local:local-one"]')
    await expect(row).toHaveAttribute("data-selected", "true")
    const unfocused = await style(row, "background-color")
    expect(unfocused).not.toBe(transparent)
    // Gray selection keeps dark text; white belongs to the accent fill.
    expect(await style(row, "color")).toBe(await style(page.locator('[data-row-key="local:local-two"]'), "color"))
    await row.focus()
    await expect.poll(() => style(row, "background-color")).not.toBe(unfocused)
  })

  test("segmented controls show which segment is on", async ({ page }) => {
    await desktop(page)
    await page.goto("/sessions?group=machine")
    await page.getByRole("button", { name: "View options", exact: true }).click()
    const track = page.locator('[data-slot="segmented-control"]').filter({ has: page.getByRole("button", { name: "Machine", exact: true }) })
    const on = track.getByRole("button", { name: "Machine", exact: true })
    await expect(on).toHaveAttribute("aria-pressed", "true")
    const item = await on.evaluate((element) => {
      const button = element as HTMLButtonElement
      return { x: button.offsetLeft, width: button.offsetWidth }
    })
    expect(await style(track, "translate", "::before")).toBe(`${item.x}px`)
    expect(await style(track, "width", "::before")).toBe(`${item.width}px`)
    expect(await style(track, "background-color", "::before")).not.toBe(transparent)
    expect(await style(on, "background-color")).toBe(transparent)
    expect(await style(on, "color")).toBe(await style(page.locator("body"), "color"))
    expect(await style(track.getByRole("button", { name: "Project", exact: true }), "color")).not.toBe(await style(on, "color"))
  })

  test("popup selects show the label, not the raw value", async ({ page }) => {
    await desktop(page)
    await page.goto("/library")
    await expect(page.getByRole("combobox", { name: "Sort" })).toContainText("Type")
    expect((await page.getByRole("combobox", { name: "Sort" }).boundingBox())?.height).toBe(26)
  })

  test("Limits uses the danger meter and large percentage for exhausted quota", async ({ page }) => {
    await desktop(page)
    await page.route("**/api/limits", (route) =>
      route.fulfill({ json: { limits: [{ harness: "cursor", state: "available", observed_at: new Date().toISOString(), windows: [
        { id: "cursor", label: "Cursor Models", remaining_percent: 0 },
      ] }] } }),
    )
    await page.goto("/usage/limits")
    const meter = page.getByRole("meter", { name: "Cursor CLI left" })
    await expect(meter).toHaveCSS("width", "160px")
    expect(await style(meter, "--meter")).toBe(await style(meter, "--danger"))
    const percent = page.getByRole("list", { name: "Limits" }).getByText("0%", { exact: true })
    await expect(percent).toHaveCSS("font-size", await style(percent, "--fs-lg"))
  })

  test("General links have chevrons and a hover surface, and the Vault badge has a warning dot", async ({ page }) => {
    await desktop(page)
    await page.route("**/api/agents/shared", (route) =>
      route.fulfill({ json: { agents: [{ harness: "cursor", state: "expired" }] } }),
    )
    await page.goto("/settings/general")
    const sharing = page.getByRole("link", { name: "Sharing" })
    const chevron = sharing.locator("svg.lucide-chevron-right")
    await expect(chevron).toHaveCSS("width", await style(sharing, "--fs"))
    await sharing.hover()
    await expect(sharing).toHaveCSS("background-color", await backgroundToken(sharing, "--hover"))
    const vault = page.getByRole("link", { name: "Vault, 1 to sign in", exact: true })
    const dot = vault.locator('span[aria-hidden="true"]')
    await expect(dot).toHaveCSS("background-color", await backgroundToken(vault, "--warn"))
  })

  test("the usage hero: one large number, a dashed average and a fixed colour per agent", async ({ page, browserName }) => {
    test.skip(browserName !== "chromium", "layout only")
    await desktop(page)
    const hour = Math.floor(Date.now() / 3_600_000) * 3600
    const row = (harness: string, output_tokens: number) => ({ hour, node_id: "gateway", harness, folder_id: "f", model: "", turns: 1, sessions: 1, input_tokens: 0, output_tokens, cache_read_tokens: 0, cache_write_tokens: 0, cost_micros: 0, agent_ms: 0 })
    await page.route("**/api/usage?**", (route) => route.fulfill({ json: { hourly: [row("claude", 9000), row("codex", 3000)], sessions: [], samples: [] } }))
    await page.goto("/usage")
    const hero = page.locator('[data-slot="usage-hero"]')
    await expect(hero).toContainText("12K")
    // Exact: on the first day of a week the daily average reads 12K too.
    expect(await style(hero.getByText("12K", { exact: true }), "font-size")).toBe("28px")
    expect(await style(page.locator('[data-slot="chart-average"]'), "stroke-dasharray")).not.toBe("none")
    // The legend swatch and the bar share the agent's token, so Claude reads the same colour everywhere.
    const swatch = page.getByRole("list", { name: "Legend" }).getByRole("listitem").first().locator("span[aria-hidden]")
    await expect(swatch).toHaveCSS("background-color", await backgroundToken(swatch, "--series-1"))
  })

  test("the topology diagram is drawn at its own size", async ({ page, browserName }) => {
    test.skip(browserName !== "chromium", "layout only")
    await desktop(page)
    await page.route("**/api/topology", (route) =>
      route.fulfill({ json: { self: { id: "g", name: "gw", os: "linux", relay: "" }, peers: [{ id: "p", name: "peer", os: "linux", state: "reachable", connection: "direct", relay: "", sessions: 0 }] } }),
    )
    await page.goto("/machines/topology")
    const box = await page.locator('[data-slot="topology-diagram"]').boundingBox()
    expect(box?.width).toBeGreaterThan(300)
  })

  test("the terminal background fills its pane in the active theme", async ({ page }) => {
    await desktop(page)
    await page.emulateMedia({ colorScheme: "light" })
    await page.goto("/sessions")
    await expect(page.getByRole("link", { name: "System", exact: true })).toBeVisible()
    expect(await page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue("--terminal-bg").trim())).toMatch(/^#f{3,6}$/)
  })

  test("waiting strip is opaque, so the thread never shows through it", async ({ page }) => {
    await desktop(page)
    await page.route("**/api/sessions", (route) => {
      if (route.request().method() !== "GET") return route.fallback()
      return route.fulfill({ json: [{ ...session, transport: "acp", conversation_state: "idle", waiting: [{ kind: "shell" }, { kind: "monitor" }] }] })
    })
    await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({ body: composerFixture, contentType: "application/x-ndjson" }))
    await page.route("**/api/sessions/*/conversation/config-options", (route) => route.fulfill({ json: [] }))
    await page.goto("/sessions/local/local-one")
    const strip = page.locator('[data-slot="waiting-strip"]')
    await expect(strip).toContainText("2 background tasks")
    // Opaque base colour (no alpha channel); the accent tint is layered on top as an image.
    expect(await style(strip, "background-color")).not.toMatch(/rgba|transparent|\/\s*0?\.\d/)
    expect(await style(strip, "background-image")).toContain("linear-gradient")
  })

  test("conversation kit styling: bubble, tool row, agent text, permission card, composer glass", async ({ page }) => {
    await desktop(page)
    const text = `Ship it ${"long message ".repeat(60)}`
    const body = [
      { seq: 1, ts: 1, kind: "user_message_chunk", payload: { text: { text } } },
      { seq: 2, ts: 2, kind: "tool_call", payload: { toolCallId: "read-one", title: "Read worker.go", kind: "read", status: "completed" } },
      { seq: 3, ts: 3, kind: "agent_message_chunk", payload: { text: { text: "Plain agent reply\n\nSecond paragraph\n\n- first point\n- second point" } } },
      { seq: 4, ts: 4, kind: "plan", payload: { entries: [{ priority: "high", status: "in_progress", content: "Publish the branch" }] } },
      { seq: 5, ts: 5, kind: "permission_request", payload: { requestId: "p1", tool: "Bash", summary: "Run tests", options: [{ id: "allow", label: "Allow once" }, { id: "deny", label: "Deny" }] } },
      { seq: 6, ts: 6, kind: "prompt", payload: { from: { session: "local-two", name: "Reviewer", task: "t_1", kind: "reply", state: "completed" }, text: { text: "[agentpack reply]\n---\nLooks **fine**." } } },
    ].map((entry) => `${JSON.stringify(entry)}\n`).join("")
    await page.route("**/api/sessions", (route) => {
      if (route.request().method() !== "GET") return route.fallback()
      return route.fulfill({ json: [{ ...session, transport: "acp" }] })
    })
    await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({ body, contentType: "application/x-ndjson" }))
    await page.route("**/api/sessions/*/conversation/config-options", (route) => route.fulfill({ json: [] }))
    await page.goto("/sessions/local/local-one")
    const token = (property: string, value: string, read: string) =>
      page.evaluate(({ property, value, read }) => {
        const probe = document.createElement("div")
        probe.style.setProperty(property, value)
        document.body.appendChild(probe)
        const color = getComputedStyle(probe).getPropertyValue(read)
        probe.remove()
        return color
      }, { property, value, read })

    // User messages are full-width cards on the thread's left edge, in the neutral track token.
    const bubble = page.locator('[data-slot="user-bubble"]')
    await expect(bubble).toContainText("Ship it")
    expect(await style(bubble, "background-color")).toBe(await token("background", "var(--track)", "background-color"))
    const box = await bubble.boundingBox()
    const agentBox = await page.locator('[data-slot="agent-message"]').first().boundingBox()
    expect(box?.width ?? 0).toBeGreaterThan(560)
    expect(Math.abs((box?.x ?? 0) - (agentBox?.x ?? -100))).toBeLessThan(2)

    // Another agent's answer is an outlined card, not a filled bubble, with its markdown rendered.
    const reply = page.locator('[data-slot="reply-card"]')
    await expect(reply).toContainText("Reply from Reviewer · completed")
    await expect(reply.locator("strong")).toHaveText("fine")
    await expect(reply.getByRole("button", { name: "Open Reviewer" })).toBeVisible()
    expect(await style(reply, "background-color")).toBe(transparent)
    expect(await style(reply, "border-top-color")).toBe(await token("border-top", "0.5px solid var(--sep)", "border-top-color"))

    // Tool rows are unboxed and use tool-specific icons.
    const row = page.locator("[data-tool-row]")
    await expect(row).toContainText("Read worker.go")
    expect(await style(row, "background-color")).toBe(transparent)
    expect(await style(row, "border-top-width")).toBe("0px")
    await expect(row.locator("summary .lucide-book-open")).toHaveCount(1)

    // Agent messages use the body foreground, not the link accent.
    const block = page.locator('[data-slot="agent-message"]').first()
    await expect(block).toContainText("Plain agent reply")
    expect(await style(block, "color")).toBe(await style(page.locator("body"), "color"))
    // Paragraphs are spaced and lists keep their bullets despite preflight.
    expect(await style(block.locator(".md > div").nth(1), "margin-top")).not.toBe("0px")
    expect(await style(block.locator("ul"), "list-style-type")).toBe("disc")

    // Permission cards use the warn border token and show focus.
    const card = page.locator('[data-slot="permission-card"]')
    await expect(card).toBeVisible()
    expect(await style(card, "border-top-color")).toBe(await token("border-top", "0.5px solid var(--warn)", "border-top-color"))
    await card.focus()
    expect(await style(card, "box-shadow")).not.toBe("none")

    // The plan pill above the composer is translucent chrome.
    const dock = page.locator('[data-slot="plan-pill"]')
    await expect(dock).toBeVisible()
    expect(await style(dock, "backdrop-filter")).not.toBe("none")
    await expect(page.locator('[data-slot="plan-pill"]')).toContainText("Publish the branch")
  })
})

// Behaviour of the conversation pane: Chromium only, it cannot differ by engine.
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
    await page.route("**/api/sessions/*/conversation/config-options", (route) => route.fulfill({ json: [] }))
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

  test("bypass mode is red, menus use NSMenu metrics, and the composer is focused close under the thread", async ({ page }) => {
    await desktop(page)
    await page.route("**/api/sessions", (route) => {
      if (route.request().method() !== "GET") return route.fallback()
      return route.fulfill({ json: [{ ...session, transport: "acp" }] })
    })
    await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({ body: composerFixture, contentType: "application/x-ndjson" }))
    await page.route("**/api/sessions/*/conversation/config-options", (route) => route.fulfill({ json: [
      { type: "select", id: "mode", name: "Mode", currentValue: "bypassPermissions", options: [{ value: "default", name: "Manual" }, { value: "plan", name: "Plan" }, { value: "bypassPermissions", name: "Bypass permissions" }] },
    ] }))
    await page.goto("/sessions/local/local-one")
    await expect(page.getByRole("textbox", { name: "Message" })).toBeFocused()

    // Bypass is a short red word with a broken shield: small, and not colour alone.
    const trigger = page.getByRole("button", { name: "Permissions: Bypass permissions" })
    await expect(trigger).toHaveAttribute("data-danger", "true")
    await expect(trigger).toHaveText("Bypass")
    expect(await style(trigger, "color")).not.toBe(await style(page.getByRole("button", { name: "Attach files" }), "color"))

    // The thread reserves the composer's height plus a 36 px gap, not a fixed 256 px.
    const composer = page.locator('[aria-label="Conversation"] ~ div').filter({ has: page.getByRole("textbox", { name: "Message" }) }).locator("> div").first()
    const reserved = await page.locator('[aria-label="Conversation"]').evaluate((element) => parseFloat(getComputedStyle(element).paddingBottom))
    expect(reserved - (await composer.boundingBox())!.height).toBe(36)

    await trigger.click()
    const bypass = page.getByRole("menuitemradio", { name: "Bypass permissions" })
    await expect(bypass).toBeVisible()
    expect(await style(bypass, "height")).toBe("26px")
    expect(await style(page.locator('[data-slot="dropdown-menu-content"]'), "border-top-left-radius")).toBe("12px")
    // Dangerous modes are their own group.
    await expect(page.getByRole("menu").getByRole("separator")).toHaveCount(1)
  })

  test("notices and compactions render in the thread", async ({ page }) => {
    await desktop(page)
    await page.route("**/api/sessions", (route) => {
      if (route.request().method() !== "GET") return route.fallback()
      return route.fulfill({ json: [{ ...session, transport: "acp" }] })
    })
    await page.route("**/api/sessions/*/conversation/config-options", (route) => route.fulfill({ json: [] }))
    await page.route("**/api/sessions/*/blobs/**", (route) =>
      route.fulfill({ body: conversationImage, contentType: "image/png" }),
    )
    await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({ body: conversationFixture, contentType: "application/x-ndjson" }))
    await page.goto("/sessions/local/local-one")
    const compaction = page.locator('[data-slot="conversation-compaction"]')
    await expect(compaction).toHaveCount(1)
    await expect(compaction).toContainText("Context compacted")
    await expect(compaction).not.toContainText("completed")
    await expect(compaction).toContainText("Compaction summary retained.")
  })

  test("reviewing a changed file widens the inspector and sends line comments as one prompt", async ({ page }) => {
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
    const inspector = page.locator('[data-slot="conversation-inspector"]')
    expect(await style(inspector, "width")).toBe("272px")
    await inspector.getByRole("button", { name: /terminal_client\.go/ }).click()
    expect(await style(inspector, "width")).toBe("480px")
    const line = inspector.locator('[data-slot="inspector-diff"] .group').last()
    const add = line.locator('[data-slot="diff-comment-add"]')
    expect(await style(add, "opacity")).toBe("0")
    await line.hover()
    await expect.poll(() => style(add, "opacity")).toBe("1")
    await add.click()
    await inspector.getByRole("textbox", { name: "Comment on internal/network/terminal_client.go:1" }).fill("Clamp the offset.")
    await inspector.getByRole("button", { name: "Add comment" }).click()
    await inspector.getByRole("button", { name: "Send 1 comment to Claude" }).click()
    await expect.poll(() => prompts).toEqual([{ text: "internal/network/terminal_client.go:1: Clamp the offset." }])
    await expect(inspector.getByRole("button", { name: /Send 1 comment/ })).toHaveCount(0)
  })

  test("sidebar status dot: accent arc while working, solid dot when finished unread, warn for needs you", async ({ page }) => {
    await desktop(page)
    await page.route("**/api/sessions", (route) => {
      if (route.request().method() !== "GET") return route.fallback()
      return route.fulfill({
        json: [
          { ...session, transport: "acp", conversation_state: "working" },
          { ...session, id: "local-two", name: "Another", transport: "acp", conversation_state: "needs_you" },
          // Activity after this browser's first-visit baseline: finished and unread.
          { ...session, id: "local-three", name: "Finished", transport: "acp", conversation_state: "idle", last_event_at: "2099-01-01T00:00:00Z" },
          // Its turn ended with background work open: waiting, neither working nor finished.
          { ...session, id: "local-four", name: "Nightly e2e", transport: "acp", conversation_state: "idle", waiting: [{ kind: "shell" }, { kind: "monitor" }] },
        ],
      })
    })
    await page.goto("/sessions")
    const token = (value: string) =>
      page.evaluate((value) => {
        const probe = document.createElement("div")
        probe.style.background = value
        document.body.appendChild(probe)
        const color = getComputedStyle(probe).backgroundColor
        probe.remove()
        return color
      }, value)
    const working = page.locator('[data-row-key="local:local-one"] [data-slot="agent-dot"]')
    await expect(working).toHaveAttribute("data-state", "working")
    expect(await style(working, "animation-name")).toBe("dot-spin")
    expect(await style(working, "border-right-color")).toBe(await token("var(--accent)"))
    expect(await style(working, "border-top-color")).toBe("rgba(0, 0, 0, 0)")
    const done = page.locator('[data-row-key="local:local-three"] [data-slot="agent-dot"]')
    await expect(done).toHaveAttribute("data-state", "done")
    expect(await style(done, "background-color")).toBe(await token("var(--accent)"))
    expect(await style(page.locator('[data-row-key="local:local-three"] span.flex-1'), "font-weight")).toBe("600")
    const needs = page.locator('[data-row-key="local:local-two"] [data-slot="agent-dot"]')
    await expect(needs).toHaveAttribute("data-state", "needs")
    expect(await style(needs, "background-color")).toBe(await token("var(--warn)"))
    // The name gets the row: no agent or status words beside it except the one trailing slot.
    await expect(page.locator('[data-row-key="local:local-two"]')).toContainText("Needs you")
    const waiting = page.locator('[data-row-key="local:local-four"] [data-slot="agent-dot"]')
    await expect(waiting).toHaveAttribute("data-state", "waiting")
    expect(await style(waiting, "animation-name")).toBe("none")
    expect(await style(waiting, "border-top-color")).toBe(await token("var(--accent)"))
    await expect(page.locator('[data-row-key="local:local-four"]')).toContainText("2 running")
    await expect(page.getByRole("region", { name: "Waiting" })).toContainText("Nightly e2e")
    await expect(page.getByRole("region", { name: "Waiting" })).toContainText("2 background tasks")
  })

  test("composer slash menu and needs-you row label", async ({ page }) => {
    await desktop(page)
    await page.route("**/api/sessions", (route) => {
      if (route.request().method() !== "GET") return route.fallback()
      return route.fulfill({
        json: [
          { ...session, transport: "acp", conversation_state: "needs_you" },
          { ...session, id: "local-two", name: "Another", conversation_state: "idle" },
        ],
      })
    })
    await page.route("**/api/sessions/*/conversation**", (route) => route.fulfill({ body: composerFixture, contentType: "application/x-ndjson" }))
    await page.goto("/sessions")
    await expect(page.getByText("Needs you").first()).toBeVisible()
    // Idle shows as the agent tile with no dot; its name is on the tile.
    await expect(page.getByRole("img", { name: "Idle" }).first()).toBeAttached()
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

  test("folded project headings rotate the chevron and show the session count", async ({ page }) => {
    await desktop(page)
    await page.goto("/sessions")
    const nav = page.getByRole("navigation", { name: "Sessions" })
    const fold = nav.locator('[data-ui="heading.fold"]').filter({ hasText: "my-project" })
    const chevron = fold.locator("svg").first()
    await expect(fold).toHaveAttribute("aria-expanded", "true")
    await expect(chevron).toHaveClass(/rotate-90/)
    await fold.click()
    await expect(fold).toHaveAttribute("aria-expanded", "false")
    await expect(chevron).not.toHaveClass(/rotate-90/)
    // Count hides while the pointer stays on the heading.
    await page.mouse.move(0, 0)
    await expect(nav.getByText("1", { exact: true })).toBeVisible()
    await expect(page.locator('[data-row-key="local:local-one"]')).toHaveCount(0)
  })

  test("?q filters rows and survives reload", async ({ page }) => {
    await desktop(page)
    await page.goto("/sessions")
    await page.getByRole("button", { name: "View options" }).click()
    await page.getByRole("searchbox", { name: "Filter sessions" }).fill("another")
    await expect(page).toHaveURL(/q=another/)
    await expect(page.locator('[data-row-key="local:local-one"]')).toHaveCount(0)
    await page.reload({ waitUntil: "commit" })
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
    await page.locator('[data-row-key="local:local-two"]').focus()
    await page.keyboard.press("ArrowDown")
    await expect(page).toHaveURL(/\/sessions\/local\/local-one$/)
    await page.locator(".xterm-helper-textarea").waitFor({ state: "attached" })
    // Opening a row on the way must not steal focus, or the next arrow would be typed into the agent.
    await expect(page.locator('[data-row-key="local:local-one"]')).toBeFocused()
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

  test("project rows reserve space for removal and Activity presents Undo as a button", async ({ page }) => {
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
    const targetHeight = Number.parseFloat(await style(remove, "height"))
    expect(targetHeight).toBeGreaterThanOrEqual(20)
    await remove.click()
    await page.getByRole("button", { name: /Removed tools.*Show activity/ }).click()
    const undo = page.getByRole("listitem").filter({ hasText: "Removed tools" }).getByRole("button", { name: "Undo" })
    expect(Number.parseFloat(await style(undo, "height"))).toBe(targetHeight)
    expect(await style(undo, "box-shadow")).not.toBe("none")
    await undo.click()
    await expect(remove).toBeAttached()
    expect(posted).toEqual([
      expect.objectContaining({ method: "DELETE", directory: session.directory, module: pin.module }),
      expect.objectContaining({ method: "POST", directory: session.directory, spec: `${pin.module}@${pin.commit}` }),
    ])
  })
})

test("the System rail is 80 px wide with caption labels and a raised selected row", async ({ page, browserName }) => {
  test.skip(browserName !== "chromium", "Chromium")
  await desktop(page)
  await page.goto("/usage")

  const rail = page.getByRole("navigation", { name: "System" })
  const selected = rail.getByRole("link", { name: "Usage", exact: true })
  const label = selected.getByText("Usage", { exact: true })
  await expect(rail).toHaveCSS("width", "80px")
  await expect(selected).toHaveCSS("background-color", await backgroundToken(selected, "--page"))
  await expect(label).toHaveCSS("font-size", (await style(label, "--t-caption")).trim())
})

test("a machine list HTTP error leaves the gateway connection item hidden", async ({ page, isMobile }) => {
  test.skip(isMobile, "desktop")
  await desktop(page)
  await page.route("**/api/nodes", (route) => route.fulfill({ status: 400, json: { error: "tailscale is not running" } }))
  await page.goto("/sessions")
  await expect(page.locator('[data-slot="toolbar"]')).toContainText(/\d+ sessions? on 1 machine/)
  await expect(page.getByText("Discovering machines…")).toHaveCount(0)
  await expect(page.getByRole("button", { name: "Gateway unreachable" })).toHaveCount(0)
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
    // It ignores ?include=revisions and has no /api/projects.
    await page.route("**/api/library/agentpacks**", unlessPeer([], [{ id: "bare", name: "bare-pack", revisions: ["r1"], heads: ["r1"] }]))
    await page.route("**/api/projects**", unlessPeer([], "404 page not found", 404))
    await page.route("**/api/machine?**", unlessPeer({}, "404 page not found", 404))
  }

  test("the Library lists its bare agentpacks instead of crashing", async ({ page }) => {
    await oldPeer(page)
    await page.goto("/library")
    await expect(page.getByRole("link", { name: /bare-pack/ })).toBeVisible()
  })

  test("Machines asks for an update, with no raw 404", async ({ page }) => {
    await oldPeer(page)
    await page.goto("/machines/old")
    await expect(page.getByRole("alert")).toContainText("Update Agentpack on main to see its agents and system details.")
    await expect(page.getByText("404")).toHaveCount(0)
  })
})

test("a confirm alert places macOS-order buttons inside it on desktop and stacks them on phone", async ({ page, isMobile }) => {
  test.skip(isMobile, "desktop")
  await desktop(page)
  await page.goto("/settings/general")
  await page.getByRole("button", { name: "Stop…", exact: true }).click()
  const dialog = page.getByRole("alertdialog")
  const cancelBtn = dialog.getByRole("button", { name: "Cancel" })
  const stopBtn = dialog.getByRole("button", { name: "Stop gateway" })
  await expect(cancelBtn).toBeFocused()
  // Measure together so the opening animation cannot move the alert between reads.
  const measure = () => dialog.evaluate((el) => {
    const buttons = [...el.querySelectorAll("button")]
    const cancel = buttons.find((b) => b.textContent?.trim() === "Cancel")!.getBoundingClientRect()
    const stop = buttons.find((b) => b.textContent?.trim() === "Stop gateway")!.getBoundingClientRect()
    const alert = el.getBoundingClientRect()
    return {
      alert: { x: alert.x, right: alert.right },
      cancel: { x: cancel.x, y: cancel.y, right: cancel.right },
      stop: { x: stop.x, y: stop.y, right: stop.right },
    }
  })
  const desk = await measure()
  expect(desk.cancel.x).toBeGreaterThanOrEqual(desk.alert.x)
  expect(desk.stop.right).toBeLessThanOrEqual(desk.alert.right)
  expect(desk.stop.x).toBeGreaterThan(desk.cancel.x)
  expect(Math.abs(desk.cancel.y - desk.stop.y)).toBeLessThan(2)
  // Filled red destructive action on desktop and phone.
  await expect(stopBtn).toHaveCSS("background-color", await backgroundToken(stopBtn, "--danger"))

  // Phone stacks Cancel above the destructive action, still inside the alert.
  await cancelBtn.click()
  await expect(dialog).toBeHidden()
  await page.setViewportSize({ width: 390, height: 844 })
  await expect(page.getByRole("link", { name: "Back to System" })).toBeVisible()
  await page.getByRole("button", { name: "Stop…", exact: true }).click()
  await expect(cancelBtn).toBeFocused()
  const phone = await measure()
  expect(phone.stop.x).toBeGreaterThanOrEqual(phone.alert.x)
  expect(phone.stop.right).toBeLessThanOrEqual(phone.alert.right)
  expect(phone.stop.y).toBeGreaterThan(phone.cancel.y)
  await expect(dialog.getByRole("button").first()).toHaveText("Cancel")
})

test("a machine with no projects says so in New session", async ({ page, isMobile }) => {
  test.skip(isMobile, "desktop")
  await desktop(page)
  await page.route("**/api/projects**", (route) => route.fulfill({ json: [] }))
  await page.goto("/sessions?new=1")
  await expect(page.getByText("No projects yet")).toBeVisible()
  await expect(page.getByRole("navigation", { name: "Projects" }).getByRole("button").filter({ hasNotText: "Browse folders on" })).toHaveCount(0)
  await expect(page.getByRole("button", { name: "Start chat" })).toBeDisabled()
})

test("a grid column can be dragged wider", async ({ page, isMobile, browserName }) => {
  test.skip(isMobile || browserName !== "chromium", "desktop pointer")
  await desktop(page)
  await page.goto("/machines/topology")
  const header = page.getByRole("columnheader", { name: "Machine" })
  const before = (await header.boundingBox())!
  const resizer = page.getByRole("separator", { name: "Resize Machine column", exact: true })
  await expect(resizer).toHaveAttribute("aria-valuenow", String(Math.round(before.width)))
  await resizer.press("ArrowRight")
  await expect(resizer).toHaveAttribute("aria-valuenow", String(Math.round(before.width + 8)))
  await resizer.press("ArrowLeft")
  await expect(resizer).toHaveAttribute("aria-valuenow", String(Math.round(before.width)))
  const handle = (await resizer.boundingBox())!
  await page.mouse.move(handle.x + 1, handle.y + 5)
  await page.mouse.down()
  await page.mouse.move(handle.x + 81, handle.y + 5, { steps: 3 })
  await page.mouse.up()
  expect((await header.boundingBox())!.width).toBeCloseTo(before.width + 80, -1)

  const moved = (await resizer.boundingBox())!
  await page.mouse.move(moved.x + 1, moved.y + 5)
  await page.mouse.down()
  await page.mouse.move(moved.x + 11, moved.y + 5)
  await resizer.dispatchEvent("pointercancel", { pointerId: 1, bubbles: true })
  const cancelledWidth = (await header.boundingBox())!.width
  await page.mouse.move(moved.x + 40, moved.y + 5)
  await page.mouse.up()
  expect((await header.boundingBox())!.width).toBe(cancelledWidth)
})

test("kit styling lets the project picker open by keyboard and restores its opener", async ({ page }) => {
  await openToolsPackage(page)
  const install = page.getByRole("button", { name: "Install…" })
  await install.focus()
  await install.press("Enter")
  const dialog = page.getByRole("dialog", { name: "Choose a project" })
  await expect(dialog.getByRole("link").first()).toBeVisible()
  await page.keyboard.press("Escape")
  await expect(dialog).toBeHidden()
  await expect(install).toBeFocused()
})

for (const colorScheme of ["light", "dark"] as const) {
  test(`kit styling keeps the Install controls and selected Usage metric legible in ${colorScheme}`, async ({ page }) => {
    await page.emulateMedia({ colorScheme })
    await openToolsPackage(page)
    await page.getByRole("button", { name: "Install…" }).click()
    const destination = page.getByRole("dialog", { name: "Choose a project" }).getByRole("link").first()
    await expect(destination).toBeVisible()
    expect(await contrast(destination, "color")).toBeGreaterThanOrEqual(4.5)
    await page.keyboard.press("Escape")
    await expect(destination).toBeHidden()

    const hour = Math.floor(Date.now() / 3_600_000) * 3600
    await page.route("**/api/usage?**", (route) => route.fulfill({ json: {
      hourly: [{ hour, node_id: "gateway", harness: "claude", folder_id: "f", model: "", turns: 1, sessions: 1, input_tokens: 1, output_tokens: 1, cache_read_tokens: 0, cache_write_tokens: 0, cost_micros: 50_000, agent_ms: 1 }],
      sessions: [],
      samples: [],
    } }))
    await page.goto("/usage?metric=cost")
    const metric = page.getByRole("group", { name: "Metric", exact: true }).getByRole("button", { pressed: true }).locator("span").first()
    await expect(metric).toHaveText("Reported cost")
    expect(await contrast(metric, "color")).toBeGreaterThanOrEqual(4.5)
  })
}

test("Update on an Installed in row moves only that project to the latest version", async ({ page, isMobile }) => {
  test.skip(isMobile, "desktop")
  await desktop(page)
  const pin = (commit: string) => ({ module: "github.com/acme/tools", commit: commit.repeat(40), content_hash: "", cache_key: commit, kind: "skill", name: "tools", url: "", direct: true })
  await page.route("**/api/projects**", (route) => route.fulfill({ json: [projectRow("/work/a", [{ harness: "claude" }], { packages: [pin("a")] }), projectRow("/work/b", [{ harness: "claude" }], { packages: [pin("b")] })] }))
  await page.route("**/api/library/packages**", (route) => route.fulfill({ json: ["a", "b"].map((commit) => ({ ...pin(commit), id: commit, owner: "acme", repo: "tools" })) }))
  const posted: { spec: string; directory: string }[] = []
  await page.route("**/api/packages", (route) => {
    posted.push(route.request().postDataJSON())
    return route.fulfill({ json: { installed: true } })
  })
  await page.route("**/api/library/latest**", (route) => route.fulfill({ json: { commit: "b".repeat(40), current: ["b".repeat(40)], exact: true } }))
  await page.goto("/library/package/github.com/acme/tools")
  await page.getByRole("button", { name: "Update to bbbbbbb" }).click()
  await page.getByRole("dialog").getByRole("button", { name: "Update 1 project", exact: true }).click()
  await expect.poll(() => posted.length).toBe(1)
  expect(posted[0]).toMatchObject({ spec: `github.com/acme/tools@${"b".repeat(40)}`, directory: "/work/a", restart: false })
})

test("a long project path stays inside the New session sheet", async ({ page, isMobile }) => {
  test.skip(isMobile, "desktop")
  await desktop(page)
  const long = `/work/${"very-long-folder-name/".repeat(12)}project`
  await page.route("**/api/projects**", (route) => route.fulfill({ json: [projectRow(long, [{ harness: "claude", mode: "" }])] }))
  await page.goto("/sessions?new=1")
  // Measure together so the opening animation cannot move the sheet between reads.
  const overflow = await page.getByRole("dialog").getByText(long, { exact: true }).last().evaluate((project) => {
    const sheet = project.closest('[role="dialog"]')!
    const start = sheet.querySelector('button[type="submit"]')!
    return Math.max(start.getBoundingClientRect().right, project.getBoundingClientRect().right) - sheet.getBoundingClientRect().right
  })
  expect(overflow).toBeLessThanOrEqual(0)
  // With only the default mode, there is no choice to show.
  await expect(page.getByRole("combobox", { name: "Mode" })).toHaveCount(0)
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
  await wrapper.getByRole("button", { name: "More actions" }).click()
  await page.getByRole("menuitem", { name: "Stop agent…" }).click()
  await page.getByRole("alertdialog").getByRole("button", { name: "Stop agent" }).click()
  await expect(wrapper).toContainText("Stopping…")
  finish()
  await expect(wrapper).not.toContainText("Stopping…")
})

test.describe("kit styling for filters", () => {
  test("active triggers, pressed chips and removable tokens use the accent tint", async ({ page }) => {
    await desktop(page)
    await page.goto("/sessions?status=stopped")
    const trigger = page.getByRole("button", { name: "View options, 1 filter on", exact: true })
    const token = page.getByRole("button", { name: "Status: Stopped. Edit filters", exact: true })
    const tint = await trigger.evaluate((element) => {
      const sample = document.createElement("span")
      sample.style.backgroundColor = "var(--accent-tint)"
      element.append(sample)
      const color = getComputedStyle(sample).backgroundColor
      sample.remove()
      return color
    })
    expect(tint).not.toBe(transparent)
    await expect(trigger).toHaveCSS("background-color", tint)
    await expect(token.locator("..")).toHaveCSS("background-color", tint)
    await expect(page.getByRole("button", { name: "Remove status filter" })).toBeVisible()
    await trigger.click()
    const status = page.getByRole("group", { name: "Status", exact: true })
    const pressed = status.getByRole("button", { pressed: true, name: /^Stopped/ })
    const zero = status.getByRole("button", { pressed: false, name: "Needs you 0" })
    await expect(pressed).toHaveCSS("background-color", tint)
    expect(await style(pressed, "box-shadow")).not.toBe("none")
    expect(await style(zero, "color")).toBe(await style(zero.getByText("0", { exact: true }), "color"))
    await expect(status.getByRole("button", { name: "Any status" })).toBeVisible()
  })
})

test("marquee scrolls truncated text and wraps under reduced motion", async ({ page, isMobile }) => {
  test.skip(isMobile, "desktop")
  await desktop(page)
  // Config defaults to reduced motion; allow the scroll animation for this check.
  await page.emulateMedia({ reducedMotion: "no-preference" })
  const long = "A very long session title that must overflow the sidebar row and scroll once"
  await page.route("**/api/sessions", (route) => {
    if (route.request().method() !== "GET") return route.fallback()
    return route.fulfill({ json: [{ ...session, id: "long-one", name: long, state: { ...session.state, running: false } }] })
  })
  await page.goto("/sessions")
  const title = page.locator('[data-slot="marquee"]').filter({ hasText: long })
  await expect(title).toBeVisible()
  await title.evaluate((el) => {
    Object.defineProperty(el, "scrollWidth", { configurable: true, get: () => 400 })
    Object.defineProperty(el, "clientWidth", { configurable: true, get: () => 120 })
  })
  const row = page.locator('[data-source-row]').filter({ hasText: long })
  await row.hover()
  await expect(title).toHaveAttribute("data-scrolling", "true")
  expect(await style(title.locator(":scope > span"), "animation-name")).toContain("marquee-pan")
  await page.emulateMedia({ reducedMotion: "reduce" })
  await expect(title).toHaveCSS("white-space", "normal")
})

test("a blocked goal word on the bar uses the amber warning tone", async ({ page, isMobile }) => {
  test.skip(isMobile, "desktop")
  await desktop(page)
  const goal = { objective: "Ship it", state: "blocked", engine: "native", last_reason: "sign-in required" }
  await page.route("**/api/sessions", (route) => {
    if (route.request().method() !== "GET") return route.fallback()
    return route.fulfill({ json: [{ ...session, id: "chat-one", transport: "acp", goal }] })
  })
  await page.route("**/api/sessions/*/conversation**", (route) =>
    route.fulfill({
      body: `${JSON.stringify({ seq: 1, ts: 1, kind: "goal_update", payload: goal })}\n`,
      contentType: "application/x-ndjson",
    }),
  )
  await page.goto("/sessions/local/chat-one")
  const word = page.locator('[data-slot="goal-pill"] .font-medium').filter({ hasText: "Goal blocked" })
  await expect(word).toBeVisible()
  const warn = await backgroundToken(page.locator("body"), "--warn-word")
  // The parked title uses the warning word colour; compare computed color via a text probe.
  const color = await word.evaluate((el) => getComputedStyle(el).color)
  const probe = await page.locator("body").evaluate((_, token) => {
    const sample = document.createElement("span")
    sample.style.color = `var(${token})`
    document.body.append(sample)
    const value = getComputedStyle(sample).color
    sample.remove()
    return value
  }, "--warn-word")
  expect(color).toBe(probe)
  expect(warn).not.toBe(transparent)
})
