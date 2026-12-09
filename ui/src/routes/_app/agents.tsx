import { createFileRoute, Navigate, Outlet, useRouterState } from "@tanstack/react-router"
import { LoadError, RowSkeleton } from "@/components/kit/feedback"
import { useCrewAgents } from "@/features/crew/queries"
import { SessionList } from "@/features/sessions/session-list"
import { ListDetail } from "@/features/shell/list-detail"
import { ThreadList } from "@/features/threads/thread-list"

export const Route = createFileRoute("/_app/agents")({ component: Agents })

function Agents() {
  const crew = useCrewAgents()
  const crewPage = useRouterState({ select: (state) => state.location.pathname.startsWith("/agents/crew") })
  if (!crew.data) {
    return <ListDetail list={crew.error ? (
      <LoadError what="agents" error={crew.error} retry={() => void crew.refetch()} />
    ) : <RowSkeleton className="mx-(--margin)" />}><Outlet /></ListDetail>
  }
  // Older gateways hide Agents. The Crew page can still create an account's first agent.
  if (!crew.available || (!crew.agents.length && !crewPage)) return <Navigate to="/sessions" replace />
  return <ListDetail list={crew.agents.length ? <ThreadList /> : <SessionList />}><Outlet /></ListDetail>
}
