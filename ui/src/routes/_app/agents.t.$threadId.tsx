import { createFileRoute } from "@tanstack/react-router"
import { ThreadPane } from "@/features/threads/thread-pane"

export const Route = createFileRoute("/_app/agents/t/$threadId")({ component: () => <ThreadPane threadId={Route.useParams().threadId} /> })
