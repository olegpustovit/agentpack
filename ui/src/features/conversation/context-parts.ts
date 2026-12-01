import type { ThreadItem, ToolPayload, UserMessagePayload } from "./model"

export type ContextPartKey = "system" | "rules" | "messages" | "tools"
export type ContextPart = { key: ContextPartKey; tokens: number }

// Same order as the bar and its legend; the colours are the kit's chart series (validated as adjacent pairs).
export const contextPartInfo: Record<ContextPartKey, { name: string; color: string; about: string }> = {
  system: { name: "System", color: "var(--series-1)", about: "The agent's own instructions and built-in tools." },
  rules: { name: "Rules & skills", color: "var(--series-2)", about: "AGENTS.md, rules, skills and MCP tools that agentpack adds." },
  messages: { name: "Messages", color: "var(--series-4)", about: "Your messages and the agent's replies since the last compaction." },
  tools: { name: "Tool results", color: "var(--series-3)", about: "Files read, command output and diffs." },
}

// About 4 characters a token, and a fixed cost per image: an estimate, labelled as one in the UI.
const tokensOf = (text: number) => Math.ceil(text / 4)
const IMAGE_TOKENS = 1500

// Splits the agent's reported total into parts. Messages and tool results are counted from the thread
// since the last compaction, agentpack's own part comes from the gateway, and the agent's system prompt
// and tools are the rest. When the estimates overshoot the total, they shrink to fit.
// shortcut: character counts, not a tokenizer; switch when an agent reports its own breakdown.
export function contextParts(items: ThreadItem[], used: number, rules = 0): ContextPart[] {
  const start = items.findLastIndex((item) => item.kind === "compaction") + 1
  let messages = 0
  let tools = 0
  for (const item of items.slice(start)) {
    if (item.kind === "user_message_chunk" || item.kind === "agent_message_chunk" || item.kind === "agent_thought_chunk") {
      const data = item.data as UserMessagePayload
      messages += tokensOf(data.text?.text?.length ?? 0) + IMAGE_TOKENS * ((data.images?.length ?? 0) + (data.image ? 1 : 0))
    } else if (item.kind === "tool") {
      const data = item.data as ToolPayload
      tools += tokensOf(JSON.stringify([data.rawInput, data.rawOutput, data.content, data.output]).length)
    }
  }
  const room = Math.max(0, used - rules)
  const scale = messages + tools > room ? room / (messages + tools) : 1
  messages = Math.round(messages * scale)
  tools = Math.round(tools * scale)
  return [
    { key: "system", tokens: Math.max(0, used - rules - messages - tools) },
    { key: "rules", tokens: Math.min(rules, used) },
    { key: "messages", tokens: messages },
    { key: "tools", tokens: tools },
  ]
}
