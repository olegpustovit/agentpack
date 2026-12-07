import { createFileRoute, redirect } from "@tanstack/react-router"
import { hasCrew } from "@/features/crew/store"

export const Route = createFileRoute("/")({
  beforeLoad: () => {
    throw redirect({ to: hasCrew() ? "/agents" : "/sessions" })
  },
})
