import { createFileRoute, redirect } from "@tanstack/react-router"
import { loadCrewAgents } from "@/features/crew/queries"

export const Route = createFileRoute("/")({
  beforeLoad: async ({ context }) => {
    if (!context.accountStatus.authenticated) throw redirect({ to: "/sessions" })
    const crew = await loadCrewAgents(context.queryClient)
    const active = crew.available && crew.agents.some((agent) => !agent.retired_at)
    throw redirect({ to: active ? "/agents" : "/sessions" })
  },
})
