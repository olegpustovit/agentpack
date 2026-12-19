import type { SessionInfo } from "@/lib/api-types"
import { record, type McpCall } from "./mcp-call"

// What each agentpack tool did, as a verb the target reads after.
const agentpack: Record<string, string> = {
  get_attention: "Checked what needs you",
  wait: "Waited for",
  read_conversation: "Read chat",
  send_message: "Sent a message to",
  send_prompt: "Sent a message to",
  respond_permission: "Answered a permission in",
  answer_question: "Answered a question in",
  cancel: "Cancelled the turn in",
  fork_session: "Forked",
  run_helper: "Started a helper",
  get_usage: "Read usage",
  get_limits: "Read plan limits",
  show: "Showed a card",
  ask: "Asked",
  reply: "Replied",
  cancel_task: "Cancelled a task",
  tasks: "Read tasks",
  list_issues: "Listed issues",
  get_issue: "Read issue",
  get_trace: "Read a trace",
  resolve_issue: "Resolved issue",
  list_nodes: "Listed machines",
  list_sessions: "Listed chats",
  list_recent_folders: "Listed recent folders",
  start_session: "Started a chat in",
  stop_session: "Stopped",
  restart_session: "Restarted",
  read_terminal: "Read the terminal of",
  write_terminal: "Typed into",
  list_packages: "Listed packages in",
  install_package: "Installed",
  list_apps: "Listed apps",
  define_app: "Defined app",
  set_project_env: "Set",
  start_app: "Started app",
  stop_app: "Stopped app",
  read_app_logs: "Read logs of",
  list_project_artifacts: "Listed local skills in",
  save_project_package: "Saved",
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
  const verb = removed ? "Removed app" : call.tool === "cancel" && text("task_id") ? "Cancelled a task" : call.tool === "start_app" ? (pending ? (restart ? "Restarting app" : "Starting app") : restart ? "Restarted app" : "Started app") : agentpack[call.tool]!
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

export function machineNameMap(machines: readonly { id: string; name: string }[], localNode?: { id: string; name: string }): Map<string, string> {
  const map = new Map<string, string>()
  for (const machine of machines) map.set(machine.id, machine.name)
  if (localNode?.id && localNode.name) map.set(localNode.id, localNode.name)
  return map
}
