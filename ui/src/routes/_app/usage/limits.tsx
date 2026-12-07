import { createFileRoute, redirect } from "@tanstack/react-router"

// Limits are part of Usage.
export const Route = createFileRoute("/_app/usage/limits")({
  beforeLoad: () => {
    throw redirect({ to: "/system", hash: "usage", replace: true })
  },
})
