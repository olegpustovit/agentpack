import { act } from "react"
import { createRoot, type Root } from "react-dom/client"
import { afterEach, beforeEach, describe, expect, it } from "vitest"
import { GoalPill } from "./goal-sheet"

let container: HTMLDivElement
let root: Root

beforeEach(() => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })
  container = document.createElement("div")
  document.body.appendChild(container)
  root = createRoot(container)
})

afterEach(() => {
  act(() => root.unmount())
  container.remove()
})

describe("goal bar", () => {
  it("holds Resume on a blocked goal until the sign-in is done", () => {
    const goal = { objective: "Ship it", state: "blocked" as const, engine: "native" as const, last_reason: "sign-in required" }
    const render = (signInOpen: boolean) => act(() => root.render(
      <GoalPill goal={goal} plan={[]} signInOpen={signInOpen} onEdit={() => {}} onAction={() => {}} />,
    ))
    const resume = () => [...container.querySelectorAll("button")].find((item) => item.textContent?.includes("Resume"))!
    render(true)
    expect(resume()).toBeTruthy()
    expect([resume().disabled, resume().title]).toEqual([true, "Sign in first"])
    render(false)
    expect(resume().disabled).toBe(false)
  })
})
