import { act } from "react"
import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { createRoot, type Root } from "react-dom/client"
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import type { SessionInfo } from "@/lib/api-types"
import type { ThreadState } from "./model"
import { ConversationInspector } from "./conversation-inspector"

const thread: ThreadState = { items: [], needs_you: false, working: false }
const info: SessionInfo = {
  id: "session-1",
  directory: "/work/project",
  harness: "claude",
  mode: "default",
  state: { interactive: false, running: true, restarting: false, rows: 40, columns: 120, exit_code: 0 },
  started_by: { kind: "user", user: "Ada" },
}

let container: HTMLDivElement
let root: Root
const client = new QueryClient()

beforeEach(() => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })
  container = document.createElement("div")
  document.body.appendChild(container)
  root = createRoot(container)
  act(() => root.render(<QueryClientProvider client={client}><ConversationInspector thread={thread} info={info} machine="local" open /></QueryClientProvider>))
})

afterEach(() => {
  act(() => root.unmount())
  container.remove()
})

describe("conversation inspector", () => {
  it("shows an empty state without a local collapse control", () => {
    expect(container.textContent).toContain("Files Claude edits appear here.")
    expect(container.textContent).not.toContain("Session")
    expect(container.textContent).not.toContain("This agent supports")
    expect(container.textContent).not.toContain("Viewers")

    const panel = container.querySelector<HTMLDivElement>("#conversation-inspector-content")!
    expect(panel.hidden).toBe(false)
    expect(container.querySelector('[aria-controls="conversation-inspector-content"]')).toBeNull()
  })

  it("shows changed files from the thread and opens Review on click", () => {
    const onOpenReview = vi.fn()
    const withDiff: ThreadState = {
      ...thread,
      items: [
        {
          kind: "tool",
          data: {
            title: "Edit",
            content: [{ type: "diff", path: "src/main.go", oldText: "old line\n", newText: "new line\n" }],
          },
        },
      ],
    }
    act(() => root.render(<QueryClientProvider client={client}><ConversationInspector thread={withDiff} info={info} machine="local" open onOpenReview={onOpenReview} /></QueryClientProvider>))
    const row = container.querySelector<HTMLButtonElement>('button[title="src/main.go"]')!
    expect(row.textContent).toContain("main.go")
    expect(row.textContent).toContain("src")
    expect(container.textContent).toContain("Changes · 1")
    expect(container.textContent).toContain("+1")
    expect(container.textContent).toContain("−1")
    act(() => row.click())
    expect(onOpenReview).toHaveBeenCalledWith("src/main.go")
    expect(container.querySelector('[data-slot="inspector-diff"]')).toBeNull()
    expect(container.querySelector('[data-ui="panel.quick-look"]')).toBeNull()
  })

  it("hides when the toolbar closes the inspector", () => {
    act(() => root.render(<QueryClientProvider client={client}><ConversationInspector thread={thread} info={info} machine="local" open={false} /></QueryClientProvider>))
    expect(container.querySelector<HTMLDivElement>("#conversation-inspector-content")!.parentElement?.hidden).toBe(true)
  })
})
