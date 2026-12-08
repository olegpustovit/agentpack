import { useSyncExternalStore } from "react"
import type { SessionInfo, WaitItem } from "@/lib/api-types"
import { lastActivity, rowKey, type ListedSession } from "./group"

// A chat "+" just started: the gateway answered and the agent is still coming up.
export function isStarting(session: Pick<ListedSession, "conversation_state" | "ended_at">): boolean {
  return session.conversation_state === "starting" && !session.ended_at
}

// The one chat lifecycle every surface reads (ui/STATES.md). "stopped" is never shown as such:
// to the person a stopped chat is idle, and its next message resumes it.
type ChatLifecycle = "readOnly" | "starting" | "live" | "stopped"
export function chatLifecycle(info: Pick<SessionInfo, "conversation_state" | "ended_at" | "state"> | undefined, readOnly: boolean): ChatLifecycle {
  if (readOnly) return "readOnly"
  if (info && isStarting(info)) return "starting"
  return info?.state.running ? "live" : "stopped"
}

// A wake-up may fire this late (internal/acp wakeGrace); `until` includes it.
const WAKE_GRACE_MS = 2 * 60_000

// Background work the chat will wake for and that has not passed its deadline.
export function openWaits(session: Pick<ListedSession, "waiting">, now = Date.now()): WaitItem[] {
  return (session.waiting ?? []).filter((item) => !item.until || item.until > now)
}

// The row's reason for waiting: work still running first, then an asked chat, then a timer.
export function waitingWord(items: WaitItem[], now = Date.now()): string | undefined {
  const running = items.filter((item) => item.kind !== "reply" && item.kind !== "wake").length
  if (running) return `${running} running`
  if (items.some((item) => item.kind === "reply")) return "Awaits reply"
  const wake = items.find((item) => item.kind === "wake")
  if (!wake?.until) return undefined
  const minutes = Math.max(0, Math.round((wake.until - WAKE_GRACE_MS - now) / 60_000))
  return minutes ? `Wakes in ${minutes} m` : "Wakes soon"
}

// What the chat waits for, as nouns ("2 background tasks · a reply from X"), for Home and the chat.
export function waitingDetail(items: WaitItem[], chatName: (id: string) => string | undefined, now = Date.now()): string {
  const parts: string[] = []
  const running = items.filter((item) => item.kind !== "reply" && item.kind !== "wake").length
  if (running) parts.push(running === 1 ? "1 background task" : `${running} background tasks`)
  for (const item of items) {
    if (item.kind === "reply") parts.push(`a reply from ${(item.peer && chatName(item.peer)) || "another chat"}`)
  }
  const wake = waitingWord(items.filter((item) => item.kind === "wake"), now)
  if (wake) parts.push(wake === "Wakes soon" ? "a wake-up soon" : `a wake-up ${wake.slice("Wakes ".length)}`)
  return parts.join(" · ")
}

export function sessionGlyphState(session: ListedSession): "running" | "stopped" | "idle" | "waiting" | "restarting" | "offline" | "needsYou" | "starting" {
  if (session.closed_at || session.archived_at) return "stopped"
  if (session.offline) return "offline"
  if (isStarting(session)) return "starting"
  // A stopped chat is idle: its next message resumes it. A stale needs_you on it can't be answered any more.
  if (session.transport === "acp" && (session.ended_at || (!session.state.running && !session.state.restarting))) return "idle"
  if (session.ended_at || (!session.state.running && !session.state.restarting)) return "stopped"
  if (session.conversation_state === "needs_you") return "needsYou"
  if (session.conversation_state === "idle" && session.state.running) return openWaits(session).length ? "waiting" : "idle"
  if (session.conversation_state === "working" && session.state.running) return "running"
  if (session.state.restarting) return "restarting"
  // A terminal whose agent reports no state (no hooks for its harness) is open, not working.
  if (session.state.running) return session.transport === "acp" ? "running" : "idle"
  return "stopped"
}

export type GlyphState = ReturnType<typeof sessionGlyphState>

export function sessionStatusWord(session: ListedSession, stopping: boolean): string | undefined {
  // History is one list: where its rows are stored is not the person's concern.
  if (session.archived_at) return "Read-only"
  if (session.closed_at) return "Closed"
  if (session.offline) return "Offline"
  if (stopping) return undefined
  if (isStarting(session)) return undefined
  if (session.state.restarting) return undefined
  if (session.transport === "acp" && (session.ended_at || !session.state.running)) return undefined
  if (session.ended_at || !session.state.running) return session.conversation_state === "needs_you" ? "Exited · request expired" : "Exited"
  if (session.conversation_state === "needs_you") return "Needs you"
  if (session.state.running) return undefined
  return "Exited"
}

// ⌘⇧J: the session after the open one that waits on you, in list order, wrapping around.
export function nextNeedsYou(sessions: ListedSession[], openKey: string | undefined): ListedSession | undefined {
  const waiting = sessions.filter((session) => sessionGlyphState(session) === "needsYou")
  const at = waiting.findIndex((session) => rowKey(session) === openKey)
  return waiting[(at + 1) % waiting.length]
}

// Idle chat with activity newer than the last time this browser opened it (or the first-visit baseline).
export function isUnread(session: ListedSession, seenAt: number | undefined): boolean {
  const when = lastActivity(session)
  // A terminal without reported state has no turns to finish, so it is never unread.
  if (sessionGlyphState(session) !== "idle" || !when || !session.conversation_state) return false
  const used = Date.parse(when)
  return !Number.isNaN(used) && (seenAt === undefined || used > seenAt)
}

const SEEN_KEY = "agentpack.sessions.seen"
const seenListeners = new Set<() => void>()
let seen: Record<string, number> | undefined

function subscribeSeen(listener: () => void) {
  seenListeners.add(listener)
  return () => { seenListeners.delete(listener) }
}

function getSeen() {
  return seen ??= loadSeen()
}

export function useSeen() {
  return useSyncExternalStore(subscribeSeen, getSeen)
}

export function markSeen(key: string, activity: string | undefined) {
  const current = getSeen()
  const at = Math.max(Date.now(), activity ? Date.parse(activity) || 0 : 0)
  if ((current[key] ?? 0) >= at) return
  seen = { ...current, [key]: at }
  saveSeen(seen)
  for (const listener of seenListeners) listener()
}

// Per-viewer convenience: storage may be blocked, so every access falls back to nothing.
function loadSeen(): Record<string, number> {
  try {
    const stored = localStorage.getItem(SEEN_KEY)
    // First visit: rows never opened count as seen now, so old history isn't all "unread".
    if (stored === null) {
      const baseline = { "": Date.now() }
      saveSeen(baseline)
      return baseline
    }
    const value: unknown = JSON.parse(stored)
    return value && typeof value === "object" ? (value as Record<string, number>) : {}
  } catch {
    return {}
  }
}

function saveSeen(seen: Record<string, number>) {
  try {
    localStorage.setItem(SEEN_KEY, JSON.stringify(seen))
  } catch {
    // Unread markers just reset on reload.
  }
}
