import { plural } from "@/lib/format"
import { listDiffChanges } from "./diff-summary"
import { mcpCall, record } from "./mcp-call"
import type { ThreadItem, ToolPayload } from "./model"
import { scriptTool } from "./script-cells"
import { rawOutputText } from "./tool-title"

// Shell output: the fixture's `output`, the adapter's rawOutput (string or Codex object), or text content without the console fence.
export function toolOutput(tool: ToolPayload): string {
  if (tool.output) return tool.output.trim()
  const raw = rawOutputText(tool.rawOutput)
  if (raw) return raw
  const text = (tool.content ?? []).flatMap((block) => block.type === "content" && block.content?.type === "text" && block.content.text ? [block.content.text] : []).join("\n")
  return text.replace(/^```[a-z]*\n?/, "").replace(/\n?```\s*$/, "").trim()
}

// The file a tool read or wrote, which names the output's language.
export function toolPath(input: unknown): string | undefined {
  const fields = input && typeof input === "object" ? (input as Record<string, unknown>) : {}
  const path = fields.file_path ?? fields.path ?? fields.notebook_path
  return typeof path === "string" ? path : undefined
}

// `/nix/…/bash -lc "cmd"` reads as `cmd`, only when the whole string is one shell -c command.
export function unwrapShell(command: string): string {
  const dbl = command.match(/^\S*\b(?:ba|z)?sh -l?c "((?:\\.|[^"\\])*)"$/)
  if (dbl) return dbl[1]!
  const single = command.match(/^\S*\b(?:ba|z)?sh -l?c '([^']*)'$/)
  return single ? single[1]! : command
}

export function scriptCalls(rows: ThreadItem[]) {
  return rows.filter((row) => scriptTool(row.data as ToolPayload) !== "wait_cell")
}

// Codex sends only bold step headlines ("**Checking logs**"); Claude sends a sentence or two.
export function thoughtSteps(text: string): string[] {
  const lines = text.split("\n").map((line) => line.trim()).filter(Boolean)
  if (lines.length && lines.every((line) => /^\*\*(?:(?!\*\*).)+\*\*$/.test(line))) return lines.map((line) => line.slice(2, -2))
  return []
}

const listMarker = /^\s*(?:\d+[.)]|[-*+])\s+/

// A thought's one-line gist: its latest headline, or its first sentence.
export function thoughtGist(text: string): string {
  const steps = thoughtSteps(text)
  if (steps.length) return steps.at(-1)!
  const block: string[] = []
  for (const raw of text.split("\n")) {
    const line = raw.replace(/^\s*(?:>+\s*|#+\s*)/, "").trim()
    if (!line) {
      if (block.length) break
      continue
    }
    if (block.length && listMarker.test(line)) break
    block.push(block.length === 0 ? line.replace(listMarker, "") : line)
  }
  const plain = block.join(" ").replace(/[*_`]/g, "").replace(/\s+/g, " ").trim()
  return plain.match(/^.*?[.!?](?=\s|$)/)?.[0] ?? plain
}

const exploring = new Set(["read", "search", "list"])
// Shell commands that only look. Conservative: anything not recognised keeps its own row.
const looks = /^(?:rg|grep|cat|ls|head|tail|wc|tree|stat|file|pwd|printenv|which|uname|cd|command -v|go (?:version|doc|list)|git (?:log|show|status|diff|grep|blame)|git branch(?: -(?:-list|-show-current|[arv]+))*$|sed -n R|find(?!.*\s-(?:delete|exec|ok|fprint|fls)))(?:\s|$)/

// Reads, searches and listings, including shell commands that only look: no substitution,
// redirect, background job or mutating flag anywhere.
export function explores(tool: ToolPayload): boolean {
  if (tool.status === "failed" || mcpCall(tool)) return false
  if (exploring.has(tool.kind ?? "")) return true
  if (tool.kind !== "execute" && tool.kind !== "terminal") return false
  const command = unwrapShell(tool.command ?? (tool.rawInput as { command?: string } | undefined)?.command ?? "").trim()
  if (!command || /[\r\n`]|\$\(/.test(command)) return false
  // Only `sed -n '<range>p'` prints; quoted text is inert once substitution is ruled out.
  const bare = command
    .replace(/sed -n '\d+(?:,(?:\d+|\$))?p'/g, "sed -n R")
    .replace(/'[^']*'|"(?:\\.|[^"\\])*"/g, "Q")
    .replace(/\s\d?>\s?\/dev\/null|\s2>&1/g, "")
  if (/[<>\\]|(?:^|[^&])&(?!&)/.test(bare)) return false
  return bare.split(/;|&&|\|\|?/).every((part) => looks.test(part.trim()))
}

// "9 commands · 4 reads · 2 files changed": what the run did, by verb (each tool bucketed once).
export function activityCounts(tools: ThreadItem[]): string[] {
  let commands = 0
  let reads = 0
  let searches = 0
  let other = 0
  const changedFiles = new Set<string>()
  const servers = new Map<string, number>()
  for (const item of tools.flatMap((tool) => tool.script ? scriptCalls(tool.script.rows) : [tool])) {
    const tool = item.data as ToolPayload
    const call = mcpCall(tool)
    const op = record(tool.rawInput)?.op
    if (call) {
      servers.set(call.server, (servers.get(call.server) ?? 0) + 1)
      continue
    }
    if (op === "write" || op === "edit") {
      const path = toolPath(tool.rawInput)
      if (path) changedFiles.add(path)
      else other++
    } else if (tool.kind === "execute" || tool.kind === "terminal" || typeof record(tool.rawInput)?.command === "string") {
      commands++
    } else if (tool.kind === "read" || op === "read") {
      reads++
    } else if (tool.kind === "search" || tool.kind === "list") {
      searches++
    } else if (tool.kind === "edit") {
      const changes = listDiffChanges([item])
      if (changes.length) for (const change of changes) changedFiles.add(change.path)
      else other++
    } else {
      other++
    }
  }
  const parts = [
    ...(commands ? [`ran ${commands}`] : []),
    ...(reads ? [`read ${reads}`] : []),
    ...(searches ? [`searched ${searches}`] : []),
    ...(changedFiles.size ? [`edited ${plural(changedFiles.size, "file")}`] : []),
    ...[...servers].map(([server, n]) => `${n} ${server} ${n === 1 ? "call" : "calls"}`),
    ...(other > 0 ? [plural(other, "tool")] : []),
  ]
  return parts.map((part, index) => index ? part : part.charAt(0).toUpperCase() + part.slice(1))
}
