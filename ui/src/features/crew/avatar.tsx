import type { ListedSession } from "@/features/sessions/group"
import { sessionGlyphState } from "@/features/sessions/session-status"
import { harnessName } from "@/lib/format"
import { Crew, type CrewState } from "./crew"
import { MASCOTS, useCrew } from "./store"

const DONE_MS = 60 * 60_000

function crewState(session: ListedSession): CrewState {
  const state = sessionGlyphState(session)
  if (state === "needsYou") return "needs"
  if (state === "running" || state === "starting" || state === "restarting") return "working"
  if (state === "stopped" || state === "offline") return "asleep"
  // Finished within the hour reads content; after that the chat is just idle.
  return Date.now() - Date.parse(session.last_used ?? "") < DONE_MS ? "done" : "idle"
}

/** The chat's agent: its personal agent, else the harness mascot, wearing the chat's state. */
export function Avatar({ session }: { session: ListedSession }) {
  const { agents, chats } = useCrew()
  const own = agents.find((agent) => agent.id === chats[session.id])
  const look = own ?? MASCOTS[session.harness] ?? MASCOTS.claude!
  return <Crew seed={look.seed} traits={look.traits} harness={own?.harness ?? session.harness} state={crewState(session)} size="var(--av-row)" label={own?.name ?? harnessName(session.harness)} />
}

