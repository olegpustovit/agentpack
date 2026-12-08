import { forgetQueries } from "@/lib/persist"
import { useQueryClient } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"
import { replicationQuery } from "@/features/sessions/package-queries"
import { nodesQuery } from "@/features/machines/queries"
import { sessionsQuery } from "@/features/sessions/queries"
import { terminalPool } from "@/features/terminal/pool"
import { api, ApiError, errorText } from "@/lib/api"
import type { Settings } from "@/lib/api-types"
import { useIntent } from "@/lib/intent"
import { hud } from "@/lib/hud"
import { settingsQuery } from "./queries"

type Peer = { id: string; name: string }

// Every gateway command reports once through the Hud: success, or failure with Retry.
export function useGatewayActions() {
  const queryClient = useQueryClient()
  const navigate = useNavigate()

  const sharing = useIntent({
    scope: { id: "tailscale-sharing" },
    request: (enabled: boolean) => api("/api/settings/sharing", { body: { enabled } }),
    accepted: () => {
      hud.success("Sharing change applies within five seconds. Local CLI sessions keep running.")
      void queryClient.invalidateQueries({ queryKey: nodesQuery(false).queryKey })
      return queryClient.invalidateQueries({ queryKey: settingsQuery.queryKey })
    },
    failed: (error, enabled, retry) =>
      hud.error(`Couldn't turn sharing ${enabled ? "on" : "off"}: ${errorText(error)}`, retry, error),
  })

  const refreshReplication = () => queryClient.invalidateQueries({ queryKey: replicationQuery.queryKey })

  const enroll = useIntent({
    request: (peer: Peer) => api("/api/library/replication/peers", { body: { peer: peer.id } }),
    accepted: () => {
      hud.success("Enrolled. The other machine must enroll this gateway too.")
      return refreshReplication()
    },
    failed: (error, peer, retry) => hud.error(`Couldn't enroll ${peer.name}: ${errorText(error)}`, retry, error),
  })

  const sync = useIntent({
    request: (peer: Peer) => api("/api/library/replication/sync", { body: { peer: peer.id } }),
    accepted: (_result, peer) => {
      hud.success(`Sync requested with ${peer.name}.`)
      void refreshReplication()
    },
    failed: (error, peer, retry) => hud.error(`Couldn't sync ${peer.name}: ${errorText(error)}`, retry, error),
  })

  const remove = useIntent({
    request: (peer: Peer) => api(`/api/library/replication/peers/${encodeURIComponent(peer.id)}`, { method: "DELETE" }),
    accepted: () => {
      hud.success("Enrollment removed.")
      return refreshReplication()
    },
    failed: (error, peer, retry) => hud.error(`Couldn't remove ${peer.name}: ${errorText(error)}`, retry, error),
  })

  const stopAgents = useIntent({
    request: () => api<{ skipped?: number }>("/api/node/stop-agents", { method: "POST" }),
    accepted: ({ skipped = 0 }) => {
      hud.success(
        skipped
          ? `Stopped local agents; ${skipped} ACP session${skipped === 1 ? "" : "s"} owned by another device remain${skipped === 1 ? "s" : ""} running.`
          : "Agents on the gateway machine have been stopped.",
      )
      void queryClient.invalidateQueries({ queryKey: sessionsQuery(false).queryKey })
    },
    failed: (error, _, retry) => hud.error(`Couldn't stop the agents on the gateway machine: ${errorText(error)}`, retry, error),
  })

  const stopGateway = useIntent({
    request: () => {
      // The gateway drops every socket when it stops; close ours first so nothing reconnects to it.
      terminalPool.disposeAll()
      return api("/api/node/stop", { method: "POST" })
    },
    accepted: () => {
      queryClient.setQueryData<Settings>(settingsQuery.queryKey, (old) => old && { ...old, running: false })
      hud.success(
        "Gateway stopped. CLI sessions keep running. Run ap gateway start on the gateway machine to reconnect.",
      )
    },
    failed: (error, _, retry) => hud.error(`Couldn't stop the gateway: ${errorText(error)}`, retry, error),
  })

  const signOut = useIntent({
    accepted: () => {
      terminalPool.disposeAll()
      queryClient.clear()
      forgetQueries()
      void navigate({ to: "/login" })
    },
    request: (scope: "current" | "all") => {
      return api(scope === "all" ? "/api/logout-all" : "/api/logout", { method: "POST" })
    },
    // A 401 means the session already ended; the unauthorized handler has sent the user to /login.
    failed: (error, _scope, retry) => {
      if (!(error instanceof ApiError && error.status === 401)) {
        hud.error(`Couldn't sign out: ${errorText(error)}`, retry, error)
      }
    },
  })

  return { sharing, enroll, sync, remove, stopAgents, stopGateway, signOut }
}
