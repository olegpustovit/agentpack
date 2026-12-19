// @vitest-environment node

import { describe, expect, it } from "vitest"
import { mcpLabel } from "@/features/conversation/tool-title"
import { applyChange, failedLine } from "./project-apps"
import { readProjectApps } from "@/lib/validate"

const data = () => ({
  apps: [{ name: "web", run: "bun run dev", instance: { state: "running" as const, url: "http://localhost:4000/" } }],
  env: [{ name: "A", value: "1" }],
})

describe("project apps", () => {
  it("shows a gesture before the gateway answers", () => {
    expect(applyChange(data(), { kind: "stop", app: "web" }).apps[0]!.instance).toMatchObject({ state: "stopping", url: undefined })
    expect(applyChange(data(), { kind: "start", app: "web" }).apps[0]!.instance?.state).toBe("preparing")
    // Restart reruns only the run command.
    expect(applyChange(data(), { kind: "restart", app: "web" }).apps[0]!.instance?.state).toBe("starting")
  })

  it("stops another checkout's copy without touching this one", () => {
    const copies = { ...data(), apps: [{ ...data().apps[0]!, instances: [{ directory: "/w", branch: "main", own: true, state: "running" as const }, { directory: "/w-fix", branch: "fix", state: "running" as const }] }] }
    const app = applyChange(copies, { kind: "stop", app: "web", directory: "/w-fix" }).apps[0]!
    expect(app.instance?.state).toBe("running")
    expect(app.instances?.map((copy) => copy.state)).toEqual(["running", "stopping"])
  })

  it("keeps the instance through a rename and sorts by name", () => {
    const next = applyChange(data(), { kind: "save", app: { name: "api", run: "uv run api" }, previous: "web" })
    expect(next.apps.map((app) => [app.name, app.instance?.state])).toEqual([["api", "running"]])
  })

  it("declares, binds and removes variables", () => {
    let next = applyChange(data(), { kind: "env", name: "GITHUB_TOKEN", entry: { secret: true } })
    expect(next.env.map((row) => row.name)).toEqual(["A", "GITHUB_TOKEN"])
    next = applyChange(next, { kind: "bind", name: "GITHUB_TOKEN", credential: "c1" })
    expect(next.env[1]).toEqual({ name: "GITHUB_TOKEN", secret: true, bound: true })
    expect(applyChange(next, { kind: "env", name: "A", entry: null }).env.map((row) => row.name)).toEqual(["GITHUB_TOKEN"])
  })

  it("says what failed", () => {
    expect(failedLine({ state: "failed", error_code: "prepare_exit", exit_code: 1, trace_id: "t1" })).toBe("Prepare failed · exit 1 · Trace t1")
    expect(failedLine({ state: "failed", exit_code: 2 })).toBe("Failed · exit 2")
  })

  it("names app tool calls in chat", () => {
    const label = (tool: string, args: unknown) => mcpLabel({ server: "agentpack", tool }, args, String, String)
    expect(label("start_app", { name: "satdb" })).toEqual(["Started app", "satdb"])
    expect(label("start_app", { name: "satdb", restart: true })).toEqual(["Restarted app", "satdb"])
    // While start_app waits it must not read as done next to the Working line.
    expect(mcpLabel({ server: "agentpack", tool: "start_app" }, { name: "satdb" }, String, String, true)).toEqual(["Starting app", "satdb"])
    expect(label("define_app", { name: "web", app: null })).toEqual(["Removed app", "web"])
    expect(label("set_project_env", { name: "GITHUB_TOKEN", entry: { secret: true } })).toEqual(["Set", "GITHUB_TOKEN"])
  })
})


it("reads gateway apps payloads", () => {
  const data = readProjectApps({ source: "folded", apps: [{ name: "web", run: "bun run dev", git_identity: "giti-demo", instance: { state: "running", url: "http://localhost:1/" } }], env: [{ name: "A", value: "1" }] })
  expect(data.apps[0]?.instance?.url).toBe("http://localhost:1/")
  expect(data.apps[0]?.git_identity).toBe("giti-demo")
})
