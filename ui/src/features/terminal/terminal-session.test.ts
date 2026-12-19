// @vitest-environment node

import { expect, it } from "vitest"
import { TerminalInputQueue } from "./terminal-session"

it("preserves queued keystrokes in order across an attachment and backpressure", () => {
  const input = new TerminalInputQueue()
  const decoder = new TextDecoder()
  const sent: string[] = []
  const send = (bytes: Uint8Array) => sent.push(decoder.decode(bytes))
  input.push("α")
  input.push(Uint8Array.of(13))
  input.flush(send, () => false)
  expect(sent).toEqual([])
  input.flush(send, () => sent.length === 0)
  expect(sent.join("")).toBe("α")
  expect(input.pending).toBe(true)
  const beforeShellList = new TerminalInputQueue()
  beforeShellList.push("ls")
  input.append(beforeShellList)
  expect(beforeShellList.pending).toBe(false)
  expect(input.push("x".repeat(1024 * 1024))).toBe(false)
  input.flush(send, () => true)
  expect(sent.join("")).toBe("α\rls")
  expect(input.pending).toBe(false)
})
