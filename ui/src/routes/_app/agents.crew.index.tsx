import { createFileRoute } from "@tanstack/react-router"
import { CrewSheet } from "@/features/crew/sheet"
import { search } from "@/lib/search"

export const Route = createFileRoute("/_app/agents/crew/")({
  // The agent being created, highlighted in the list.
  validateSearch: search({ saved: "text" }),
  component: () => <CrewSheet saved={Route.useSearch().saved} />,
})
