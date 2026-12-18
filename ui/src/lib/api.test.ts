import { afterEach, describe, expect, it, vi } from "vitest"
import legacyPeer from "../../../testdata/parity/TestRustRollingUpgradeGoParity/legacy-browser.json"
import { api, ApiError, errorText, request, responseError, routeMissing, traceOf } from "./api"

const page = '<!DOCTYPE html> <!--[if lt IE 7]> <html class="no-js ie6 oldie" lang="en-US"> <![endif]-->'

function respond(body: string, status: number) {
  vi.stubGlobal("fetch", async () => new Response(body, { status }))
}

describe("api errors", () => {
  afterEach(() => vi.unstubAllGlobals())

  it("never shows a proxy's HTML error page", async () => {
    vi.stubGlobal("location", { origin: "https://gateway.test" })
    respond(page, 502)
    await expect(api("/api/agent-sessions", { machine: "node-123" })).rejects.toThrow(
      "The gateway didn't answer. It may be restarting; try again in a moment.",
    )
    await expect(api("/api/sessions/s1/conversation/prompt", { body: { text: "hello" } })).rejects.toThrow(
      "The gateway stopped responding. The request may have gone through.",
    )
    respond(page, 524)
    await expect(api("/api/projects")).rejects.toThrow(
      "The machine took too long to answer. Try again in a moment.",
    )
  })

  it("shows Needs update for the recorded older peer", async () => {
    vi.stubGlobal("location", { origin: "https://gateway.test" })
    const reply = legacyPeer[0]!
    const fetch = vi.fn(async (_url: URL) => new Response(reply.body, { status: reply.status }))
    vi.stubGlobal("fetch", fetch)
    const error = await api("/api/projects/artifacts", { machine: "go-node", query: { directory: "/fixture" } }).catch((caught: unknown) => caught)
    expect(String(fetch.mock.calls[0]?.[0])).toBe("https://gateway.test/api/projects/artifacts?node=go-node&directory=%2Ffixture")
    expect(errorText(error)).toBe("Needs update")
  })

  it("keeps the gateway's own messages", async () => {
    vi.stubGlobal("location", { origin: "https://gateway.test" })
    respond("remote node connection failed\n", 502)
    await expect(api("/api/projects")).rejects.toThrow("remote node connection failed")
    respond(JSON.stringify({ error: "not found" }), 404)
    await expect(api("/api/projects")).rejects.toThrow("not found")
  })

  it("reads only a router's 404 as a missing route", () => {
    expect(routeMissing(new ApiError("not found", 404))).toBe(true)
    expect(routeMissing(new ApiError("404 page not found", 404))).toBe(true)
    expect(routeMissing(new ApiError("session unavailable", 404))).toBe(false)
    expect(routeMissing(new ApiError("not found", 500))).toBe(false)
  })

  it("replaces Go and network errors with plain words", async () => {
    vi.stubGlobal("location", { origin: "https://gateway.test" })
    respond('Post "http://127.0.0.1:4242/prompt": dial tcp 127.0.0.1:4242: connect: connection refused\n', 502)
    await expect(api("/api/projects")).rejects.toThrow("The machine didn't answer. It may be offline or restarting.")
    respond("context canceled", 500)
    await expect(api("/api/projects")).rejects.toThrow("Something went wrong on the machine. Try again.")
  })
})

describe("responseError", () => {
  it("replaces a proxy's HTML error page with a sentence", () => {
    const error = responseError(new Response(null, { status: 502 }), "<!DOCTYPE html><html><body>Cloudflare</body></html>")
    expect(error.message).not.toContain("<")
    expect(error.status).toBe(502)
  })

  it("reads structured JSON code and message fields", () => {
    const error = responseError(
      new Response(null, { status: 409 }),
      JSON.stringify({ code: "name_taken", message: "A package named trustmind-eng already exists." }),
    )
    expect(error.status).toBe(409)
    expect(error.code).toBe("name_taken")
    expect(error.message).toBe("A package named trustmind-eng already exists.")
  })
})

describe("one fetch core", () => {
  afterEach(() => vi.unstubAllGlobals())

  it("routes to the node, sends an upload with its type and keeps the failing response's headers", async () => {
    vi.stubGlobal("location", { origin: "https://gateway.test" })
    const sent: { url: string; init: RequestInit }[] = []
    vi.stubGlobal("fetch", async (url: URL, init: RequestInit) => {
      sent.push({ url: String(url), init })
      return new Response("archive unavailable", { status: 503, headers: { "X-Agentpack-Archive-Main": "main-1", "X-Agentpack-Trace": "gateway-trace" } })
    })
    const file = new Blob(["png"], { type: "image/png" })
    const error = await request("/api/sessions/s1/conversation/blobs", { machine: "peer-1", upload: file }).catch((caught: unknown) => caught)
    expect(sent[0]!.url).toBe("https://gateway.test/api/sessions/s1/conversation/blobs?node=peer-1")
    expect(sent[0]!.init.method).toBe("POST")
    expect(sent[0]!.init.body).toBe(file)
    expect(new Headers(sent[0]!.init.headers).get("Content-Type")).toBe("image/png")
    expect(error).toBeInstanceOf(ApiError)
    expect((error as ApiError).headers?.get("X-Agentpack-Archive-Main")).toBe("main-1")
    expect(traceOf(error)).toBe("gateway-trace")
  })

  it("says Needs update for a peer without the route, and the message otherwise", () => {
    expect(errorText(new ApiError("404 page not found", 404))).toBe("Needs update")
    expect(errorText(new ApiError("session unavailable", 404))).toBe("session unavailable")
    expect(errorText("boom", "Couldn't commit.")).toBe("Couldn't commit.")
  })
})
