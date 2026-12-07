import { createFileRoute, redirect } from "@tanstack/react-router"

// Limits are a section of Usage; old links and bookmarks keep working.
export const Route = createFileRoute("/_app/usage/limits")({
  beforeLoad: () => {
    throw redirect({ to: "/usage", replace: true })
  },
})
