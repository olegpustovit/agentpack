import { createFileRoute, Outlet, redirect } from "@tanstack/react-router"
import { loadCrewAgents, useHasCrew } from "@/features/crew/queries"
import { SessionList } from "@/features/sessions/session-list"
import { ListDetail } from "@/features/shell/list-detail"
import { ThreadList } from "@/features/threads/thread-list"

export const Route = createFileRoute("/_app/agents")({
  // Older gateway (404) hides Agents completely; with no agents only the crew pages exist.
  beforeLoad: async ({ context, location }) => {
    const crew = await loadCrewAgents(context.queryClient)
    if (!crew.available) throw redirect({ to: "/sessions" })
    const active = crew.agents.some((agent) => !agent.retired_at)
    if (!active && !location.pathname.startsWith("/agents/crew")) throw redirect({ to: "/sessions" })
  },
  component: Agents,
})

function Agents() {
  const crew = useHasCrew()
  return <ListDetail list={crew ? <ThreadList /> : <SessionList />}><Outlet /></ListDetail>
}
