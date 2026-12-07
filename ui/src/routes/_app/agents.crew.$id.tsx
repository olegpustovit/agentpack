import { createFileRoute } from "@tanstack/react-router"
import { AgentBuilder } from "@/features/crew/builder"

// "new" is the empty builder.
export const Route = createFileRoute("/_app/agents/crew/$id")({ component: Builder })

function Builder() {
  const { id } = Route.useParams()
  return <AgentBuilder key={id} id={id === "new" ? undefined : id} />
}
