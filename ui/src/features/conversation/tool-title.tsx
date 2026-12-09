import { useQuery } from "@tanstack/react-query"
import {
  Activity, AppWindow, Bell, Bot, Bug, ChartColumn, CircleStop, Folder, Gauge, GitFork, Hourglass, ListChecks, MessageCircleQuestion,
  MessagesSquare, Monitor, Package, PanelTop, Play, Plug, Reply, ScrollText, SlidersHorizontal, RotateCcw, Send, ShieldCheck, Square, SquareTerminal, type LucideIcon,
} from "lucide-react"
import { useEventsConnected } from "@/features/events/use-events"
import { identityQuery, useMachines, type Machine } from "@/features/machines/queries"
import { sessionsQuery } from "@/features/sessions/queries"
import type { SessionInfo } from "@/lib/api-types"

import { record, type McpCall } from "./mcp-call"

// What each agentpack tool did, as a verb the target reads after.
const agentpack: Record<string, [LucideIcon, string]> = {
  get_attention: [Bell, "Checked what needs you"],
  wait: [Hourglass, "Waited for"],
  read_conversation: [MessagesSquare, "Read chat"],
  send_message: [Send, "Sent a message to"],
  send_prompt: [Send, "Sent a message to"],
  respond_permission: [ShieldCheck, "Answered a permission in"],
  answer_question: [MessageCircleQuestion, "Answered a question in"],
  cancel: [CircleStop, "Cancelled the turn in"],
  fork_session: [GitFork, "Forked"],
  run_helper: [Bot, "Started a helper"],
  get_usage: [ChartColumn, "Read usage"],
  get_limits: [Gauge, "Read plan limits"],
  show: [PanelTop, "Showed a card"],
  ask: [Send, "Asked"],
  reply: [Reply, "Replied"],
  cancel_task: [CircleStop, "Cancelled a task"],
  tasks: [ListChecks, "Read tasks"],
  list_issues: [Bug, "Listed issues"],
  get_issue: [Bug, "Read issue"],
  get_trace: [Activity, "Read a trace"],
  resolve_issue: [Bug, "Resolved issue"],
  list_nodes: [Monitor, "Listed machines"],
  list_sessions: [MessagesSquare, "Listed chats"],
  list_recent_folders: [Folder, "Listed recent folders"],
  start_session: [Play, "Started a chat in"],
  stop_session: [Square, "Stopped"],
  restart_session: [RotateCcw, "Restarted"],
  read_terminal: [SquareTerminal, "Read the terminal of"],
  write_terminal: [SquareTerminal, "Typed into"],
  list_packages: [Package, "Listed packages in"],
  install_package: [Package, "Installed"],
  list_apps: [AppWindow, "Listed apps"],
  define_app: [AppWindow, "Defined app"],
  set_project_env: [SlidersHorizontal, "Set"],
  start_app: [Play, "Started app"],
  stop_app: [Square, "Stopped app"],
  read_app_logs: [ScrollText, "Read logs of"],
  list_project_artifacts: [Package, "Listed local skills in"],
  save_project_package: [Package, "Saved"],
}

export function mcpIcon(call: McpCall): LucideIcon {
  return call.server === "agentpack" ? agentpack[call.tool]?.[0] ?? Plug : Plug
}

const words = (name: string) => name.replace(/[_-]+/g, " ").trim()
const base = (path: string) => path.split("/").filter(Boolean).at(-1) ?? path

// The verb and its object. Names come from the replicated lists the sidebar already holds.
export function mcpLabel(call: McpCall, input: unknown, sessionName: (id: string) => string, machineName: (id: string) => string, pending = false): [string, string] {
  if (call.server !== "agentpack" || !agentpack[call.tool]) {
    return [words(call.tool), call.fallback ? `${call.server} · ${call.fallback}` : call.server]
  }
  const fields = record(input) ?? {}
  const text = (key: string) => (typeof fields[key] === "string" ? (fields[key] as string).trim() : "")
  const strings = (key: string) => (Array.isArray(fields[key]) ? (fields[key] as unknown[]).filter((id): id is string => typeof id === "string" && id.trim() !== "") : [])
  const folder = text("directory") || text("folder") || text("path")
  const sessionIds = strings("session_ids")
  const taskIds = strings("task_ids")
  const waitTargets = [
    ...sessionIds.map(sessionName),
    ...(taskIds.length ? [taskIds.length === 1 ? "1 task" : `${taskIds.length} tasks`] : []),
  ]
  // A saved package's spec is library/<id>; its name is in the save call, not here.
  const spec = call.tool === "install_package" ? text("spec").replace(/^library\/[0-9a-f]+(@.*)?$/, "a Library package") : call.tool === "save_project_package" ? `${text("name")} to the Library` : ""
  const app = call.tool.endsWith("_app") || call.tool === "read_app_logs" || call.tool === "set_project_env" ? text("name") : ""
  // define_app with app null removes it.
  const removed = call.tool === "define_app" && fields.app === null
  const issue = text("fingerprint") || text("issue_id") || text("id")
  const target = [
    text("session_id") && sessionName(text("session_id")),
    waitTargets.join(", "),
    spec || app,
    folder && (spec || app ? `${call.tool === "save_project_package" ? "from" : "in"} ${base(folder)}` : base(folder)),
    call.tool.endsWith("issue") && issue,
    call.tool === "get_trace" && text("trace_id"),
    (call.tool === "cancel_task" || call.tool === "cancel") && text("task_id"),
    call.tool === "list_issues" && text("status"),
    call.tool === "show" && text("title"),
    text("node") && `on ${machineName(text("node"))}`,
  ].filter(Boolean).join(" ")
  const quote = text("text") || text("prompt") || text("answer") || text("task")
  const detail = [target, quote && `“${quote.split("\n")[0]}”`].filter(Boolean).join(" · ")
  // A start waits for the app to answer, so while it waits it says so instead of "Started".
  const restart = fields.restart === true
  const verb = removed ? "Removed app" : call.tool === "cancel" && text("task_id") ? "Cancelled a task" : call.tool === "start_app" ? (pending ? (restart ? "Restarting app" : "Starting app") : restart ? "Restarted app" : "Started app") : agentpack[call.tool]![1]
  return [verb, detail || call.fallback || ""]
}

// Text carried in rawOutput: a plain string, or Codex's `{error}` / `{result: {content: [{text}]}}`.
export function rawOutputText(rawOutput: unknown): string {
  if (typeof rawOutput === "string") return rawOutput.trim()
  const body = record(rawOutput)
  if (!body) return ""
  if (typeof body.error === "string" && body.error.trim()) return body.error.trim()
  const errorObj = record(body.error)
  if (typeof errorObj?.message === "string" && errorObj.message.trim()) return errorObj.message.trim()
  const result = record(body.result)
  if (Array.isArray(result?.content)) {
    const lines = result.content
      .map((block) => record(block)?.text)
      .filter((text): text is string => typeof text === "string" && text.trim() !== "")
    if (lines.length) return lines.join("\n").trim()
  }
  return ""
}

// A failed call's reason is short ("conversation unavailable"), so it reads on the row.
export function failureReason(output: string, rawOutput?: unknown): string {
  const source = output.trim() ? output : rawOutputText(rawOutput)
  return source.split("\n").find((line) => line.trim() && !line.startsWith("```"))?.trim() ?? ""
}

export function sessionNameMap(sessions: readonly SessionInfo[] = []): Map<string, string> {
  const map = new Map<string, string>()
  for (const session of sessions) {
    const label = session.name || session.title
    if (label) map.set(session.id, label).set(session.id.replace(/^session-/, ""), label)
  }
  return map
}

export function machineNameMap(machines: readonly Pick<Machine, "id" | "name">[], localNode?: { id: string; name: string }): Map<string, string> {
  const map = new Map<string, string>()
  for (const machine of machines) map.set(machine.id, machine.name)
  if (localNode?.id && localNode.name) map.set(localNode.id, localNode.name)
  return map
}

function McpTitleText({ verb, detail }: { verb: string; detail: string }) {
  return (
    <span className="flex min-w-0 flex-1 items-baseline gap-(--s2)">
      <span className="shrink-0 text-(--fg)">{verb}</span>
      {detail && <span className="min-w-0 truncate text-(--fg2)"><span className="sr-only"> </span>{detail}</span>}
    </span>
  )
}

function AgentpackMcpTitle({ call, input, pending }: { call: McpCall; input: unknown; pending?: boolean }) {
  const live = useEventsConnected()
  const { data: sessions } = useQuery(sessionsQuery(live))
  const machines = useMachines()
  const localNode = useQuery(identityQuery).data?.node
  const sessionNames = sessionNameMap(sessions)
  const machineNames = machineNameMap(machines, localNode)
  const sessionName = (id: string) => sessionNames.get(id) ?? sessionNames.get(id.replace(/^session-/, "")) ?? id.replace(/^session-/, "").slice(0, 8)
  const machineName = (id: string) => machineNames.get(id) ?? id
  const [verb, detail] = mcpLabel(call, input, sessionName, machineName, pending)
  return <McpTitleText verb={verb} detail={detail} />
}

export function McpTitle({ call, input, pending }: { call: McpCall; input?: unknown; pending?: boolean }) {
  const args = input ?? call.args
  if (call.server === "agentpack") return <AgentpackMcpTitle call={call} input={args} pending={pending} />
  const [verb, detail] = mcpLabel(call, args, String, String)
  return <McpTitleText verb={verb} detail={detail} />
}
