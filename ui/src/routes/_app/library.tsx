import { createFileRoute, redirect } from "@tanstack/react-router"

// Old Library URLs redirect to Sessions; package management lives on the project page.
export const Route = createFileRoute("/_app/library")({
  beforeLoad: () => {
    throw redirect({ to: "/sessions", replace: true })
  },
})
