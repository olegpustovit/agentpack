import { Link } from "@tanstack/react-router"
import { useBuildOrigin } from "./queries"

/** On a build an agent started: who, and the thread it came from. */
export function FromThread({ sessionId }: { sessionId: string }) {
  const { thread, agent } = useBuildOrigin(sessionId)
  if (!thread || !agent) return null
  return (
    <Link to="/agents/t/$threadId" params={{ threadId: thread.id }} className="min-w-0 truncate text-(length:--t-meta) font-bold hover:bg-(--press) max-[760px]:leading-8">
      from {agent.name} · {thread.title}
    </Link>
  )
}
