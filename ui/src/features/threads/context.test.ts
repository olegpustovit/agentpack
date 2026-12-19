// @vitest-environment node

import { expect, test } from "vitest"
import { applyHint } from "@/features/conversation/composer-hints"
import { readFileSync } from "node:fs"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"
import { crewRoute, estimate, measured, mentioned, mentionHints, messageParts, referenceHints, tagSessionIds, tokens, type SessionRef } from "./context"

test("formats token estimates and measured occupancy", () => {
  expect(estimate("x".repeat(40))).toBe(10)
  expect(tokens(850)).toBe("850")
  expect(tokens(2000)).toBe("2k")
  expect(measured(1000, 2000)).toBe("50% of 2k")
  expect(measured(undefined, 2000)).toBeUndefined()
  expect(measured(500, 0)).toBeUndefined()
})

test("@names resolve in text order, multiword and longest first", () => {
  const crew = [{ id: "f", name: "Fleet" }, { id: "fo", name: "Fleet observer" }, { id: "p", name: "Pip" }]
  expect(mentioned("@Pip then @Fleet observer", crew)).toEqual(["p", "fo"])
  expect(mentioned("@fleet observer and @Fleet", crew)).toEqual(["fo", "f"])
  expect(mentioned("ask @Fleet, then @pip", crew)).toEqual(["f", "p"])
  expect(messageParts("@Fleet observer, look", crew)).toEqual([{ text: "@Fleet observer", agent: "fo" }, { text: ", look" }])
})

test("@names match the gateway's cases", () => {
  const cases: { text: string; names: string[]; want: string[] }[] = JSON.parse(readFileSync(join(dirname(fileURLToPath(import.meta.url)), "..", "..", "..", "..", "testdata", "mentions.json"), "utf8"))
  for (const { text, names, want } of cases) {
    expect(mentioned(text, names.map((name) => ({ id: name, name }))), text).toEqual(want)
  }
})

test("@names pick the members, and complete while typing", () => {
  const members = [{ id: "p", name: "Pip" }, { id: "h", name: "Honey" }]
  expect(mentioned("@honey, draft it", members)).toEqual(["h"])
  expect(mentioned("mail@pip.dev @Pippa", members)).toEqual([])
  expect(mentionHints("ask @ho", ["Pip", "Honey"]).map((hint) => hint.value)).toEqual(["@Honey"])
  expect(mentionHints("ask @honey", ["Pip", "Honey"])).toEqual([])
})

const ref = (id: string, label: string, attention: 0 | 1 | 2, at: number, detail = "agentpack · mac"): SessionRef => ({ id: "session-" + id, node: "n1", label, detail, attention, at })
const refs = [
  ref("OLD", "Fix login", 2, 1), ref("NEW", "Fix logout", 2, 9), ref("WORK", "Refactor fix", 1, 2),
  ref("ASK", "Docs", 0, 3, "fixtures · mac"), ref("TIE", "Fix login", 2, 1), ref("18b2ae30", "Hex", 2, 0),
]

test("@ lists members above sessions ranked by match, attention and recency", () => {
  const names = ["Pip", "Honey", "Fixer"]
  const hints = referenceHints("see @fix", names, refs)
  expect(hints.map((hint) => hint.label ?? hint.value)).toEqual(["@Fixer", "Fix logout", "Fix login", "Fix login", "Refactor fix", "Docs"])
  expect(hints[2]!.value).toBe("[Fix login](/sessions/n1/session-OLD)")
  expect(referenceHints("@", names, refs).map((hint) => hint.label ?? hint.value)).toEqual(["@Pip", "@Honey", "@Fixer", "Docs", "Refactor fix", "Fix logout", "Fix login", "Fix login", "Hex"])
  // A finished member name offers no sessions, so Enter sends.
  expect(referenceHints("@pip", ["Pip", "Pippa"], [ref("P", "Pip work", 1, 1)]).map((hint) => hint.value)).toEqual(["@Pippa"])
  expect(applyHint("look @fix", hints[1]!)).toBe("look [Fix logout](/sessions/n1/session-NEW) ")
})

test("pasted session IDs become tags; unknown IDs and other text stay", () => {
  const find = (id: string) => refs.find((row) => row.id === id)
  expect(tagSessionIds("see session-NEW and session-NOPE.", find)).toBe("see [Fix logout](/sessions/n1/session-NEW) and session-NOPE.")
  expect(tagSessionIds("session-NOPE", find)).toBeUndefined()
  expect(tagSessionIds("(session-18b2ae30)", find)).toBe("([Hex](/sessions/n1/session-18b2ae30))")
  expect(tagSessionIds("[x](/sessions/n1/session-NEW)", find)).toBeUndefined()
  expect(tagSessionIds("session-ASK", () => ({ ...refs[3]!, label: "[a] @Pip" }))).toBe("[a Pip](/sessions/n1/session-ASK)")
})

test("posted messages split into mentions, session tags and text", () => {
  expect(messageParts("@pip read [Fix login](/sessions/n1/session-OLD) now", [{ id: "p", name: "Pip" }])).toEqual([
    { text: "@pip", agent: "p" }, { text: " read " }, { text: "Fix login", node: "n1", session: "session-OLD" }, { text: " now" },
  ])
  // A gateway without Tailscale has a site: node ID.
  expect(messageParts("[Hex](/sessions/site:a1ce/session-18b2ae30)", [])).toEqual([{ text: "Hex", node: "site:a1ce", session: "session-18b2ae30" }])
  expect(messageParts("mail@pip.dev [x](https://evil/sessions/a/session-B)", [{ id: "p", name: "Pip" }])).toEqual([{ text: "mail@pip.dev [x](https://evil/sessions/a/session-B)" }])
})

test("a chat message that opens with @Agent routes to the thread that started the chat, else the agent's newest", () => {
  const agents = [{ id: "p", name: "Pip" }, { id: "h", name: "Honey" }]
  const thread = (id: string, members: string[], updated_at: string, builds: string[] = []) => ({ id, members, updated_at, builds: builds.map((session_id) => ({ session_id })) })
  const threads = [thread("old", ["p", "h"], "2026-01-01", ["chat"]), thread("new", ["p", "h"], "2026-02-01"), thread("solo", ["p"], "2026-03-01")]
  expect(crewRoute("@Honey check", agents, threads, "chat")).toEqual({ thread: "old", agent: "h", name: "Honey" })
  expect(crewRoute("  @honey check", agents, threads, "other")).toEqual({ thread: "new", agent: "h", name: "Honey" })
  expect(crewRoute("@Pip check", agents, threads, "other")?.thread).toBe("solo")
  expect(crewRoute("ask @Honey to check", agents, threads, "chat")).toBeUndefined()
  expect(crewRoute("@Honey check", agents, [], "chat")).toBeUndefined()
})
