import type { ToolPayload } from "./model"

export type McpCall = {
  server: string
  tool: string
  args?: unknown
  /** Fallback detail when the call has no structured target (OMP title, Antigravity toolSummary). */
  fallback?: string
}

const MCP_NAME = /^[\w.-]+$/

export function record(value: unknown): Record<string, unknown> | undefined {
  return value && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : undefined
}

function makeCall(server: string, tool: string, args: unknown, fallback?: string): McpCall {
  return {
    server,
    tool,
    ...(args !== undefined ? { args } : {}),
    ...(fallback ? { fallback } : {}),
  }
}

function parseMcpUnderscore(name: string): { server: string; tool: string } | undefined {
  const dbl = name.match(/^mcp__([\w.-]+?)__([\w.-]+)$/)
  if (dbl) return { server: dbl[1]!, tool: dbl[2]! }
  const single = name.match(/^mcp__([A-Za-z0-9.-]+)_([\w.-]+)$/)
  if (single) return { server: single[1]!, tool: single[2]! }
  return undefined
}

// Parse MCP tool calls across harnesses:
// - Claude: `_meta.jetbrains.air.mcp`, else `_meta.claudeCode.toolName` or title `mcp__<server>__<tool>`
// - OMP: `rawInput = { path: "xd://mcp__<server>_<tool>", content: "<JSON>" }` or title `mcp__<server>_<tool>`
// - Codex: `rawInput = { server, tool, arguments }` and/or title `mcp.<server>.<tool>`
// - Antigravity: title `Run mcp_<server>_<tool>`, args = rawInput minus `toolSummary`;
//   or `rawInput = { ServerName, ToolName, Arguments }`
// - Cursor: `rawInput = { providerIdentifier, toolName, args }`
// - Grok: `rawInput = { tool_name: "<server>__<tool>", tool_input }` through its use_tool
// - OpenCode: title `agentpack_<tool>`, args = rawInput (its MCP titles are `<server>_<tool>`,
//   ambiguous with its own tools, so only agentpack's are recognized)
export function mcpCall(tool: ToolPayload): McpCall | undefined {
  const meta = tool._meta
  const input = record(tool.rawInput)
  const title = tool.title?.trim() ?? ""

  const air = meta?.jetbrains?.air?.mcp
  if (typeof air?.server === "string" && typeof air?.tool === "string" && MCP_NAME.test(air.server) && MCP_NAME.test(air.tool)) {
    return makeCall(air.server, air.tool, tool.rawInput)
  }

  const claudeName = typeof meta?.claudeCode?.toolName === "string" ? meta.claudeCode.toolName.trim() : ""
  if (claudeName) {
    const parsed = parseMcpUnderscore(claudeName)
    if (parsed) return makeCall(parsed.server, parsed.tool, tool.rawInput)
  }

  if (typeof input?.path === "string" && input.path.startsWith("xd://")) {
    const parsed = parseMcpUnderscore(input.path.slice("xd://".length))
    if (parsed) {
      let args: unknown
      if (typeof input.content === "string") {
        try { args = JSON.parse(input.content) } catch { args = undefined }
      }
      return makeCall(parsed.server, parsed.tool, args, title || undefined)
    }
  }

  if (
    typeof input?.server === "string" &&
    typeof input?.tool === "string" &&
    MCP_NAME.test(input.server) &&
    MCP_NAME.test(input.tool) &&
    ("arguments" in input || title.startsWith("mcp."))
  ) {
    return makeCall(input.server, input.tool, input.arguments)
  }
  const codex = title.match(/^mcp\.([\w-]+)\.([\w.-]+)$/)
  if (codex) {
    return makeCall(codex[1]!, codex[2]!, input && "arguments" in input ? input.arguments : tool.rawInput)
  }

  if (typeof input?.ServerName === "string" && typeof input?.ToolName === "string" && MCP_NAME.test(input.ServerName) && MCP_NAME.test(input.ToolName)) {
    return makeCall(input.ServerName, input.ToolName, input.Arguments)
  }
  if (typeof input?.providerIdentifier === "string" && typeof input?.toolName === "string" && MCP_NAME.test(input.providerIdentifier) && MCP_NAME.test(input.toolName)) {
    return makeCall(input.providerIdentifier, input.toolName, input.args)
  }
  const grok = typeof input?.tool_name === "string" ? input.tool_name.match(/^([\w.-]+?)__([\w.-]+)$/) : null
  if (grok) return makeCall(grok[1]!, grok[2]!, input?.tool_input)
  const opencode = title.match(/^agentpack_([\w.-]+)$/)
  if (opencode) return makeCall("agentpack", opencode[1]!, tool.rawInput)

  const fromTitle = parseMcpUnderscore(title)
  if (fromTitle) return makeCall(fromTitle.server, fromTitle.tool, tool.rawInput)

  const agy = title.match(/^Run mcp_([A-Za-z0-9.-]+)_([\w.-]+)$/)
  if (agy) {
    const { toolSummary, ...args } = input ?? {}
    const fallback = typeof toolSummary === "string" && toolSummary.trim() ? toolSummary.trim() : undefined
    return makeCall(agy[1]!, agy[2]!, input ? args : tool.rawInput, fallback)
  }

  return undefined
}
