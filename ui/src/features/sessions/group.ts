import type { SessionInfo } from "@/lib/api-types"
import { basename, harnessName, relativeTime } from "@/lib/format"
import { projectDirectory } from "./git"
import { isStarting, isUnread, openWaits, sessionGlyphState } from "./session-status"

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

// Row tooltip and terminal subtitle: harness, folder, machine, who started it, when.
export function sessionDetail(session: ListedSession): string {
  const actor = session.started_by
  const started = actor?.agent ? `started by ${harnessName(actor.agent)}` : actor?.user ? `started by ${actor.user} from ${actor.kind}` : undefined
  const when = lastActivity(session)
  return [
    harnessName(session.harness),
    basename(projectDirectory(session)) || UNKNOWN_PROJECT,
    session.machineName,
    started,
    when ? relativeTime(new Date(when)) : undefined,
  ]
    .filter(Boolean)
    .join(" · ")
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
// Projects merge by folder basename across machines. Two directories with one basename on one
// machine stay separate and show their parent folder.
export function groupSessions(sessions: ListedSession[], group: GroupMode): SessionGroup[] {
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
    const directory = trimSlashes(projectDirectory(anchor))
    const folder = basename(directory)
    const byMachine = group === "machine"
    const groupKey = byMachine ? `machine\0${anchor.machine}` : `project\0${folder}`
    let entry = groups.get(groupKey)
    if (!entry) {
      entry = {
        key: groupKey,
        label: byMachine ? anchor.machineName : folder || UNKNOWN_PROJECT,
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
        label: byMachine ? folder || UNKNOWN_PROJECT : anchor.machineName,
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
    [...groups.values()].map(({ heads, ...rest }) => ({ ...rest, subheads: sortByLabel([...heads.values()]) })),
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

const DAY_MS = 24 * 60 * 60 * 1000

// Idle or stopped, already read, older than a day: fold under "N older chats". Helpers, the open
// row, and keys in `keep` (expanded for this visit) stay in the list.
export function foldOlder(
  entries: { session: ListedSession; nested: boolean }[],
  now: number,
  seen: { times: Record<string, number>; openKey?: string; keep?: ReadonlySet<string> },
): { entries: { session: ListedSession; nested: boolean }[]; older: ListedSession[] } {
  const cutoff = now - DAY_MS
  const older: ListedSession[] = []
  const kept = entries.filter((entry) => {
    if (entry.nested) return true
    const session = entry.session
    const key = rowKey(session)
    if (key === seen.openKey || seen.keep?.has(key)) return true
    const state = sessionGlyphState(session)
    if (state !== "idle" && state !== "stopped") return true
    if (isUnread(session, seen.times[key] ?? seen.times[""])) return true
    const when = Date.parse(lastActivity(session) ?? "")
    if (!(when < cutoff)) return true
    older.push(session)
    return false
  })
  return { entries: kept, older }
}
