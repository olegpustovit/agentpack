import { Link } from "@tanstack/react-router"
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

/** Your agents above the chat list: pick one to start a chat with it. */
export function CrewRow() {
  const { agents } = useCrew()
  return (
    <nav aria-label="Your agents" className="flex shrink-0 flex-wrap items-center gap-(--s1) px-(--s5) pb-(--s2) max-[760px]:px-(--margin)">
      {agents.map((agent) => (
        <Link key={agent.id} to="/sessions" search={{ new: "1", with: agent.id }} aria-label={`New chat with ${agent.name}`} title={agent.name}
          className="grid h-(--ctl) min-w-(--ctl) place-items-center hover:bg-(--press) focus-visible:bg-(--press)">
          <Crew seed={agent.seed} traits={agent.traits} harness={agent.harness} size={28} />
        </Link>
      ))}
      <Link to="/agents/$id" params={{ id: "new" }} className="ms-(--s2) inline-flex h-(--ctl) items-center text-(length:--t-meta) text-(--text2) underline-offset-4 hover:text-(--text) hover:underline">New agent</Link>
    </nav>
  )
}
