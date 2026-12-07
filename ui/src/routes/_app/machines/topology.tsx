import { createFileRoute, redirect } from "@tanstack/react-router"

// Machines are a section of System.
export const Route = createFileRoute("/_app/machines/topology")({
  beforeLoad: () => {
    throw redirect({ to: "/system", hash: "machines", replace: true })
  },
})
