import { expect, test } from "vitest"
import { estimate, measured, mentioned, mentionHints, tokens } from "./context"

test("formats token estimates and measured occupancy", () => {
  expect(estimate("x".repeat(40))).toBe(10)
  expect(tokens(850)).toBe("850")
  expect(tokens(2000)).toBe("2k")
  expect(measured(1000, 2000)).toBe("50% of 2k")
  expect(measured(undefined, 2000)).toBeUndefined()
  expect(measured(500, 0)).toBeUndefined()
})

test("@names pick the members, and complete while typing", () => {
  const members = [{ id: "p", name: "Pip" }, { id: "h", name: "Honey" }]
  expect(mentioned("@honey, draft it", members)).toEqual(["h"])
  expect(mentioned("mail@pip.dev @Pippa", members)).toEqual([])
  expect(mentionHints("ask @ho", ["Pip", "Honey"]).map((hint) => hint.value)).toEqual(["@Honey"])
  expect(mentionHints("ask @honey", ["Pip", "Honey"])).toEqual([])
})
