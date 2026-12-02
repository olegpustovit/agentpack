import { createFileRoute, redirect } from "@tanstack/react-router"

// Catch /library/discover, /library/package/…, /library/mcp/…, /library/agentpack/….
export const Route = createFileRoute("/_app/library/$")({
  beforeLoad: () => {
    throw redirect({ to: "/sessions", replace: true })
  },
})
