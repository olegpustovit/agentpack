// @vitest-environment node

import { describe, expect, it } from "vitest"
import { selectCheckout } from "./checkout-selection"

describe("selectCheckout", () => {
  const keys = ["main", "first", "second", "third"]
  it("replaces, toggles, and selects ranges in either direction", () => {
    const first = selectCheckout(keys, new Set(["main"]), "main", "first", "single")
    expect([...first]).toEqual(["first"])
    expect([...selectCheckout(keys, first, "first", "third", "toggle")]).toEqual(["first", "third"])
    expect([...selectCheckout(keys, first, "first", "first", "toggle")]).toEqual([])
    expect([...selectCheckout(keys, first, "third", "first", "range")]).toEqual(["first", "second", "third"])
    expect([...selectCheckout(keys, first, "gone", "first", "range")]).toEqual(["first"])
  })
})
