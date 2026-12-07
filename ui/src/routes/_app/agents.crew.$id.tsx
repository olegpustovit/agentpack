import { createFileRoute } from "@tanstack/react-router"
import { AgentPage } from "@/features/crew/agent-page"
import { AgentBuilder } from "@/features/crew/builder"
import { search } from "@/lib/search"

// "new" is the empty builder; an agent opens as its page, and ?edit=1 as the builder.
export const Route = createFileRoute("/_app/agents/crew/$id")({ validateSearch: search({ edit: "flag" }), component: Agent })

function Agent() {
  const { id } = Route.useParams()
  const { edit } = Route.useSearch()
  if (id === "new") return <AgentBuilder key={id} />
  return edit ? <AgentBuilder key={id} id={id} /> : <AgentPage key={id} id={id} />
}
