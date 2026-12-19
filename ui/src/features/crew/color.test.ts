// @vitest-environment node

import { expect, test } from "vitest"
import { generate } from "./generator"
import { build } from "./squish"

const fill = (svg: string) => svg.match(/fill="([^"]+)"/)?.[1]

test("a crew agent's colour follows its seed; a built-in agent keeps its brand colour", () => {
  const a = build(generate(1), "idle", {}), b = build(generate(2), "idle", {})
  expect(fill(a)).not.toEqual(fill(b))
  expect(build(generate(1), "idle", { color: "claude" })).toContain("var(--id-claude)")
})
