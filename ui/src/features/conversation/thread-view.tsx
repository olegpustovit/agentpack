import { isPreviewImage } from "./composer-attach"
import { lazy, Suspense, useEffect, useLayoutEffect, useRef, useState, type ReactNode, type RefObject } from "react"
// virtual-core is pinned exactly: React Compiler refuses @tanstack/react-virtual, so this drives its private _didMount/_willUpdate (virtualizer.test.ts).
import { elementScroll, observeElementOffset, observeElementRect, Virtualizer, type VirtualItem } from "@tanstack/virtual-core"
import { contextActions, copyAction } from "@/components/kit/context-actions"
import { Button } from "@/components/ui/button"
import { Working } from "@/components/kit/feedback"
import { useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { LOCAL } from "@/lib/api"
import { identityQuery } from "@/features/machines/queries"
import { messageParts } from "@/features/threads/context"
import { useCopied } from "@/lib/hud"
import { SignInCard } from "@/features/agents/sign-in"
import { cn } from "@/lib/utils"
import type { GoalState } from "@/lib/api-types"
import { clock, goalStateWords } from "@/lib/goal"
import { useNow } from "@/lib/use-now"
import { promptSender, promptText, type CellResult, type CompactionPayload, type NoticePayload, type PromptFrom, type RetryStatus, type Subagent, type TextChunkPayload, type ThreadItem, type ThreadState, type RichBlockPayload, type ToolDiffBlock, type ToolPayload, type UserAttachmentPayload, type UserMessagePayload } from "./model"
import { compactCount, SubagentCard, subagentRunning } from "./subagent-card"
import { AgentMessageBody } from "./agent-message"
import { JsonTables, jsonSections, ToolOutput } from "./tool-output"
import { scriptSource, scriptTool } from "./script-cells"
import { chunkAttachments, isOpenRequest } from "./reducer"
import { ElicitationCard, PermissionCard } from "./request-cards"
import { QuickLook } from "./quick-look"
import { HtmlFrame } from "./html-frame"
import { listDiffChanges } from "./diff-summary"
import { failureReason, McpTitle, rawOutputText } from "./tool-title"
import { mcpCall, record } from "./mcp-call"
import { failedLine, type AppInstance } from "@/features/sessions/project-apps"

// The diff library loads with the first opened diff, not with the chat.
const ToolDiffBody = lazy(() => import("./tool-diff").then((module) => ({ default: module.ToolDiffBody })))

function chunkText(data: unknown): string {
  return (data as TextChunkPayload).text?.text ?? ""
}

export function userImageSrc(machine: string, sessionId: string, blob?: string, view?: "html") {
  if (!blob) return ""
  const sha = blob.replace(/^sha256:/i, "")
  const url = new URL(`/api/sessions/${encodeURIComponent(sessionId)}/blobs/${sha}`, location.origin)
  if (machine && machine !== LOCAL) url.searchParams.set("node", machine)
  if (view) url.searchParams.set("view", view)
  return url.pathname + url.search
}

function UserMessageBody({
  data,
  machine,
  sessionId,
  onQuote,
  onFork,
  onOpenChat,
  mentions,
}: {
  data: unknown
  machine: string
  sessionId: string
  onQuote?: (text: string) => void
  onFork?: () => void
  onOpenChat?: (from: PromptFrom) => void
  mentions?: Mention[]
}) {
  const body = data as UserMessagePayload
  const text = promptText(body)
  const sender = body.from && (
    <div className="flex items-center gap-(--s2)">
      <p aria-hidden className="text-(length:--fs-xs) font-medium text-(--fg3)">{promptSender(body.from)}</p>
      {onOpenChat && (
        <Button type="button" variant="ghost" size="sm" className="h-auto px-(--s1) py-0 text-(length:--fs-xs)" aria-label={`Open ${body.from.name || "the other chat"}`} onClick={() => onOpenChat(body.from!)}>
          Open chat
        </Button>
      )}
    </div>
  )
  // Another agent's answer or question reads as agent output: a card with its markdown rendered.
  if (body.from?.kind === "reply") {
    return (
      <div data-slot="reply-card" className="flex w-full flex-col gap-2 border-l-[3px] border-(--text2) pl-4">
        {sender}
        <MessageContextMenu text={text} onQuote={onQuote} onFork={onFork}>
          <div className="min-w-0"><AgentMessageBody text={text} /></div>
        </MessageContextMenu>
      </div>
    )
  }
  return (
    <div className={cn("flex w-full flex-col items-start gap-2 border-l-[3px] pl-4", body.from ? "border-(--text2)" : "border-(--text)")}>
      {sender}
      <Attachments slot="user-attachments" items={chunkAttachments(body)} machine={machine} sessionId={sessionId} />
      {text ? (
        <MessageContextMenu text={text} onQuote={onQuote} onFork={onFork}>
          <p data-slot="user-bubble" className="w-full text-(length:--t-body) leading-[1.55] font-semibold whitespace-pre-wrap [overflow-wrap:anywhere]">
            <MessageText text={text} mentions={mentions} />
          </p>
        </MessageContextMenu>
      ) : null}
    </div>
  )
}

type Mention = { id: string; name: string }

// @member mentions and session tags as links; the session page applies its own access checks.
function MessageText({ text, mentions = [] }: { text: string; mentions?: Mention[] }) {
  const parts = messageParts(text, mentions)
  return parts.length === 1 && !parts[0]!.agent && !parts[0]!.session ? text : <TaggedText parts={parts} />
}

function TaggedText({ parts }: { parts: ReturnType<typeof messageParts> }) {
  const identity = useQuery(identityQuery).data
  return parts.map((part, index) => part.session ? (
    <Link key={index} to="/sessions/$machine/$sessionId" className="underline decoration-1 underline-offset-4 hover:bg-(--press)"
      params={{ machine: part.node === identity?.node.id ? LOCAL : part.node!, sessionId: part.session }}>{part.text}</Link>
  ) : part.agent ? (
    <Link key={index} to="/agents/crew/$id" params={{ id: part.agent }} className="font-[750] hover:bg-(--press)">{part.text}</Link>
  ) : part.text)
}

function safeLink(uri?: string): string | undefined {
  try {
    return uri && ["http:", "https:"].includes(new URL(uri).protocol) ? uri : undefined
  } catch {
    return undefined
  }
}

function PendingImage({ file }: { file: File }) {
  const [preview, setPreview] = useState("")
  useEffect(() => {
    const url = URL.createObjectURL(file)
    setPreview(url)
    return () => URL.revokeObjectURL(url)
  }, [file])
  return <img src={preview || undefined} alt={file.name} className="max-h-80 max-w-full object-contain" />
}

/** Images (from the session's blob store, previewed in QuickLook) and links that a person or agent attached. */
function Attachments({ slot, items, machine, sessionId }: { slot: string; items: UserAttachmentPayload[]; machine: string; sessionId: string }) {
  const [quickLook, setQuickLook] = useState<number | null>(null)
  if (items.length === 0) return null
  const open = quickLook === null ? undefined : items[quickLook]
  return (
    <div data-slot={slot} className="flex max-w-full flex-wrap items-start gap-(--s3)">
      {items.map((item, index) => {
        if (item.pendingFile instanceof File && isPreviewImage(item.pendingFile.type)) {
          return <PendingImage key={index} file={item.pendingFile} />
        }
        const src = item.src ?? userImageSrc(machine, sessionId, item.blob)
        const label = item.name || `image ${index + 1}`
        if (src && item.kind !== "file") {
          return (
            <button key={`${item.blob}-${index}`} type="button" aria-label={`Preview ${label}`} data-context-label="Preview" className="p-0" onClick={() => setQuickLook(index)}>
              <img src={src} alt={item.name ?? ""} width={item.width} height={item.height} className="max-h-80 max-w-full  object-contain" />
            </button>
          )
        }
        const href = item.kind === "file" ? src : safeLink(item.uri)
        const name = item.name || item.uri
        if (!name) return null
        const chip = "inline-flex min-h-(--ctl) max-w-full items-center gap-2 bg-(--surface) px-3 text-(length:--fs-sm) text-(--fg)"
        return href ? (
          <a key={`${item.blob ?? item.uri}-${index}`} data-slot="attachment-link" href={href} download={item.kind === "file" ? label : undefined} target={item.kind === "file" ? undefined : "_blank"} rel="noopener noreferrer" className={cn(chip, "hover:bg-(--hover)")}>
            <span className="truncate">{name}</span>
          </a>
        ) : (
          <span key={`${item.uri}-${index}`} data-slot="attachment-link" title={item.uri} className={chip}>
            <span className="truncate">{name}</span>
          </span>
        )
      })}
      {open?.blob && <QuickLook src={open.src ?? userImageSrc(machine, sessionId, open.blob)} label={open.name || "Attached image"} onClose={() => setQuickLook(null)} />}
    </div>
  )
}

/** A card an agent showed with the show tool. */
function RichCard({ data, machine, sessionId }: { data: unknown; machine: string; sessionId: string }) {
  const card = data as RichBlockPayload
  const columns = card.table?.columns ?? []
  const html = card.html && /^sha256:[a-f0-9]{64}$/.test(card.html.blob) ? card.html : null
  return (
    <div data-slot="rich-card" className="flex w-full flex-col overflow-hidden bg-(--surface)">
      {html ? <HtmlFrame src={userImageSrc(machine, sessionId, html.blob, "html")} title={html.title} heightHint={html.height}>
        <p className="min-w-0 break-words text-(length:--fs-sm) font-semibold text-(--fg)">{card.title}</p>
      </HtmlFrame> : <p className="border-b-[0.5px] border-(--sep-soft) px-(--s4) py-(--s3) text-(length:--fs-sm) font-semibold text-(--fg)">{card.title}</p>}
      {card.markdown && <div className="px-(--s4) py-(--s3)"><AgentMessageBody text={card.markdown} /></div>}
      {columns.length > 0 && (
        <div className="overflow-x-auto">
          <table className="w-full border-collapse text-(length:--fs-sm)">
            <thead>
              <tr>{columns.map((column, index) => <th key={index} scope="col" className="border-b-[0.5px] border-(--sep-soft) px-(--s4) py-(--s2) text-left font-medium text-(--fg2)">{column}</th>)}</tr>
            </thead>
            <tbody>
              {(card.table?.rows ?? []).map((row, rowIndex) => (
                <tr key={rowIndex}>{columns.map((_, index) => <td key={index} className="border-b-[0.5px] border-(--sep-soft) px-(--s4) py-(--s2) tabular-nums text-(--fg)">{row[index] ?? ""}</td>)}</tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      {card.image && <div className="p-(--s4)"><Attachments slot="rich-card-image" items={[card.image]} machine={machine} sessionId={sessionId} /></div>}
    </div>
  )
}

// Agent errors arrive as JSON-RPC error objects; show their words, not the JSON.
export function noticeText(description: string): string {
  // agy refuses a steer while it waits for an answer; its own words name a session ID and a protocol method.
  if (description.includes("waiting for a permission or question answer")) return "This message wasn't delivered because the agent was waiting for your answer. Send it again."
  try {
    const error = JSON.parse(description) as { message?: unknown; data?: { error?: unknown; details?: unknown } }
    const detail = error.data?.details ?? error.data?.error
    if (typeof error.message === "string") return typeof detail === "string" && detail !== error.message ? `${error.message}: ${detail}` : error.message
  } catch {
    // Plain text.
  }
  return description
}

export function quoteMessage(text: string): string {
  return text.split("\n").map((line) => line ? `> ${line}` : ">").join("\n")
}

export function latestUserPrompt(items: ThreadItem[]): UserMessagePayload | undefined {
  for (let index = items.length - 1; index >= 0; index--) {
    const item = items[index]!
    if (item.kind === "user_message_chunk") return item.data as UserMessagePayload
  }
  return undefined
}

function statusGlyph(status: string) {
  if (status === "failed") return <span className="shrink-0 font-semibold text-(--danger)">failed</span>
  if (status === "in_progress") return <span className="shrink-0">running</span>
  return null
}

// One-line form of a tool's input: a string as is, an object as `key: value` pairs.
function shortInput(input: unknown): string {
  if (input === undefined || input === null) return ""
  if (typeof input !== "object") return String(input)
  return Object.entries(input).map(([key, value]) => `${key}: ${typeof value === "string" ? value : JSON.stringify(value)}`).join(", ").replace(/\s+/g, " ")
}

// Shell output: the fixture's `output`, the adapter's rawOutput (string or Codex object), or text content without the console fence.
export function toolOutput(tool: ToolPayload): string {
  if (tool.output) return tool.output.trim()
  const raw = rawOutputText(tool.rawOutput)
  if (raw) return raw
  const text = (tool.content ?? []).flatMap((block) => block.type === "content" && block.content?.type === "text" && block.content.text ? [block.content.text] : []).join("\n")
  return text.replace(/^```[a-z]*\n?/, "").replace(/\n?```\s*$/, "").trim()
}


// The file a tool read or wrote, which names the output's language.
function toolPath(input: unknown): string | undefined {
  const fields = input && typeof input === "object" ? (input as Record<string, unknown>) : {}
  const path = fields.file_path ?? fields.path ?? fields.notebook_path
  return typeof path === "string" ? path : undefined
}

// A <details> whose body mounts only while open: closed tool rows cost nothing to render.
function useOpen(initial: boolean) {
  const [open, setOpen] = useState(initial)
  return { open, onToggle: (event: { currentTarget: HTMLDetailsElement }) => setOpen(event.currentTarget.open) }
}

// Images and links a tool returned, e.g. a browser screenshot from an MCP server.
function toolAttachments(tool: ToolPayload, extra?: ToolDiffBlock[]): UserAttachmentPayload[] {
  return [...tool.content ?? [], ...extra ?? []].flatMap((block): UserAttachmentPayload[] => {
    const content = block.type === "content" ? block.content : undefined
    if (content?.type === "image" && content.blob) return [{ blob: content.blob, mime: content.mimeType, name: tool.title }]
    if (content?.type === "resource_link" && content.uri) return [{ uri: content.uri, name: content.name }]
    return []
  })
}

function startOutcome(output: string): AppInstance | undefined {
  try {
    return record(JSON.parse(output)) as AppInstance | undefined
  } catch {
    return undefined
  }
}

// An update whose call lies before the loaded window has no title or kind: name it from what it carries.
function toolTitle(tool: ToolPayload, none = "Tool"): string {
  const input = tool.rawInput as { command?: unknown; description?: unknown } | undefined
  const meta = tool._meta?.claudeCode?.toolName
  const text = (value: unknown) => (typeof value === "string" && value.trim() ? value : undefined)
  return text(tool.title) ?? text(meta) ?? text(input?.command) ?? text(input?.description) ?? tool.kind ?? none
}

// `/nix/…/bash -lc "cmd"` reads as `cmd`, only when the whole string is one shell -c command.
export function unwrapShell(command: string): string {
  const dbl = command.match(/^\S*\b(?:ba|z)?sh -l?c "((?:\\.|[^"\\])*)"$/)
  if (dbl) return dbl[1]!
  const single = command.match(/^\S*\b(?:ba|z)?sh -l?c '([^']*)'$/)
  return single ? single[1]! : command
}

function scriptCall(tool: ToolPayload): { verb: string; noun: string; target: string; title?: string } {
  const mcp = mcpCall(tool)
  if (mcp) return { verb: "Called", noun: "tool", target: `${mcp.server}.${mcp.tool}` }
  const input = record(tool.rawInput)
  const op = input?.op ?? tool.kind
  const title = toolTitle(tool)
  const path = toolPath(input)
  if (op === "read") return { verb: "Read", noun: "file", target: path ?? title, title: path ? undefined : title }
  if (op === "write") return { verb: "Wrote", noun: "file", target: path ?? title, title: path ? undefined : title }
  if (op === "edit") return { verb: "Edited", noun: "file", target: path ?? title, title: path ? undefined : title }
  const command = tool.command ?? (typeof input?.command === "string" ? input.command : undefined)
  if (command || op === "execute" || op === "terminal") {
    return { verb: "Ran", noun: "command", target: unwrapShell(command || title) }
  }
  return { verb: "Called", noun: "tool", target: title, title }
}

function scriptRunning(tool: ToolPayload, result?: CellResult) {
  return !result?.error && (result?.running === true || tool.status === "in_progress")
}

function scriptCalls(rows: ThreadItem[]) {
  return rows.filter((row) => scriptTool(row.data as ToolPayload) !== "wait_cell")
}

function runningScriptCall(rows: ThreadItem[]) {
  return rows.findLast((row) => (row.data as ToolPayload).status === "in_progress")
}

function runningCallLabel(row?: ThreadItem) {
  return `Running ${row ? scriptCall(row.data as ToolPayload).target : "script"}`
}

function scriptSummary(rows: ThreadItem[], running: boolean, error?: string) {
  if (error) return `Script failed: ${error}`
  const current = running ? runningScriptCall(rows) : undefined
  if (running && !current) return runningCallLabel()
  if (rows.length === 0) return "Ran script"
  if (rows.length <= 3) return rows.map((row) => {
    if (row === current) return runningCallLabel(row)
    const { verb, target, title } = scriptCall(row.data as ToolPayload)
    return title ?? `${verb} ${target}`
  }).join(", ")
  const counts = new Map<string, { noun: string; count: number }>()
  for (const row of rows) {
    if (row === current) continue
    const { verb, noun } = scriptCall(row.data as ToolPayload)
    counts.set(verb, { noun, count: (counts.get(verb)?.count ?? 0) + 1 })
  }
  const labels = [...counts].map(([verb, { noun, count }]) => `${verb} ${plural(count, noun)}`)
  if (current) labels.push(runningCallLabel(current))
  return labels.join(", ")
}

const toolSummaryClass = "flex min-h-(--ctl) cursor-pointer list-none items-center gap-3 marker:content-none hover:bg-(--press) [&::-webkit-details-marker]:hidden"

// Inside a group, the group shows the images instead, so they stay visible while it is closed.
function ToolRow({ item, fresh, machine, sessionId }: { item: ThreadItem; fresh?: boolean; machine?: string; sessionId?: string }) {
  const tool = item.data as ToolPayload
  const script = item.script
  const calls = script ? scriptCalls(script.rows) : []
  const lastResult = script?.results.at(-1)
  const running = Boolean(script && scriptRunning(tool, lastResult))
  const mcp = script ? undefined : mcpCall(tool)
  const shell = !script && !mcp && (tool.kind === "execute" || tool.kind === "terminal")
  const command = shell ? (tool.command ?? (tool.rawInput as { command?: string } | undefined)?.command) : undefined
  const title = command ? unwrapShell(command) : toolTitle(tool)
  const status = tool.status ?? "pending"
  const hasDiff = (tool.content ?? []).some((block) => block.type === "diff" && (block.oldText || block.newText))
  const output = script ? "" : toolOutput(tool)
  // start_app returns its outcome: a running app opens from its row, a failed one says what the project page says.
  const startApp = mcp?.server === "agentpack" && mcp.tool === "start_app"
  const started = startApp && status === "completed" ? startOutcome(output) : undefined
  const appURL = started?.state === "running" ? started.url : undefined
  const reason = mcp && status === "failed" ? failureReason(output, tool.rawOutput)
    : started?.state === "failed" ? failedLine(started) : ""
  const terminalBody = shell ? output || (tool.kind === "terminal" ? command ?? "" : "") : ""
  const took = !script && item.ts !== undefined && item.endTs !== undefined && item.endTs - item.ts >= 1000 ? formatDuration(item.endTs - item.ts) : ""
  const { open, onToggle } = useOpen(Boolean(!script && fresh && (hasDiff || terminalBody)))
  const input = open && !script && !hasDiff && !terminalBody ? shortInput(mcp ? mcp.args : tool.rawInput) : ""
  const tables = open && mcp && output ? jsonSections(output) : undefined
  const source = open && script ? scriptSource(tool) : undefined
  const showScriptOutput = open && script && calls.length === 0
  const scriptOutput = showScriptOutput && (lastResult
    ? script.results.map(({ output, cut }) => (output ?? "") + (cut ?? "")).join("")
    : toolOutput(tool))
  const scriptResult = showScriptOutput && lastResult && (lastResult.error
    ? (lastResult.line ? `Line ${lastResult.line}: ${lastResult.error}` : lastResult.error)
    : JSON.stringify(lastResult.result, null, 2))
  const toolDetails = useRef<HTMLDetailsElement>(null)
  const toggleTool = () => toolDetails.current?.querySelector("summary")?.click()
  const scriptLabel = script ? scriptSummary(calls, running, lastResult?.error) : undefined
  const row = (
    <details
      open={open}
      onToggle={onToggle}
      data-slot={script ? "script-card" : hasDiff ? "tool-diff-block" : terminalBody ? "tool-terminal-block" : "tool-row"}
      data-tool-row=""
      {...contextActions(() => [
        { label: open ? "Collapse" : "Expand", run: toggleTool },
        copyAction("Copy", title),
      ])}
      ref={toolDetails}
      className="text-(length:--fs-sm)"
    >
      <summary title={scriptLabel} className={cn(toolSummaryClass, script && (lastResult?.error ? "text-(--danger-word)" : "text-(--text-2)"))}>
        {script ? <>
          {/* The braces tell a code-mode script from a native shell row with the same command. */}
          <span className="min-w-0 flex-1 truncate">{scriptLabel}</span>
        </> : <>
          {mcp ? <McpTitle call={mcp} pending={status === "in_progress"} /> : <span className={`min-w-0 flex-1 truncate text-(--fg) ${shell ? "font-(family-name:--mono) text-(length:--fs-xs)" : ""}`}>{title}</span>}
          {reason && <span className="max-w-[40%] shrink-0 truncate text-(--danger-word)">{reason}</span>}
          {appURL && <a href={appURL} target="_blank" rel="noreferrer" title={appURL} onClick={(event) => event.stopPropagation()} className="shrink-0 font-bold text-(--text) hover:bg-(--press)">Open</a>}
          {took && <span className="shrink-0 tabular-nums text-(length:--fs-xs) text-(--fg3)">{took}</span>}
          {!(startApp && status === "in_progress") && statusGlyph(status)}
        </>}
      </summary>
      {!open ? null : script ? (
        <div className="min-w-0 pb-(--s2) pl-(--s5)">
          {source && <ToolOutput slot="script-source" text={source} path="script.js" wrap />}
          {calls.map((nested) => <ToolRow key={nested.seq} item={nested} machine={machine} sessionId={sessionId} />)}
          {scriptOutput && <ToolOutput slot="script-output" text={scriptOutput} />}
          {scriptResult && <ToolOutput slot="script-result" text={scriptResult} />}
        </div>
      ) : hasDiff ? (
        <Suspense><ToolDiffBody content={tool.content} toolId={tool.toolCallId} /></Suspense>
      ) : terminalBody ? (
        <ToolOutput slot="tool-terminal" text={terminalBody} command={command} />
      ) : (
        <div className="pl-(--s7)">
          {input && <p data-slot="tool-input" className="truncate font-(family-name:--mono) text-(length:--fs-xs) text-(--fg2)">{input}</p>}
          {tables ? <JsonTables sections={tables} /> : output && <ToolOutput text={output} path={toolPath(tool.rawInput)} />}
        </div>
      )}
    </details>
  )
  return sessionId === undefined ? row : (
    <>
      {row}
      <Attachments slot="tool-attachments" items={toolAttachments(tool, script?.attachments)} machine={machine ?? LOCAL} sessionId={sessionId} />
    </>
  )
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

// Thoughts read inline as quiet text between steps: a burst of headlines is one wrapped line,
// prose is clamped to two lines until toggled.
function ThoughtBlock({ text }: { text: string }) {
  const [more, setMore] = useState(false)
  const steps = thoughtSteps(text)
  return (
    <div data-slot="thought-block" tabIndex={-1} {...contextActions(() => [
      ...(!steps.length ? [{ label: more ? "Collapse" : "Expand", run: () => setMore((open) => !open) }] : []),
      copyAction("Copy", text),
    ])} className="py-(--s1) text-(length:--fs-sm) leading-snug text-(--fg3)">
      {steps.length ? <p>{steps.join(" · ")}</p> : (
        <button
          type="button"
          aria-expanded={more}
          onClick={() => setMore((open) => !open)}
          className="block w-full cursor-default  text-left focus-visible:outline-2 focus-visible:outline-(--accent) [&_.md]:text-(--fg3) [&_.md_blockquote]:text-(--fg3) [&_p]:text-(--fg3)"
        >
          <span className={cn("block", !more && "line-clamp-2 [&_p]:inline")}>
            <AgentMessageBody text={text} />
          </span>
        </button>
      )}
    </div>
  )
}

function formatDuration(ms: number): string {
  const s = Math.round(ms / 1000)
  return s < 60 ? `${s} s` : `${Math.floor(s / 60)} m ${s % 60} s`
}

function plural(n: number, word: string) {
  return `${n} ${word}${n === 1 ? "" : "s"}`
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

function base(path: string) {
  return path.split("/").filter(Boolean).at(-1) ?? path
}

// A folded row's menu: Expand or Collapse through its summary (so the unfold motion plays), and Copy its line.
const foldActions = (open: boolean, line: string) => ({
  onContextMenu: (event: React.MouseEvent<HTMLDetailsElement>) => {
    const summary = event.currentTarget.querySelector(":scope>summary")
    contextActions(() => [{ label: open ? "Collapse" : "Expand", run: () => (summary as HTMLElement | null)?.click() }, copyAction("Copy", line)]).onContextMenu(event)
  },
})

// Two or more reads, searches and listings in a row fold into one line naming what was looked at.
function ExploreRow({ tools, fresh }: { tools: ThreadItem[]; fresh: (item: ThreadItem) => boolean }) {
  const { open, onToggle } = useOpen(false)
  const names = [...new Set(tools.map((item) => {
    const tool = item.data as ToolPayload
    const path = toolPath(tool.rawInput)
    if (path) return base(path)
    const command = tool.kind === "execute" || tool.kind === "terminal" ? unwrapShell(tool.command ?? (tool.rawInput as { command?: string } | undefined)?.command ?? "") : ""
    const files = command.match(/[\w./-]+\.[a-z]{1,5}\b/g)
    if (command) return files ? files.map(base).join(", ") : command.split(" ")[0]!
    return toolTitle(tool).replace(/^(Read file|Search for|List files in) /i, "").replace(/^'|'$/g, "")
  }))]
  return (
    <details data-slot="explore-row" open={open} onToggle={onToggle} {...foldActions(open, `Explored ${names.join(", ")}`)} className="text-(length:--fs-sm)">
      <summary className={toolSummaryClass}>
        <span className="shrink-0 text-(--fg)">Explored</span>
        <span className="min-w-0 flex-1 truncate text-(--fg2)"><span className="sr-only"> </span>{names.join(", ")}</span>
      </summary>
      {open && <div className="flex flex-col pl-(--s5)">{tools.map((item, index) => <ToolRow key={item.seq ?? index} item={item} fresh={fresh(item)} />)}</div>}
    </details>
  )
}

// One row for everything the agent did between two messages: its latest thought as the title,
// what it ran as the detail. Opened, it reads top to bottom as thoughts and steps in order.
function ActivityGroup({ items, end, fresh, machine, sessionId }: { items: ThreadItem[]; end?: number; fresh: (item: ThreadItem) => boolean; machine: string; sessionId: string }) {
  const tools = items.filter((item) => item.kind === "tool")
  const thoughts = items.filter((item) => item.kind === "agent_thought_chunk")
  const failed = tools.filter((item) => item.script ? item.script.results.at(-1)?.error : (item.data as ToolPayload).status === "failed").length
  // ts is only known for streamed items; omit the time rather than guess.
  const stamps = items.flatMap((item) => item.ts === undefined ? [] : [item.ts, item.endTs ?? item.ts])
  if (end !== undefined && stamps.length) stamps.push(end)
  const span = stamps.length ? Math.max(...stamps) - Math.min(...stamps) : 0
  const { open, onToggle } = useOpen(false)
  const gist = thoughts.length ? thoughtGist(chunkText(thoughts.at(-1)!.data)) : ""
  const counts = activityCounts(tools)
  const detail = [...counts, ...(span >= 1000 ? [clock(span)] : [])].join(" · ")
  const title = gist || (!detail ? "Thought" : "")
  // Runs of exploration fold together; built only while open.
  const rows: (ThreadItem | ThreadItem[])[] = []
  if (open) {
    for (const item of items) {
      const looks = item.kind === "tool" && explores(item.data as ToolPayload)
      const previous = rows.at(-1)
      if (looks && Array.isArray(previous)) previous.push(item)
      else rows.push(looks ? [item] : item)
    }
  }
  return (
    <>
      <details data-slot="tool-group" open={open} onToggle={onToggle} {...foldActions(open, detail || title)} className="text-(length:--t-small) text-(--text2)">
        <summary aria-expanded={open} className={toolSummaryClass}>
          <span className="min-w-0 truncate tabular-nums">{detail || title}</span>
          {failed > 0 && <span className="shrink-0 font-semibold text-(--danger)">{failed} failed</span>}
        </summary>
        {open && (
          <div className="flex flex-col pl-4">
            {rows.map((row, index) => Array.isArray(row)
              ? row.length > 1 ? <ExploreRow key={row[0]!.seq ?? index} tools={row} fresh={fresh} /> : <ToolRow key={row[0]!.seq ?? index} item={row[0]!} fresh={fresh(row[0]!)} />
              : row.kind === "agent_thought_chunk" ? <ThoughtBlock key={row.seq ?? index} text={chunkText(row.data)} />
              : <ToolRow key={row.seq ?? index} item={row} fresh={fresh(row)} />)}
          </div>
        )}
      </details>
      <Attachments slot="tool-attachments" items={tools.flatMap((item) => toolAttachments(item.data as ToolPayload, item.script?.attachments))} machine={machine} sessionId={sessionId} />
    </>
  )
}

function MessageContextMenu({
  text,
  children,
  onQuote,
  onFork,
  onRetry,
}: {
  text: string
  children: ReactNode
  onQuote?: (text: string) => void
  onFork?: () => void
  onRetry?: () => void
}) {
  if (!text.trim()) return children
  return (
    <div tabIndex={-1} className="min-w-0 select-text" {...contextActions(() => messageActions(text, onQuote, onFork, onRetry))}>{children}</div>
  )
}

function messageActions(text: string, onQuote?: (text: string) => void, onFork?: () => void, onRetry?: () => void) {
  return text.trim() ? [
    copyAction("Copy", text),
    ...(onQuote ? [{ label: "Quote in reply", run: () => onQuote(text) }] : []),
    ...(onFork ? [{ label: "Fork conversation", run: onFork }] : []),
    ...(onRetry ? [{ label: "Retry last message", run: onRetry }] : []),
  ] : []
}

const wordAction = "h-full font-bold text-(--text) hover:bg-(--press)"

function AgentBlock({
  text,
  machine,
  sessionId,
  last,
  streaming,
  meta,
  onQuote,
  onFork,
  onRetry,
}: {
  text: string
  machine: string
  sessionId: string
  last?: boolean
  streaming?: boolean
  meta?: string
  onQuote?: (text: string) => void
  onFork?: () => void
  onRetry?: () => void
}) {
  const node = machine === LOCAL ? "" : `node=${encodeURIComponent(machine)}&`
  const filePrefix = `/api/sessions/${encodeURIComponent(sessionId)}/conversation/file?${node}path=`
  const actions = text && !streaming
  const [copied, copy] = useCopied()
  return (
    <div data-slot="agent-message" {...contextActions(() => messageActions(text, onQuote, onFork, onRetry))} className="group relative">
      <MessageContextMenu text={text} onQuote={onQuote} onFork={onFork} onRetry={onRetry}>
        <AgentMessageBody text={text} streaming={streaming} filePrefix={filePrefix} />
      </MessageContextMenu>
      {actions && (
        <div data-slot="answer-actions" className="flex h-5 items-center gap-5 text-(length:--t-meta) text-(--text2) opacity-0 group-hover:opacity-100 group-focus-within:opacity-100 pointer-coarse:hidden">
          <button type="button" className={wordAction} data-context-label="Copy" onClick={() => copy(text)}>{copied ? "Copied" : "Copy"}</button>
          {onQuote && <button type="button" className={wordAction} aria-label="Quote in reply" onClick={() => onQuote(text)}>Quote</button>}
          {onRetry && <button type="button" className={wordAction} aria-label="Retry last message" onClick={onRetry}>Retry</button>}
          {onFork && <button type="button" className={wordAction} aria-label="Fork conversation" onClick={onFork}>Fork</button>}
          {last && meta && <span data-slot="answer-meta" className="tabular-nums">{meta}</span>}
        </div>
      )}
    </div>
  )
}

function CompactionBlock({ item }: { item: ThreadItem }) {
  const compaction = item.data as CompactionPayload
  if (compaction.error) return <p role="alert" className="text-(length:--t-meta) text-(--danger)">Context compaction failed: {compaction.error}</p>
  return null
}

function ThreadItemView({
  item,
  machine,
  sessionId,
  readOnly,
  agent,
  onQuote,
  onFork,
  onRetry,
  onSignedIn,
  onRetryStart,
  onOpenChat,
  mentions,
  last,
  streaming,
  fresh,
  meta,
}: {
  item: ThreadItem
  machine: string
  sessionId: string
  readOnly?: boolean
  agent?: string
  onQuote?: (text: string) => void
  onFork?: () => void
  onRetry?: () => void
  onSignedIn?: () => void
  onRetryStart?: (trace: string | null) => void
  onOpenChat?: (from: PromptFrom) => void
  mentions?: Mention[]
  last?: boolean
  streaming?: boolean
  fresh?: boolean
  meta?: string
}) {
  switch (item.kind) {
    case "user_message_chunk": {
      // A sent message looks the same before and after the agent records it.
      return <UserMessageBody data={item.data} machine={machine} sessionId={sessionId} onQuote={onQuote} onFork={onFork} onOpenChat={onOpenChat} mentions={mentions} />
    }
    case "agent_message_chunk": {
      const attachments = chunkAttachments(item.data as TextChunkPayload)
      const text = chunkText(item.data)
      if (!attachments.length) return <AgentBlock text={text} machine={machine} sessionId={sessionId} last={last} streaming={streaming} meta={meta} onQuote={onQuote} onFork={onFork} onRetry={onRetry} />
      return (
        <div className="flex flex-col gap-(--s2)">
          {text && <AgentBlock text={text} machine={machine} sessionId={sessionId} last={last} streaming={streaming} meta={meta} onQuote={onQuote} onFork={onFork} onRetry={onRetry} />}
          <Attachments slot="agent-attachments" items={attachments} machine={machine} sessionId={sessionId} />
        </div>
      )
    }
    case "rich_block":
      return <RichCard data={item.data} machine={machine} sessionId={sessionId} />
    case "agent_thought_chunk":
      return <ThoughtBlock text={chunkText(item.data)} />
    case "tool":
      return <ToolRow item={item} fresh={fresh} machine={machine} sessionId={sessionId} />
    case "permission":
      return <fieldset disabled={readOnly} className="min-w-0"><PermissionCard item={item} machine={machine} sessionId={sessionId} readOnly={readOnly} agent={agent} /></fieldset>
    case "elicitation":
      return <ElicitationCard item={item} machine={machine} sessionId={sessionId} readOnly={readOnly} />
    case "compaction":
      return <CompactionBlock item={item} />
    case "divider": {
      const notice = item.data as NoticePayload
      if (notice.harness && onSignedIn) {
        return <SignInCard machine={machine} harness={notice.harness} methods={Array.isArray(notice.methods) ? notice.methods : undefined} reason={notice.description ?? undefined} onSignedIn={onSignedIn} />
      }
      return (
        <div data-slot="conversation-divider" className="flex flex-col gap-(--s1) text-center text-(length:--fs-xs) text-(--fg3)">
          {notice.title && <p className="font-medium text-(--fg2)">{notice.title}</p>}
          {notice.description && <p>{noticeText(notice.description)}</p>}
          {notice.trace_id && <p className="select-all font-mono">Trace {notice.trace_id}</p>}
          {onRetryStart && (notice.code !== "start_preparation_failed" || notice.trace_id) && (
            <p><Button type="button" size="sm" onClick={() => onRetryStart(notice.code === "start_preparation_failed" ? notice.trace_id! : null)}>Retry</Button></p>
          )}
        </div>
      )
    }
    case "goal":
      return <GoalLine goal={item.data as GoalState} />
    case "task":
      // A subagent's brief from its parent.
      return (
        <div data-slot="subagent-task" className="flex flex-col gap-(--s2)">
          <p aria-hidden className="text-(length:--fs-xs) font-medium text-(--fg3)">Task</p>
          <div className="bg-(--surface) px-4 py-3"><AgentMessageBody text={chunkText(item.data)} /></div>
        </div>
      )
    case "plan":
      return null
    default:
      return null
  }
}

// One line per goal state change: set, paused, met, blocked, limited, cleared.
function GoalLine({ goal }: { goal: GoalState }) {
  const elapsed = goal.active_ms ? ` in ${clock(goal.active_ms)}` : ""
  const turns = goal.turns && goal.state !== "cleared" ? ` · ${goal.turns} ${goal.turns === 1 ? "turn" : "turns"}` : ""
  const text =
    // Set once with its objective; later activations are resumes, and the bar above the composer has the objective.
    goal.state === "active" ? (goal.turns || goal.active_ms ? "Goal resumed" : `Goal: ${goal.objective}`) :
    goal.state === "met" ? `Goal met${elapsed}${turns}` :
    `${goalStateWords[goal.state]}${goal.state === "paused" || goal.state === "cleared" ? "" : elapsed}${turns}`
  return (
    <div data-slot="goal-line" className="flex items-center gap-(--s3) text-(length:--fs-xs) text-(--fg3)">
      <span className="min-w-0 truncate">{text}</span>
      {goal.last_reason && goal.state !== "active" && goal.state !== "cleared" && <span className="min-w-0 truncate text-(--fg2)">· {goal.last_reason}</span>}
    </div>
  )
}

type Entry = ThreadItem | ThreadItem[] | { cards: { subagent: Subagent; item: ThreadItem }[] }

// One work log per run of thoughts and tool calls; user, agent, permission and compaction items end the
// run. A tool that spawned a subagent (and a subagent seen before its tool) becomes a card, and
// cards side by side share one "in parallel" heading.
// Messages carry the thread, so they get room; consecutive work rows stay close together.
function spaceAfter(entry: Entry, next?: Entry): string {
  const kind = (e?: Entry) => !e || Array.isArray(e) || "cards" in e ? "work" : e.kind
  const a = kind(entry), b = kind(next)
  if (b === "user_message_chunk") return "pb-8"
  if (a === "work" || b === "work") return "pb-2"
  if (a === "author" || a === "build" && b === "build") return "pb-0"
  return "pb-3"
}

function groupItems(items: ThreadItem[], subagents: Record<string, Subagent>): Entry[] {
  const byTool = new Map<string, Subagent>()
  for (const subagent of Object.values(subagents)) if (subagent.toolCallId) byTool.set(subagent.toolCallId, subagent)
  const toolCallIds = new Set(items.flatMap((item) => item.kind === "tool" ? [(item.data as ToolPayload).toolCallId] : []))
  const out: Entry[] = []
  // The turn's one work line sits where its first step happened and collects the rest.
  let work: ThreadItem[] | undefined
  const step = (item: ThreadItem) => {
    if (work) work.push(item)
    else out.push(work = [item])
  }
  const card = (subagent: Subagent, item: ThreadItem) => {
    const previous = out.at(-1)
    if (previous && "cards" in previous) previous.cards.push({ subagent, item })
    else out.push({ cards: [{ subagent, item }] })
  }
  for (const item of items) {
    if (item.kind === "agent_thought_chunk") step(item)
    else if (item.kind === "tool") {
      const spawned = byTool.get((item.data as ToolPayload).toolCallId ?? "")
      if (spawned) card(spawned, item)
      else step(item)
    } else if (item.kind === "subagent") {
      const subagent = subagents[(item.data as { id: string }).id]
      // A linked tool call shows this subagent's card in its place.
      if (subagent && !(subagent.toolCallId && toolCallIds.has(subagent.toolCallId))) card(subagent, item)
    } else if (item.kind !== "plan") {
      if (item.kind === "user_message_chunk") work = undefined
      out.push(item)
    }
  }
  return out
}

// What the agent is doing right now, with how long it has been at it.
export function livePhase(items: ThreadItem[], subagents: Record<string, Subagent>): { label: string; since?: number } {
  const activeScript = items.findLast((item) => item.script && scriptRunning(item.data as ToolPayload, item.script.results.at(-1)))
  if (activeScript?.script) {
    const call = runningScriptCall(scriptCalls(activeScript.script.rows))
    return { label: runningCallLabel(call), since: call?.ts ?? activeScript.ts }
  }
  const running = Object.values(subagents).filter(subagentRunning).length
  if (running > 0) return { label: `${running} ${running === 1 ? "helper" : "helpers"} working` }
  const last = items.findLast((item) => item.kind !== "plan" && item.kind !== "goal")
  if (last?.kind === "compaction" && (last.data as CompactionPayload).status === "in_progress") return { label: "Compacting context", since: last.ts }
  if (last?.kind === "agent_thought_chunk") return { label: "Thinking", since: last.ts }
  const tool = items.findLast((item) => item.kind === "tool" && !item.script && (item.data as ToolPayload).status === "in_progress")
  if (tool) {
    const data = tool.data as ToolPayload
    if (scriptTool(data)) return { label: runningCallLabel(), since: tool.ts }
    const command = data.command ?? (data.rawInput as { command?: string } | undefined)?.command
    // start_app waits until the app answers, which can take minutes.
    const mcp = mcpCall(data)
    const app = mcp?.server === "agentpack" && mcp.tool === "start_app" ? record(mcp.args)?.name : undefined
    if (typeof app === "string") return { label: `Starting ${app}`, since: tool.ts }
    return { label: `Running ${command ?? toolTitle(data, "a tool")}`, since: tool.ts }
  }
  if (last?.kind === "agent_message_chunk") return { label: "Writing", since: last.ts }
  return { label: "Working", since: last?.ts }
}

// A retry the agent reported: a countdown only when the agent said how long it waits, else time since.
export function retryPhase(retry: RetryStatus, model: string | undefined, now: number): { label: string; since?: number } {
  const what = model ? `${retry.title} (${model})` : retry.title
  const attempt = retry.attempt && retry.maxAttempts ? ` ${retry.attempt}/${retry.maxAttempts}` : ""
  if (retry.retryAt === undefined) return { label: `${what}: retry${attempt} pending`, since: retry.ts }
  if (retry.retryAt > now) return { label: `${what}: retrying${attempt} in ${clock(retry.retryAt - now + 999)}` }
  return { label: `${what}: retrying${attempt}`, since: retry.retryAt }
}

export type LiveRetry = { status: RetryStatus; model?: string; actions?: ReactNode }

function LiveLine({ items, subagents, turnStarted, retry, step }: { items: ThreadItem[]; subagents: Record<string, Subagent>; turnStarted?: number; retry?: LiveRetry; step?: string }) {
  const now = useNow(retry?.status.retryAt !== undefined)
  const phase = retry ? retryPhase(retry.status, retry.model, now) : step ? { label: step } : livePhase(items, subagents)
  const since = phase.since ?? (retry ? retry.status.ts : turnStarted)
  const line = <Working label={phase.label} since={since} className="min-h-(--ctl) gap-3 text-(length:--t-meta) text-(--text2)" />
  if (!retry) return line
  return (
    <div data-slot="thread-retry" className="flex min-w-0 flex-col gap-(--s2)">
      {line}
      {retry.status.details && <p className="min-w-0 truncate text-(length:--fs-sm) text-(--fg3)" title={retry.status.details}>{retry.status.details}</p>}
      {retry.actions && <div className="flex flex-wrap gap-(--s2)">{retry.actions}</div>}
    </div>
  )
}

// "Worked 1m 52s · 14.2k tokens · $0.09", plus the time of the answer.
export function turnMeta(turn: ThreadState["last_turn"], ts?: number): string {
  const parts = [
    turn ? `Worked ${clock(turn.ms)}` : undefined,
    turn?.tokens ? `${compactCount(turn.tokens)} tokens` : undefined,
    turn?.cost ? `$${turn.cost.toFixed(2)}` : undefined,
    ts !== undefined ? new Date(ts).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" }) : undefined,
  ]
  return parts.filter(Boolean).join(" · ")
}

const noSubagents: Record<string, Subagent> = {}

export function signInNotice(items: ThreadItem[]): ThreadItem | undefined {
  const index = items.findLastIndex((item) => {
    if (item.kind !== "divider") return false
    const notice = item.data as NoticePayload
    return notice.code === "auth_required" || (notice.title === "The agent could not run this prompt" && notice.description?.includes("Authentication required"))
  })
  // Output following the notice proves the sign-in worked.
  if (index < 0 || items.slice(index + 1).some((item) => item.kind === "agent_message_chunk" || item.kind === "tool")) return
  return items[index]
}

export function ThreadView({
  items,
  machine,
  sessionId,
  onQuote,
  onFork,
  onRetry,
  readOnly,
  agent,
  working,
  subagents = noSubagents,
  lastTurn,
  turnStarted,
  animateAfter,
  onOpenSubagent,
  onStopSubagent,
  onSignedIn,
  onRetryStart,
  phase,
  onOpenChat,
  authHarness,
  scrollRef,
  pinRequests,
  retry: liveRetry,
  custom,
  mentions,
}: {
  readOnly?: boolean
  agent?: string
  working?: boolean
  items: ThreadItem[]
  machine: string
  sessionId: string
  onQuote?: (text: string) => void
  onFork?: () => void
  onRetry?: () => void
  subagents?: Record<string, Subagent>
  lastTurn?: ThreadState["last_turn"]
  turnStarted?: number
  /** Items with a newer seq arrived after the first paint and animate in. */
  animateAfter?: number
  onOpenSubagent?: (id: string) => void
  onStopSubagent?: (id: string) => void
  /** Starts the chat once its agent is signed in; only the latest sign-in notice offers it. */
  onSignedIn?: () => void
  /** Retries a start whose clone or worktree failed; only the latest such notice offers it. */
  onRetryStart?: (trace: string | null) => void
  /** The chat's agent is starting or resuming: the working line shows this step before the turn. */
  phase?: string
  /** Opens the chat that sent a message with ask or reply. */
  onOpenChat?: (from: PromptFrom) => void
  authHarness?: string
  scrollRef?: RefObject<HTMLDivElement | null>
  /** Open requests are answered from the card pinned above the composer, so a busy thread cannot bury them. */
  pinRequests?: boolean
  /** A model request the agent is retrying; it replaces the working line while the turn runs. */
  retry?: LiveRetry
  /** Draws kinds only the caller knows: an agent thread's name lines and builds. */
  custom?: (item: ThreadItem) => ReactNode
  /** An agent thread's agents: their @mentions in sent messages link to them. */
  mentions?: Mention[]
}) {
  const retry = latestUserPrompt(items) && onRetry ? onRetry : undefined
  const lastAgent = items.findLast((item) => item.kind === "agent_message_chunk")
  const signIn = signInNotice(items)
  const startFailure = items.findLast((item) => item.kind === "divider")
  // A send still on its way is as new as it gets (motion.ts lifts it once by its id).
  const fresh = (item: ThreadItem) => animateAfter !== undefined && (item.seq === undefined ? Boolean(item.pending) : item.seq > animateAfter)
  const permission = (item: ThreadItem) => (
    <fieldset disabled={readOnly} className="min-w-0">
      <PermissionCard item={item} machine={machine} sessionId={sessionId} readOnly={readOnly} agent={agent} />
    </fieldset>
  )
  // Entries that draw nothing are dropped here, so they leave no gap behind.
  const entries = groupItems(items, subagents).filter((entry) => {
    if (Array.isArray(entry) || "cards" in entry) return true
    if (entry.kind === "divider") return (entry.data as NoticePayload).title !== "Context compacted"
    if (entry.kind === "compaction") return Boolean((entry.data as CompactionPayload).error)
    return !(pinRequests && isOpenRequest(entry))
  })
  const virtual = scrollRef !== undefined && entries.length > 80
  const listRef = useRef<HTMLDivElement>(null)
  const [scrollMargin, setScrollMargin] = useState(0)
  const virtualizer = useRef<Virtualizer<HTMLDivElement, HTMLDivElement> | null>(null)
  const previousOffset = useRef<number | null>(null)
  const [layout, setLayout] = useState<{ rows: VirtualItem[]; height: number }>({ rows: [], height: 0 })
  useLayoutEffect(() => {
    const options = {
      enabled: false, count: 0,
      getScrollElement: () => null,
      estimateSize: () => 96,
      observeElementRect,
      observeElementOffset,
      scrollToFn: elementScroll,
      onChange: (instance: Virtualizer<HTMLDivElement, HTMLDivElement>) => {
        const rows = instance.getVirtualItems()
        const height = instance.getTotalSize()
        setLayout((current) => {
          if (current.height !== height || current.rows.length !== rows.length) return { rows, height }
          return rows.every((row, index) => {
            const previous = current.rows[index]!
            return row.key === previous.key && row.index === previous.index && row.start === previous.start && row.size === previous.size
          }) ? current : { rows, height }
        })
      },
    }
    const instance = new Virtualizer<HTMLDivElement, HTMLDivElement>(options)
    // Replies grow after their first paint (markdown), and the default skips a re-measured row while the
    // reader scrolls up, so every reply above pushed the text down. Hold the reader's place in both directions.
    instance.shouldAdjustScrollPositionOnItemSizeChange = (item, _delta, self) => {
      const offset = self.scrollOffset ?? 0
      return item.end <= offset || (item.start < offset && !(self as unknown as { itemSizeCache: Map<unknown, number> }).itemSizeCache.has(item.key))
    }
    virtualizer.current = instance
    const dispose = instance._didMount()
    return () => {
      // A reader at the end returns to the end, not to where the end was when the chat was hidden.
      if (instance.options.enabled) previousOffset.current = instance.isAtEnd(8) ? null : instance.scrollOffset
      dispose()
      virtualizer.current = null
    }
  }, [])
  useLayoutEffect(() => {
    const instance = virtualizer.current
    if (!instance) return
    instance.setOptions({
      ...instance.options,
      enabled: virtual,
      count: entries.length,
      getScrollElement: () => scrollRef?.current ?? null,
      overscan: 8,
      anchorTo: "end",
      followOnAppend: true,
      scrollMargin,
      getItemKey: (index) => {
        const entry = entries[index]
        if (!entry) return `pending-${index}`
        const item = Array.isArray(entry) ? entry[0] : "cards" in entry ? entry.cards[0]?.item : entry
        return item?.seq ?? `pending-${index}`
      },
    })
    instance._willUpdate()
    if (virtual) instance.options.onChange?.(instance, false)
  }, [entries, scrollMargin, scrollRef, virtual])
  useLayoutEffect(() => {
    const list = listRef.current
    const viewport = scrollRef?.current
    if (!virtual || !list || !viewport) return
    const measure = () => setScrollMargin(list.getBoundingClientRect().top - viewport.getBoundingClientRect().top + viewport.scrollTop)
    measure()
    const before = list.parentElement?.previousElementSibling
    const observer = new ResizeObserver(measure)
    observer.observe(viewport)
    if (before) observer.observe(before)
    return () => observer.disconnect()
  }, [scrollRef, virtual])
  const canAnchor = virtual && layout.height > 0
  useLayoutEffect(() => {
    if (!canAnchor) return
    const instance = virtualizer.current
    if (previousOffset.current === null) instance?.scrollToEnd()
    else instance?.scrollToOffset(previousOffset.current)
  }, [canAnchor])
  if (items.length === 0) {
    return working || phase ? <LiveLine items={items} subagents={subagents} turnStarted={turnStarted} retry={liveRetry} step={phase} /> : <p className="py-(--s7) text-center text-(length:--fs-sm) text-(--fg3)">No messages yet.</p>
  }

  // When an agent reply follows a run of work, the run lasted until that reply began.
  const nextReplyTs = new Map<ThreadItem, number | undefined>()
  for (let i = 0; i < items.length - 1; i++) {
    const next = items[i + 1]!
    if (next.kind === "agent_message_chunk") nextReplyTs.set(items[i]!, next.ts)
  }
  const renderEntry = (entry: (typeof entries)[number], index: number) => {
    if (Array.isArray(entry)) {
      return (
        <div key={entry[0]!.seq ?? index} className={cn("thread-item", fresh(entry.at(-1)!) && "tool-enter")}>
          <ActivityGroup items={entry} end={nextReplyTs.get(entry.at(-1)!)} fresh={fresh} machine={machine} sessionId={sessionId} />
        </div>
      )
    }
    if ("cards" in entry) {
      const running = entry.cards.some(({ subagent }) => subagentRunning(subagent))
      return (
        <div key={entry.cards[0]!.item.seq ?? index} data-slot="subagent-group" className={`flex flex-col gap-(--s2) ${fresh(entry.cards[0]!.item) ? "thread-enter" : ""}`}>
          {entry.cards.length > 1 && (
            <p className="text-(length:--fs-xs) text-(--fg3)">
              {`${entry.cards.length} helpers${running ? " in parallel" : ""}`}
            </p>
          )}
          {entry.cards.map(({ subagent, item }) => (
            <SubagentCard
              key={subagent.id}
              subagent={subagent}
              parentHarness={authHarness}
              toolTitle={item.kind === "tool" ? (item.data as ToolPayload).title : undefined}
              renderPermission={permission}
              onOpen={onOpenSubagent ? () => onOpenSubagent(subagent.id) : undefined}
              onStop={!readOnly && onStopSubagent && !subagent.id.startsWith("tool:") ? () => onStopSubagent(subagent.id) : undefined}
            />
          ))}
        </div>
      )
    }
    // The compaction block is the one divider for a compaction; the notice would repeat it.
    const isLastAgent = entry === lastAgent
    return (
      <div key={entry.seq ?? index} data-motion={entry.kind === "user_message_chunk" ? "send" : undefined} data-send={entry.pending ? entry.sendId ?? "queued" : undefined} className={cn("thread-item", fresh(entry) && (entry.kind === "tool" ? "tool-enter" : "thread-enter"))}>
        {custom?.(entry) ?? <ThreadItemView
          item={entry === signIn && authHarness && !(entry.data as NoticePayload).harness
            ? { ...entry, data: { ...(entry.data as NoticePayload), harness: authHarness, description: "Sign in again to continue this chat." } }
            : entry}
          machine={machine}
          sessionId={sessionId}
          readOnly={readOnly}
          agent={agent}
          onQuote={onQuote}
          onFork={onFork}
          onRetry={isLastAgent ? retry : undefined}
          onSignedIn={entry === signIn ? onSignedIn : undefined}
          onRetryStart={entry === startFailure ? onRetryStart : undefined}
          onOpenChat={onOpenChat}
          mentions={mentions}
          last={isLastAgent && !working}
          streaming={isLastAgent && working}
          fresh={fresh(entry)}
          meta={isLastAgent && !working ? turnMeta(lastTurn, entry.ts) : undefined}
        />}
      </div>
    )
  }
  return (
    <div className="flex flex-col">
      {virtual ? (
        <div ref={listRef} data-thread-virtual className="relative" style={{ height: layout.height }}>
          {layout.rows.filter((row) => entries[row.index] !== undefined).map((row) => (
            <div
              key={row.key}
              data-index={row.index}
              ref={(node) => virtualizer.current?.measureElement(node)}
              className={cn("absolute inset-x-0 top-0", spaceAfter(entries[row.index]!, entries[row.index + 1]))}
              style={{ transform: `translateY(${row.start - scrollMargin}px)` }}
            >
              {renderEntry(entries[row.index]!, row.index)}
            </div>
          ))}
        </div>
      ) : entries.map((entry, index) => <div key={index} className={spaceAfter(entry, entries[index + 1])}>{renderEntry(entry, index)}</div>)}
      {(working || phase) && <LiveLine items={items} subagents={subagents} turnStarted={turnStarted} retry={liveRetry} step={phase} />}
    </div>
  )
}
