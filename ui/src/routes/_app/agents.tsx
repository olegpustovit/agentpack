import { useEffect } from "react"
import { createFileRoute, Navigate, Outlet, useRouter, useRouterState } from "@tanstack/react-router"
import { Banner, RowSkeleton } from "@/components/kit/feedback"
import { Button } from "@/components/ui/button"
import { useCrewAgents } from "@/features/crew/queries"
import { SessionList } from "@/features/sessions/session-list"
import { ListDetail } from "@/features/shell/list-detail"
import { ThreadList } from "@/features/threads/thread-list"
import { errorText, traceOf } from "@/lib/api"

export const Route = createFileRoute("/_app/agents")({ component: Agents })

function Agents() {
  const crew = useCrewAgents()
  const router = useRouter()
  useEffect(() => {
    void router.preloadRoute({ to: "/agents/t/$threadId", params: { threadId: "preload" } })
    void router.preloadRoute({ to: "/agents/crew/$id", params: { id: "new" } })
  }, [router])
  const crewPage = useRouterState({ select: (state) => state.location.pathname.startsWith("/agents/crew") })
  if (!crew.data) {
    const trace = traceOf(crew.error)
    return <ListDetail list={crew.error ? (
      <Banner tone="danger" action={<Button variant="ghost" onClick={() => void crew.refetch()}>Retry</Button>}>
        {"Couldn't load agents: " + errorText(crew.error)}{trace && <> · Trace <code>{trace}</code></>}
      </Banner>
    ) : <RowSkeleton className="mx-(--margin)" />}><Outlet /></ListDetail>
  }
  // Older gateways hide Agents. The Crew page can still create an account's first agent.
  if (!crew.available || (!crew.agents.length && !crewPage)) return <Navigate to="/sessions" replace />
  return <ListDetail list={crew.agents.length ? <ThreadList /> : <SessionList />}><Outlet /></ListDetail>
}
