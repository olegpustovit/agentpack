import { createFileRoute } from "@tanstack/react-router"
import { AgentPage } from "@/features/crew/agent-page"
import { AgentBuilder, NewAgent } from "@/features/crew/builder"
import { search } from "@/lib/search"

// "new" is the one-box create; an agent opens as its page, and ?edit=1 as the builder.
export const Route = createFileRoute("/_app/agents/crew/$id")({ validateSearch: search({ edit: "flag", oauth_login: "text" }), component: Agent })

function Agent() {
  const { id } = Route.useParams()
  const { edit, oauth_login: login } = Route.useSearch()
  if (id === "new") return <NewAgent />
  return edit ? <AgentBuilder key={id} id={id} /> : <AgentPage key={id} id={id} login={login} />
}
