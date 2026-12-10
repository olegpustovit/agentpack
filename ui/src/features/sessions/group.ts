import type { SessionInfo } from "@/lib/api-types"
import { LOCAL } from "@/lib/api"
import { basename, harnessName } from "@/lib/format"
import { projectDirectory } from "./git"
import { sessionGlyphState } from "./session-status"

// A session with the machine it runs on. Offline rows are last-known and stay listed.
export type PendingSession = SessionInfo & { pendingIntents?: Partial<Record<keyof SessionInfo, string>> }
export type ListedSession = PendingSession & { machine: string; machineName: string; offline: boolean }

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

const words = (text: string) => text.split(/\s+/).filter(Boolean)

// Display only: a name stays verbatim; an auto title loses its role brief, stops shouting, and drops the
// leading words its family's root already says. The full title stays in the header, tooltip and Find.
export function shortTitle(session: ListedSession, root?: ListedSession): string {
  if (session.name || !session.title) return sessionLabel(session)
  let text = session.title.replace(/…$/, "").trim()
  // "VISUAL DESIGN critic (art-director level): hierarchy…" keeps its first clause.
  const clause = text.split(/:\s| \(| — | - /)[0]!.trim()
  if (words(clause).length >= 2) text = clause
  text = text.replace(/\b[A-Z][A-Z-]{4,}(?:\s+(?:\+\s+)?[A-Z][A-Z-]{4,})+\b/g, (run) => run.toLowerCase())
  if (root) {
    const known = new Set(words(sessionLabel(root).toLowerCase()))
    const rest = words(text)
    let at = 0
    while (at < rest.length && known.has(rest[at]!.toLowerCase())) at++
    if (rest.length - at >= 2) text = rest.slice(at).join(" ")
  }
  return text.charAt(0).toUpperCase() + text.slice(1)
}


// `started` is set on exact title repeats: the start time tells them apart.
export type FamilyChat = { session: ListedSession; title: string; via?: string; started?: string }
// A chat the person started (or an agent chat whose creator is unknown) with every chat its agents started, flattened.
export type Family = { root: ListedSession; title: string; chats: FamilyChat[]; needsYou: boolean }
export type Project = { key: string; label: string; families: Family[] }

function rank(session: ListedSession): number {
  const state = sessionGlyphState(session)
  return state === "needsYou" ? 0 : state === "running" || state === "starting" ? 1 : 2
}

const newestFirst = (a: ListedSession, b: ListedSession) => (b.started_at ?? "").localeCompare(a.started_at ?? "")

function projectOf(session: ListedSession): { key: string; label: string } {
  const folder = basename(projectDirectory(session).replace(/[\\/]+$/, ""))
  const key = session.project_key
  if (key && !key.startsWith("local:") && !key.startsWith("dir:")) return { key, label: basename(key) }
  return { key: key || folder, label: folder || UNKNOWN_PROJECT }
}

function groupBy<T>(items: T[], key: (item: T) => string): Map<string, T[]> {
  const groups = new Map<string, T[]>()
  for (const item of items) groups.set(key(item), [...(groups.get(key(item)) ?? []), item])
  return groups
}

function startTime(session: ListedSession): string {
  const at = new Date(session.started_at ?? "")
  return Number.isNaN(at.getTime()) ? "" : at.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", hour12: false })
}

// Projects A–Z hold the person's chats, newest start first, so activity never moves a row.
// Agent chats with no known creator are strays, listed after the projects.
export function buildList(sessions: ListedSession[]): { projects: Project[]; strays: Family[]; families: Map<string, Family>; rootOf: Map<string, ListedSession> } {
  const byId = new Map(sessions.map((session) => [session.id, session]))
  // The chat a row folds under: a helper's parent, else the chat that made a top-level start. A top-level
  // start in another project (or whose creator is closed or not listed) stays in its own project, where people look.
  const creatorId = (session: ListedSession): string => {
    if (session.parent_id) return session.parent_id
    const origin = byId.get(session.origin_id ?? "")
    return origin && !origin.closed_at && projectOf(origin).key === projectOf(session).key ? origin.id : ""
  }
  const kids = new Map<string, ListedSession[]>()
  for (const session of sessions) {
    const creator = byId.get(creatorId(session))
    if (creator && creator !== session) kids.set(creator.id, [...(kids.get(creator.id) ?? []), session])
  }
  const seen = new Set<string>()
  const families = new Map<string, Family>()
  const rootOf = new Map<string, ListedSession>()
  const family = (root: ListedSession): Family => {
    seen.add(root.id)
    const chats: FamilyChat[] = []
    const walk = (creator: ListedSession, depth: number) => {
      for (const session of kids.get(creator.id) ?? []) {
        if (seen.has(session.id)) continue
        seen.add(session.id)
        rootOf.set(session.id, root)
        chats.push({ session, title: shortTitle(session, root), via: depth > 0 ? shortTitle(creator, root) : undefined })
        walk(session, depth + 1)
      }
    }
    walk(root, 0)
    chats.sort((a, b) => rank(a.session) - rank(b.session) || newestFirst(a.session, b.session))
    // Exact repeats are told apart by start time; repeats started in the same minute (parallel lanes) also by order.
    for (const repeats of groupBy(chats, (chat) => chat.title.toLowerCase()).values()) {
      if (repeats.length < 2) continue
      for (const same of groupBy(repeats, (chat) => startTime(chat.session)).values()) {
        same.toSorted((x, y) => newestFirst(y.session, x.session) || x.session.id.localeCompare(y.session.id)).forEach((chat, index) => {
          chat.started = [startTime(chat.session), same.length > 1 && `#${index + 1}`].filter(Boolean).join(" ") || undefined
        })
      }
    }
    const result = { root, title: shortTitle(root), chats, needsYou: [root, ...chats.map((chat) => chat.session)].some((session) => sessionGlyphState(session) === "needsYou") }
    families.set(root.id, result)
    return result
  }
  const isTop = (session: ListedSession) => !byId.has(creatorId(session)) || byId.get(creatorId(session)) === session
  const mine = sessions.filter((session) => isTop(session) && !creatorId(session) && (session.origin_id || !session.started_by?.agent)).toSorted(newestFirst).map(family)
  const strays = sessions.filter((session) => isTop(session) && !seen.has(session.id)).toSorted(newestFirst).map(family)
  // A creator loop has no top; its chats still show.
  for (const session of sessions.toSorted(newestFirst)) if (!seen.has(session.id)) strays.push(family(session))

  const projects = new Map<string, Project>()
  for (const entry of mine) {
    const { key, label } = projectOf(entry.root)
    const project = projects.get(key) ?? { key, label, families: [] }
    project.families.push(entry)
    projects.set(key, project)
  }
  return {
    projects: [...projects.values()].sort((a, b) => a.label.localeCompare(b.label, undefined, { sensitivity: "base" }) || a.key.localeCompare(b.key)),
    strays,
    families,
    rootOf,
  }
}
