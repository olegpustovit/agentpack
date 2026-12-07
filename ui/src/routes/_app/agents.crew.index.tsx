import { createFileRoute } from "@tanstack/react-router"
import { CrewSheet } from "@/features/crew/sheet"

export const Route = createFileRoute("/_app/agents/crew/")({ component: CrewSheet })
