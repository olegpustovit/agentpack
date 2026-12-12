import { act } from "react"
import { createRoot } from "react-dom/client"
import { expect, test, vi } from "vitest"
import { stepMood, useLanding, type Mood } from "./faces"

test("a progress step picks its face", () => {
  expect([undefined, "Thinking", "Writing the reply"].map(stepMood)).toEqual(["thinking", "thinking", "thinking"])
  expect(["Searching the web for Slovak winters", "Reading shmu.sk", "Running tests"].map(stepMood)).toEqual(["searching", "searching", "searching"])
  expect(stepMood("Found 6 sources")).toBe("found")
  expect(stepMood("Foundry docs")).toBe("searching")
})

test("a turn that ends well lands as found for its hold, and nothing else does", () => {
  vi.useFakeTimers()
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
  const seen: Mood[] = []
  const Probe = ({ mood }: { mood: Mood }) => { seen.push(useLanding(mood, 2400)); return null }
  const root = createRoot(document.createElement("div"))
  const show = (mood: Mood) => act(() => root.render(<Probe mood={mood} />))
  show("idle")
  show("searching")
  show("idle")
  expect(seen.at(-1)).toBe("found")
  act(() => { vi.advanceTimersByTime(2400) })
  expect(seen.at(-1)).toBe("idle")
  show("needs")
  show("idle")
  expect(seen.at(-1)).toBe("idle")
  show("thinking")
  show("failed")
  expect(seen.at(-1)).toBe("failed")
  act(() => root.unmount())
  vi.useRealTimers()
})
