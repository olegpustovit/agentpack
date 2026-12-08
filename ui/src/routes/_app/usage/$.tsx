import { createFileRoute, redirect } from "@tanstack/react-router"

// Old /usage/limits and drill-down links open Usage.
export const Route = createFileRoute("/_app/usage/$")({
  beforeLoad: () => {
    throw redirect({ to: "/system", hash: "usage", replace: true })
  },
})
