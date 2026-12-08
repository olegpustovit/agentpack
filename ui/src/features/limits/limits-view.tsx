import { useEffect, useState } from "react"
import { useQuery, useQueryClient } from "@tanstack/react-query"
import { useEventsConnected } from "@/features/events/use-events"
import { identityQuery, nodesQuery, type Machine } from "@/features/machines/queries"
import { api, LOCAL } from "@/lib/api"
import { relativeTime } from "@/lib/format"
import { limitsQuery } from "./queries"
import { agentLimits, isWindowStale, paceText, resetText, useLimitGroups, type AgentLimit } from "./model"

// Per tab, when each peer was last asked: views showing limits share it, so moving between them asks nobody twice.
const nudged = new Map<string, number>()
const NUDGE_MS = 5 * 60_000

// Peers write their limits only after their own turns, or when asked. While limits are on screen, ask every
// online peer to read its CLIs again; a failed nudge leaves the replicated reading, which is dated.
function useLimitsNudge(machines: Machine[], minuteTick: number) {
  const queryClient = useQueryClient()
  const peers = machines.filter((machine) => machine.online && machine.id !== LOCAL).map((machine) => machine.id).join("\n")
  useEffect(() => {
    const now = Date.now()
    for (const id of peers.split("\n").filter(Boolean)) {
      if (now - (nudged.get(id) ?? -Infinity) < NUDGE_MS) continue
      nudged.set(id, now)
      api("/api/limits/refresh", { machine: id, method: "POST" }).then(
        () => queryClient.invalidateQueries({ queryKey: limitsQuery(false).queryKey }),
        () => undefined,
      )
    }
  }, [peers, queryClient, minuteTick])
}

// What is left of each agent's tightest window, and the minute it was read against.
export function useAgentLimits() {
  const { machines, groups, queries } = useLimitGroups()
  const now = useMinuteTick()
  const live = useEventsConnected()
  const limits = useQuery(limitsQuery(live))
  const identity = useQuery(identityQuery)
  const nodes = useQuery(nodesQuery(live))
  useLimitsNudge(machines, now)
  const rows = agentLimits(groups, now)
  const failed = limits.error ? limits : rows.length === 0 && (identity.error ? identity : nodes.error ? nodes : undefined)
  return {
    rows, now,
    loading: queries.firstLoadPending || (rows.length === 0 && (identity.isPending || nodes.isPending)),
    error: failed ? failed.error : null,
    retry: () => { if (failed) void failed.refetch() },
  }
}

export const LOW = 20

// When it comes back, or that the reading is old, or that this pace runs out first.
export function limitNote({ window, observed }: AgentLimit, now: number): string {
  if (!window) return ""
  const { text } = resetText(window, now)
  const reset = text.startsWith("refreshing") ? "" : text
  if (isWindowStale(window, observed, now)) return observed > 0 && now - observed > 3_600_000 ? `as of ${relativeTime(new Date(observed), now)}` : reset
  const pace = paceText(window, now)
  return pace.warn ? `${pace.text.replace("Runs", "runs")} · ${reset}` : reset
}

// One timer for the whole view: reset text is minute-granular, so per-row timers would only repeat work.
function useMinuteTick(): number {
  const [now, setNow] = useState(() => Date.now())
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), 60_000)
    return () => clearInterval(timer)
  }, [])
  return now
}
