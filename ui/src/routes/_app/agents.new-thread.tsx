import { createFileRoute } from "@tanstack/react-router"
import { NewThread } from "@/features/threads/new-thread"
import { search } from "@/lib/search"

export const Route = createFileRoute("/_app/agents/new-thread")({
  // The agent to start with, from the crew list.
  validateSearch: search({ with: "text" }),
  component: () => <NewThread first={Route.useSearch().with} />,
})
