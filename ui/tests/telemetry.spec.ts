import { spawn } from "node:child_process"
import { createHash } from "node:crypto"
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import path from "node:path"
import { createInterface } from "node:readline"
import { expect, test as base, type APIRequestContext } from "@playwright/test"
import { mockAPI, session } from "./helpers"

const target = path.resolve(import.meta.dirname, "../../rustlibs/target/debug")
const windows = process.platform === "win32"
const dbName = windows ? "ap_db.dll" : process.platform === "darwin" ? "libap_db.dylib" : "libap_db.so"
const runnable = process.env.AGENTPACK_RUST_HOST || path.join(target, windows ? "ap-host.exe" : "ap-host")
const library = process.env.AGENTPACK_RUST_DB || path.join(target, dbName)

const test = base.extend<{ gateway: string }>({
  gateway: async ({ page }, use) => {
    const db = await readFile(library)
    const sha = createHash("sha256").update(db).digest("hex")
    const root = await mkdtemp(path.join(tmpdir(), "ap-ui-telemetry-"))
    try {
      const directory = path.join(root, "agentpack-libs", "db", "1.2.3", sha)
      await mkdir(directory, { recursive: true, mode: 0o700 })
      await writeFile(path.join(directory, dbName), db)
      const os = windows ? "windows" : process.platform
      const arch = process.arch === "x64" ? "amd64" : process.arch
      const pin = { name: "db", version: "1.2.3", sha256: { [os + "/" + arch]: sha } }
      await writeFile(path.join(root, "libs.lock"), JSON.stringify({ pins: { db: { abi_major: 1, libraries: [pin] } } }))
      const homes = ["HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME", "XDG_RUNTIME_DIR", "XDG_RUNTIME_HOME", "CODEX_HOME", "CLAUDE_CONFIG_DIR", "GROK_HOME", "OPENCODE_DATA_DIR", "AGENTPACK_HOME", "AGENTPACK_TEST_HOME"]
      const child = spawn(runnable, ["serve-browser", "127.0.0.1:0"], {
        cwd: root,
        env: {
          ...Object.fromEntries(homes.map((key) => [key, root])),
          SystemRoot: process.env.SystemRoot,
          AGENTPACK_UI: path.resolve(import.meta.dirname, "../dist"),
          AGENTPACK_ACTIVE_PROBES: "0",
          TS_SOCKET: path.join(root, "none.sock"),
        },
        stdio: ["ignore", "pipe", "pipe"],
      })
      let errors = ""
      child.stderr.on("data", (chunk) => { errors += String(chunk) })
      child.on("error", (error) => { errors += error.message })
      const closed = new Promise<void>((resolve) => child.once("close", () => resolve()))
      const stdout = createInterface({ input: child.stdout })
      try {
        const line = await stdout[Symbol.asyncIterator]().next()
        const origin = line.value as string | undefined
        if (!origin?.startsWith("http://127.0.0.1:")) throw new Error("Rust telemetry gateway failed to start: " + errors)
        const claim = await page.request.post(origin + "/api/claim", {
          headers: { Origin: origin },
          data: { email: "owner@example.com", password: "a-long-test-password" },
        })
        expect(claim.ok(), await claim.text()).toBe(true)
        await mockAPI(page, { passthrough: ["/api/config", "/api/telemetry"] })
        await use(origin)
      } finally {
        stdout.close()
        child.kill()
        await closed
      }
    } finally {
      await rm(root, { recursive: true, force: true })
    }
  },
})

type BrowserError = { trace_id: string; attrs: { message: string; ui_build_id: string; breadcrumbs: { kind: string; trace_id?: string }[] } }

async function storedErrors(request: APIRequestContext, origin: string) {
  const response = await request.get(origin + "/api/logs/issues")
  expect(response.ok(), await response.text()).toBe(true)
  const issues: { kind: string; fingerprint: string; count: number }[] = await response.json()
  return Promise.all(issues.filter((issue) => issue.kind === "ui.error").map(async ({ fingerprint, count }) => {
    const detail = await request.get(origin + "/api/logs/issues/" + fingerprint)
    expect(detail.ok(), await detail.text()).toBe(true)
    const { sample }: { sample: BrowserError } = await detail.json()
    return { count, ...sample }
  }))
}

test("a throwing component persists one browser error on pagehide with breadcrumbs and the last API trace", async ({ page, gateway }) => {
  await page.route("**/api/sessions", (route) => route.fulfill({ json: [{ ...session, directory: 0 }] }))
  await page.goto(gateway)
  await expect(page.getByRole("alert").filter({ hasText: /^Couldn't open this view:/ })).toBeVisible()
  await page.evaluate(() => window.dispatchEvent(new PageTransitionEvent("pagehide")))
  await expect.poll(async () => (await storedErrors(page.request, gateway)).map((event) => event.count)).toEqual([1])
  const [event] = await storedErrors(page.request, gateway)
  const config = await (await page.request.get(gateway + "/api/config")).json()
  expect(config.ui_build_id).toMatch(/^[\w-]{8}$/)
  expect(event!.attrs.ui_build_id).toBe(config.ui_build_id)
  expect(event!.attrs.breadcrumbs.length).toBeGreaterThan(0)
  expect(event!.trace_id).toBe(event!.attrs.breadcrumbs.filter((crumb) => crumb.kind === "api").at(-1)?.trace_id)
})

test("a query function that throws persists one browser error", async ({ page, gateway }) => {
  await page.route("**/api/sessions", (route) => route.fulfill({ json: [] }))
  // A null body makes the limits queryFn throw while destructuring, outside any render.
  await page.route("**/api/limits", (route) => route.fulfill({ contentType: "application/json", body: "null" }))
  await page.goto(gateway)
  await expect.poll(async () => (await storedErrors(page.request, gateway))
    .filter((event) => event.attrs.message.includes("'limits'"))
    .map((event) => event.count)).toEqual([1])
})
