import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { expect, it, vi } from "vitest"
import { clearActivity, useActivity, type Activity } from "@/lib/hud"
import { WorktreesSection } from "./worktrees-section"

// The clean-up button never opens the individual worktree confirmation.
vi.mock("@/components/kit/overlays", () => ({ ConfirmAlert: () => null, ConfirmAlertContent: () => null }))

it("hides only the eligible worktrees, keeps them hidden on remount and restores them on failure", async () => {
  vi.useFakeTimers()
  vi.stubGlobal("matchMedia", () => Object.assign(new EventTarget(), { matches: false }))
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} })
  let respond = (_response: Response) => {}
  const response = new Promise<Response>((resolve) => { respond = resolve })
  const rows = [
    { path: "/work/idle", branch: "idle-branch" },
    { path: "/work/busy", branch: "busy-branch", running: 1 },
  ]
  vi.stubGlobal("fetch", vi.fn((url: URL) => {
    switch (url.pathname) {
      case "/api/worktrees/clean": return response
      case "/api/worktrees": return Promise.resolve(Response.json({ git: true, worktrees: rows }))
      case "/api/worktrees/settings": return Promise.resolve(Response.json({ folder: "/work", clean_after: "1d" }))
      default: throw new Error("Unexpected request " + url.pathname)
    }
  }))
  const queryClient = new QueryClient()
  const container = document.body.appendChild(document.createElement("div"))
  const root = createRoot(container)
  let activity: Activity[] = []
  function Probe() {
    activity = useActivity()
    return <WorktreesSection machine="local" online settings={false} />
  }
  async function render() {
    await act(async () => root.render(<QueryClientProvider client={queryClient}><Probe /></QueryClientProvider>))
    await act(async () => { await vi.advanceTimersByTimeAsync(5) })
  }

  try {
    await render()
    expect(container.textContent).toContain("idle-branch")
    const clean = container.querySelector<HTMLButtonElement>('[data-ui="machine.worktrees.clean-now"]')!
    await act(async () => clean.click())
    await act(async () => { await vi.advanceTimersByTimeAsync(5) })
    expect(container.textContent).not.toContain("idle-branch")
    expect(container.textContent).toContain("busy-branch")
    expect(clean.textContent?.trim()).toBe("Clean up")
    expect(clean.closest('[aria-busy="true"]')).toBeTruthy()

    act(() => root.render(null))
    await render()
    expect(container.textContent).not.toContain("idle-branch")

    await act(async () => respond(Response.json({ error: "Disk read failed" }, {
      status: 500, headers: { "X-Agentpack-Trace": "1234567890abcdef1234567890abcdef" },
    })))
    await act(async () => { await vi.advanceTimersByTimeAsync(5) })
    expect(container.textContent).toContain("idle-branch")
    expect(activity[0]).toMatchObject({
      message: "Couldn't clean up worktrees: Disk read failed",
      retry: expect.any(Function),
      trace: "1234567890abcdef1234567890abcdef",
    })
  } finally {
    act(() => root.unmount())
    container.remove()
    queryClient.clear()
    clearActivity()
    vi.useRealTimers()
    vi.unstubAllGlobals()
  }
})
