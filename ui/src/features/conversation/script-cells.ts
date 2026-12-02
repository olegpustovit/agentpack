import { mcpCall, record } from "./mcp-call"
import type { CellResult, ThreadItem, ToolPayload } from "./model"

type ScriptTool = "execute" | "wait_cell"

export function scriptTool(tool: ToolPayload): ScriptTool | undefined {
  if (tool._cell) return
  const call = mcpCall(tool)
  const name = call ? (call.server === "agentpack" ? call.tool : undefined) : tool.title
  if (name === "execute") return "execute"
  if (name === "wait_cell") return "wait_cell"
}

export function scriptSource(tool: ToolPayload): string | undefined {
  const input = record(mcpCall(tool)?.args ?? tool.rawInput)
  return typeof input?.code === "string" ? input.code : undefined
}

function cellResult(value: unknown, depth = 0): CellResult | undefined {
  if (depth > 4 || value == null) return
  if (typeof value === "string" && value.trimStart().startsWith("{")) {
    try { return cellResult(JSON.parse(value), depth + 1) } catch { return }
  }
  if (Array.isArray(value)) return resultFromContent(value, depth + 1)
  const body = record(value)
  if (!body) return
  if (typeof body.cell_id === "string" && body.cell_id) {
    return {
      cell_id: body.cell_id,
      running: body.running === true,
      output: typeof body.output === "string" ? body.output : undefined,
      result: body.result,
      error: typeof body.error === "string" ? body.error : undefined,
      line: typeof body.line === "number" ? body.line : undefined,
      cut: typeof body.cut === "string" ? body.cut : undefined,
    }
  }
  return cellResult(body.structuredContent, depth + 1) ?? cellResult(body.result, depth + 1) ??
    resultFromContent(body.content, depth + 1)
}

function resultFromContent(content: unknown, depth = 0): CellResult | undefined {
  if (!Array.isArray(content)) return
  for (const block of content) {
    const found = cellResult(block?.content?.text ?? block?.text, depth)
    if (found) return found
  }
}

export function scriptResult(tool: ToolPayload): CellResult | undefined {
  return cellResult(tool.rawOutput) ?? resultFromContent(tool.content) ?? cellResult(tool.output)
}

export type ScriptEvent = { name: ScriptTool; result?: CellResult; pending: boolean; updateSeq: number }

// Keep the live guess per row, then prefer the cell's actual owner once ACP sends the result.
// Work on the snapshot so reassignment cannot mutate an earlier render or the tool update index.
export function groupScriptCells(items: ThreadItem[], events: ReadonlyMap<number, ScriptEvent>, guesses: ReadonlyMap<number, number[]>): ThreadItem[] {
  const owners = new Map<string, number>()
  const cards = new Map<number, NonNullable<ThreadItem["script"]>>()
  for (const [seq, event] of events) {
    if (event.name !== "execute") continue
    const { result } = event
    if (result) owners.set(result.cell_id, seq)
    if (result || event.pending) cards.set(seq, { rows: [], results: [] })
  }

  // Multiple wait requests can overlap. Output follows response order, with the final result last.
  const responses = [...events.values()].flatMap(({ result, updateSeq }) => result ? [{ result, updateSeq }] : [])
  responses.sort((a, b) => Number(b.result.running === true) - Number(a.result.running === true) || a.updateSeq - b.updateSeq)
  for (const { result } of responses) {
    const owner = owners.get(result.cell_id)
    if (owner !== undefined) cards.get(owner)!.results.push(result)
  }

  return items.filter((item) => {
    if (item.kind !== "tool" || item.seq === undefined) return true
    const tool = item.data as ToolPayload
    const cell = tool._cell
    if (cell) {
      const owner = owners.get(cell) ?? guesses.get(item.seq)?.findLast((seq) => !events.get(seq)?.result)
      if (owner === undefined) return true
      let card = cards.get(owner)
      if (!card) cards.set(owner, (card = { rows: [], results: [] }))
      card.rows.push(item)
      return false
    }
    const event = events.get(item.seq)
    const owner = event?.name === "wait_cell" && event.result ? owners.get(event.result.cell_id) : undefined
    if (owner === undefined) return true
    const attachments = tool.content?.filter((block) =>
      block.type === "content" && (block.content?.type === "image" || block.content?.type === "resource_link"))
    if (attachments?.length) (cards.get(owner)!.attachments ??= []).push(...attachments)
    return false
  }).map((item) => {
    const script = item.kind === "tool" && item.seq !== undefined ? cards.get(item.seq) : undefined
    return script ? { ...item, script } : item
  })
}
