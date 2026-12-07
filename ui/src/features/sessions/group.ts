import type { ProjectCheckout, SessionInfo } from "@/lib/api-types"
import { LOCAL } from "@/lib/api"
import { basename, harnessName } from "@/lib/format"
import { projectDirectory } from "./git"
import { isStarting, openWaits } from "./session-status"

export type GroupMode = "machine" | "project"

// A session with the machine it runs on. Offline rows are last-known and stay listed.
export type ListedSession = SessionInfo & { machine: string; machineName: string; offline: boolean }

export type SessionSubhead = {
  key: string
  label: string
  // The one folder on one machine this subhead lists, so New session can start there.
  machine: string
  directory: string
  offline: boolean
  // Parent folder, shown dim only when another directory on the same machine has the same basename.
  parent: string | null
  machineName?: string
  main?: string
  sessions: ListedSession[]
}

export type SessionGroup = {
  key: string
  label: string
  // Only meaningful in machine mode, where a group is one machine.
  offline: boolean
  subheads: SessionSubhead[]
}

export function rowKey(session: ListedSession): string {
  return `${session.machine}:${session.id}`
}

// An unnamed terminal says what it is, so it never reads like a chat with that agent.
export function sessionLabel(session: ListedSession): string {
  return session.name || session.title || (session.transport === "acp" ? harnessName(session.harness) : `Terminal · ${harnessName(session.harness)}`)
}

// When the row last changed: conversation activity, else the launch.
export function lastActivity(session: ListedSession): string | undefined {
  return session.last_event_at ?? session.last_used ?? session.started_at
}

const UNKNOWN_PROJECT = "Unknown project"

// Toolbar subtitle: project, and the machine when it is not this gateway.
export function sessionSubtitle(session: ListedSession): string {
  const project = basename(projectDirectory(session)) || UNKNOWN_PROJECT
  const machine = session.machine !== LOCAL ? session.machineName : undefined
  return [project, machine].filter(Boolean).join(" · ")
}

// Group header: project first (keeps space); machine only when it is not local.
export function headerLabel(project: string, machineName: string, machineId: string): { primary: string; secondary?: string } {
  const folder = project || UNKNOWN_PROJECT
  if (machineId === LOCAL) return { primary: folder }
  return { primary: folder, secondary: machineName }
}

// What the filter field matches: everything the row and its tooltip show.
export function matchesSession(session: ListedSession, query: string): boolean {
  const needle = query.trim().toLowerCase()
  return !needle || [session.name, session.title, harnessName(session.harness), session.harness, session.mode, session.directory, session.machineName].some((part) => part?.toLowerCase().includes(needle))
}

// A trailing separator would otherwise make "/a/x/" and "/a/x" two folders.
function trimSlashes(path: string): string {
  return path.replace(/[\\/]+$/, "")
}

function parentName(directory: string): string {
  const parts = directory.split(/[\\/]/)
  return parts[parts.length - 2] ?? ""
}

function sortByLabel<T extends { label: string; key: string }>(items: T[]): T[] {
  return items.sort((a, b) => a.label.localeCompare(b.label) || a.key.localeCompare(b.key))
}

// Machine mode: machine → project → session. Project mode: project → machine → session.
// Keyed projects keep a subhead for each checkout. Older rows still group by folder basename.
export function groupSessions(sessions: ListedSession[], group: GroupMode, checkouts?: ReadonlyMap<string, ProjectCheckout>): SessionGroup[] {
  // A helper chat is placed with the chat that started it, whatever its own folder or machine.
  const byId = new Map(sessions.map((session) => [session.id, session]))
  const anchorOf = (session: ListedSession) => {
    const seen = new Set<string>()
    let anchor = session
    for (let parent = byId.get(anchor.parent_id ?? ""); parent && !seen.has(parent.id); parent = byId.get(anchor.parent_id ?? "")) {
      seen.add(anchor.id)
      anchor = parent
    }
    return anchor
  }
  const directoriesByFolder = new Map<string, Set<string>>()
  for (const session of sessions.map(anchorOf)) {
    const directory = trimSlashes(projectDirectory(session))
    const key = `${session.machine}\0${basename(directory)}`
    directoriesByFolder.set(key, (directoriesByFolder.get(key) ?? new Set<string>()).add(directory))
  }

  type Pending = Omit<SessionGroup, "subheads"> & { heads: Map<string, SessionSubhead> }
  const groups = new Map<string, Pending>()
  for (const session of sessions) {
    const anchor = anchorOf(session)
    const key = anchor.project_key
    const checkout = key && checkouts?.get(anchor.machine + "\0" + trimSlashes(anchor.directory))
    const mainDirectory = trimSlashes((checkout && checkout.kind === "worktree" && checkout.main) || projectDirectory(anchor))
    const directory = anchor.project_key ? trimSlashes(anchor.directory) : mainDirectory
    const folder = basename(mainDirectory)
    const main = directory === mainDirectory ? undefined : mainDirectory
    const projectLabel = key && !key.startsWith("local:") && !key.startsWith("dir:") ? basename(key) : folder
    const byMachine = group === "machine"
    const groupKey = byMachine ? `machine\0${anchor.machine}` : `project\0${key || folder}`
    let entry = groups.get(groupKey)
    if (!entry) {
      entry = {
        key: groupKey,
        label: byMachine ? anchor.machineName : projectLabel || UNKNOWN_PROJECT,
        offline: anchor.offline,
        heads: new Map(),
      }
      groups.set(groupKey, entry)
    }

    const headKey = `${anchor.machine}\0${directory}`
    let head = entry.heads.get(headKey)
    if (!head) {
      const shared = (directoriesByFolder.get(`${anchor.machine}\0${folder}`)?.size ?? 0) > 1
      head = {
        key: headKey,
        label: main ? (folder || UNKNOWN_PROJECT) + " › " + ((checkout && checkout.branch) || basename(directory))
          : byMachine || key ? folder || UNKNOWN_PROJECT : anchor.machineName,
        ...(key && { machineName: anchor.machineName }),
        ...(main && { main }),
        parent: shared ? parentName(directory) : null,
        machine: anchor.machine,
        directory,
        offline: anchor.offline,
        sessions: [],
      }
      entry.heads.set(headKey, head)
    }
    head.sessions.push(session)
  }

  return sortByLabel(
    [...groups.values()].map(({ heads, ...rest }) => ({ ...rest, subheads: [...heads.values()].sort((a, b) => {
      if (!a.machineName && !b.machineName) return a.label.localeCompare(b.label) || a.key.localeCompare(b.key)
      const aBase = a.main ? basename(a.main) : a.label
      const bBase = b.main ? basename(b.main) : b.label
      return aBase.localeCompare(bBase) || (a.main ?? a.directory).localeCompare(b.main ?? b.directory)
        || a.machine.localeCompare(b.machine) || Number(Boolean(a.main)) - Number(Boolean(b.main))
        || a.label.localeCompare(b.label) || a.key.localeCompare(b.key)
    }) })),
  )
}

// The tree lists a helper chat only while it is active: starting, working, asking, restarting, or idle
// with its own background work, or while a parent still waits on its reply, even stopped, so a helper
// that died mid-task stays findable under its parent. The parent's reply wait spans the helper's idle
// gaps between turns, so the row does not flicker; a finished helper stays reachable from the parent's
// helper card. Live subagents are those not idle (finished).
export function treeSessions(sessions: ListedSession[]): ListedSession[] {
  const byId = new Map(sessions.map((session) => [session.id, session]))
  return sessions.flatMap((session) => {
    const subagents = session.subagents?.filter((subagent) => subagent.state !== "idle")
    const row = subagents?.length === session.subagents?.length ? session : { ...session, subagents }
    if (!session.parent_id) return [row]
    const live = !session.archived_at && !session.ended_at && (session.state.running || session.state.restarting)
    const parent = byId.get(session.parent_id)
    const awaited = parent ? openWaits(parent).some((item) => item.kind === "reply" && item.peer === session.id) : false
    const active = isStarting(session) || (awaited && !session.archived_at) || (live && (session.conversation_state !== "idle" || openWaits(session).length > 0))
    return active ? [row] : []
  })
}

// A build's live helpers: its running subagents plus its active helper chats. `rows` is treeSessions output.
export function helperCount(session: ListedSession, rows: ListedSession[]): number {
  return (session.subagents?.length ?? 0) + rows.filter((row) => row.parent_id === session.id).length
}

// Helper chats follow the chat whose agent started them, when both are in the list.
export function nestHelpers(sessions: ListedSession[]): { session: ListedSession; nested: boolean }[] {
  const listed = new Set(sessions.map((session) => session.id))
  const children = new Map<string, ListedSession[]>()
  for (const session of sessions) {
    if (session.parent_id && listed.has(session.parent_id)) children.set(session.parent_id, [...(children.get(session.parent_id) ?? []), session])
  }
  const out: { session: ListedSession; nested: boolean }[] = []
  const visit = (session: ListedSession, nested: boolean) => {
    out.push({ session, nested })
    for (const child of children.get(session.id) ?? []) visit(child, true)
  }
  for (const session of sessions) if (!session.parent_id || !listed.has(session.parent_id)) visit(session, false)
  // A parent loop has no root; its rows still show.
  const shown = new Set(out.map((entry) => entry.session))
  for (const session of sessions) if (!shown.has(session)) out.push({ session, nested: false })
  return out
}
