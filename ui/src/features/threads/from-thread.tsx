import { Link } from "@tanstack/react-router"
import { useCrew } from "@/features/crew/store"
import { buildIds, useThreads } from "./store"

/** On a build an agent started: who, and the thread it came from. The avatar beside it is already theirs. */
export function FromThread({ sessionId }: { sessionId: string }) {
  const thread = useThreads().find((row) => buildIds(row).includes(sessionId))
  const { agents, chats } = useCrew()
  const agent = agents.find((row) => row.id === chats[sessionId])
  if (!thread || !agent) return null
  return (
    <Link to="/agents/t/$threadId" params={{ threadId: thread.id }} className="min-w-0 truncate text-(length:--t-meta) font-bold hover:bg-(--press) max-[760px]:leading-8">
      from {agent.name} · {thread.title}
    </Link>
  )
}
