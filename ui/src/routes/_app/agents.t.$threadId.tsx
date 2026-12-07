import { createFileRoute } from "@tanstack/react-router"
import { ThreadPane } from "@/features/threads/thread-pane"
import { search } from "@/lib/search"

export const Route = createFileRoute("/_app/agents/t/$threadId")({
  validateSearch: search({ context: "text" }),
  component: () => <ThreadPane threadId={Route.useParams().threadId} />,
})
