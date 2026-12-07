import { createFileRoute, redirect } from "@tanstack/react-router"

// Usage is a section of System.
export const Route = createFileRoute("/_app/usage/")({
  beforeLoad: () => {
    throw redirect({ to: "/system", hash: "usage", replace: true })
  },
})
