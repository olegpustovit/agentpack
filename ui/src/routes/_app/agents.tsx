import { createFileRoute, Outlet, redirect } from "@tanstack/react-router"
import { SessionList } from "@/features/sessions/session-list"
import { ListDetail } from "@/features/shell/list-detail"
import { hasCrew, useCrew } from "@/features/crew/store"
import { ThreadList } from "@/features/threads/thread-list"

export const Route = createFileRoute("/_app/agents")({
  // With no agents only the crew pages exist.
  beforeLoad: ({ location }) => {
    if (!hasCrew() && !location.pathname.startsWith("/agents/crew")) throw redirect({ to: "/sessions" })
  },
  component: Agents,
})

function Agents() {
  const crew = useCrew().agents.length > 0
  return <ListDetail list={crew ? <ThreadList /> : <SessionList />}><Outlet /></ListDetail>
}
