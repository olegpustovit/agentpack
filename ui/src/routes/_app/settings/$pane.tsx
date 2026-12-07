import { createFileRoute, redirect } from "@tanstack/react-router"
import { search } from "@/lib/search"

const anchors: Record<string, string> = { connections: "vault", diagnostics: "problems", replication: "machines", agents: "agents", omp: "omp", notifications: "notifications", sharing: "sharing" }

// Panes are sections of System; the query (Vault's sign-in return, a problem) travels with the link.
export const Route = createFileRoute("/_app/settings/$pane")({
  validateSearch: search({ issue: "text", status: "text", callback: "text", oauth_login: "text", connection: "text" }),
  beforeLoad: ({ params, search }) => {
    throw redirect({ to: "/system", hash: anchors[params.pane] ?? "settings", search, replace: true })
  },
})
