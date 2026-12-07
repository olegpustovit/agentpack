import type { ListedSession } from "@/features/sessions/group"
import { sessionGlyphState } from "@/features/sessions/session-status"
import { Crew, type CrewState } from "./crew"
import { useOwner } from "./store"

const DONE_MS = 60 * 60_000

function crewState(session: ListedSession): CrewState {
  const state = sessionGlyphState(session)
  if (state === "needsYou") return "needs"
  if (state === "running" || state === "starting" || state === "restarting") return "working"
  if (state === "stopped" || state === "offline") return "asleep"
  // Finished within the hour reads content; after that the chat is just idle.
  return Date.now() - Date.parse(session.last_used ?? "") < DONE_MS ? "done" : "idle"
}

/** The crew member who started the chat, wearing its state; nothing for a chat you started yourself. */
export function Avatar({ session, size = 28 }: { session: ListedSession; size?: number }) {
  const own = useOwner(session.id)
  if (!own) return null
  return <span className={size === 28 ? "flex w-10 shrink-0" : "flex shrink-0"}><Crew seed={own.seed} traits={own.traits} harness={own.harness} state={crewState(session)} size={size} label={own.name} /></span>
}

