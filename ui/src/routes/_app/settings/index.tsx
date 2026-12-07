import { createFileRoute, redirect } from "@tanstack/react-router"

// Settings are a section of System.
export const Route = createFileRoute("/_app/settings/")({
  beforeLoad: () => {
    throw redirect({ to: "/system", hash: "settings", replace: true })
  },
})
