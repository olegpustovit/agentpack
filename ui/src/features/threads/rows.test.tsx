import { renderToStaticMarkup } from "react-dom/server"
import { expect, test, vi } from "vitest"
import { SaveRow } from "./rows"

const memory = (id: string, proposed: boolean) => ({ id, live: id, text: "tea, not coffee", scope: "You", source: "you said", proposed })

vi.mock("@/features/crew/queries", () => ({ useMemoryAction: () => ({ mutate: () => {} }) }))
vi.mock("./memory", () => ({ act: "", Fact: () => null, useThreadMemories: () => [memory("a", false), memory("p", true)] }))

test("the three memory item shapes", () => {
  const text = (id: string, action: string) =>
    renderToStaticMarkup(<SaveRow id={id} who="Pip" action={action} />).replace(/<!-- -->/g, "").replace(/<[^>]+>/g, "|").split("|").filter(Boolean)
  expect(text("a", "saved")).toEqual(["Pip will remember: tea, not coffee", "Undo"])
  expect(text("p", "proposed")).toEqual(["Pip wants to remember: tea, not coffee", "Approve", "Dismiss"])
  expect(renderToStaticMarkup(<SaveRow id="" who="Pip" action="skill_saved" skill="deploy" />).replace(/<[^>]+>/g, "")).toBe("Pip learned skill deploy")
  expect(text("a", "forget_requested")).toEqual(["Pip wants to forget: tea, not coffee", "Forget", "Keep"])
})
