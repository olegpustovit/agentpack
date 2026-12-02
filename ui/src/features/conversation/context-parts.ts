import type { CompactionPayload, ThreadItem, ToolPayload, UserMessagePayload } from "./model"

type ContextPartKey = "messages" | "tools" | "unattributed"
type ContextPart = { key: ContextPartKey; tokens: number }

// Same order as the bar and its legend; the colours are the kit's chart series (validated as adjacent pairs).
export const contextPartInfo: Record<ContextPartKey, { name: string; color: string }> = {
  messages: { name: "Messages", color: "var(--series-4)" },
  tools: { name: "Tool activity", color: "var(--series-3)" },
  unattributed: { name: "Unattributed", color: "var(--series-6)" },
}

// About 4 characters a token, and a fixed cost per image: an estimate, labelled as one in the UI.
const tokensOf = (text: number) => Math.ceil(text / 4)
const IMAGE_TOKENS = 1500

// The text a tool put in context: its string fields, each counted once. Diff blocks only render the edit the
// input already holds, and a string inside a longer one (Codex echoes the command into "Action: exec …") is
// the same text twice. Counting characters, not JSON, keeps escaping from inflating the total.
function toolChars(tool: ToolPayload): number {
  const texts: string[] = []
  const walk = (value: unknown) => {
    if (typeof value === "string") texts.push(value)
    else if (Array.isArray(value)) value.forEach(walk)
    else if (value && typeof value === "object") Object.values(value).forEach(walk)
  }
  walk([tool.rawInput, tool.rawOutput, tool.content?.filter((block) => block?.type !== "diff"), tool.output])
  const kept: string[] = []
  for (const text of texts.sort((a, b) => b.length - a.length)) if (!kept.some((longer) => longer.includes(text))) kept.push(text)
  return kept.reduce((sum, text) => sum + text.length, 0)
}

// Estimate the contribution of the loaded thread since the last completed compaction.
// The agent reports total usage, so the remainder has no known attribution.
// shortcut: character counts approximate tokens, switch when agents report a breakdown.
export function contextParts(items: ThreadItem[], used: number, hasOlder = false) {
  // A failed or running compaction left the context as it was.
  const start = items.findLastIndex((item) => item.kind === "compaction" && (item.data as CompactionPayload).status === "completed") + 1
  let messages = 0
  let tools = 0
  for (const item of items.slice(start)) {
    if (item.kind === "user_message_chunk" || item.kind === "agent_message_chunk" || item.kind === "agent_thought_chunk") {
      const data = item.data as UserMessagePayload
      messages += tokensOf(data.text?.text?.length ?? 0) + IMAGE_TOKENS * ((data.images?.length ?? 0) + (data.image ? 1 : 0))
    } else if (item.kind === "tool") {
      const data = item.data as ToolPayload
      tools += tokensOf(toolChars(data))
    }
  }
  const scale = messages + tools > used ? used / (messages + tools) : 1
  messages = Math.round(messages * scale)
  tools = Math.min(used - messages, Math.round(tools * scale))
  const parts: ContextPart[] = [
    { key: "messages", tokens: messages },
    { key: "tools", tokens: tools },
    { key: "unattributed", tokens: used - messages - tools },
  ]
  return { parts, partial: hasOlder && start === 0 }
}
