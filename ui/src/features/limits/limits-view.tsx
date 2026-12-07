import { useEffect, useState } from "react"
import { useQueryClient } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import type { Machine } from "@/features/machines/queries"
import { api, LOCAL } from "@/lib/api"
import { harnessName, relativeTime } from "@/lib/format"
import { cn } from "@/lib/utils"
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

// What is left of each agent's tightest window. The tightest of all is the page's one big number.
export function LimitsSection({ quiet }: { quiet: boolean }) {
  const { machines, groups } = useLimitGroups()
  const now = useMinuteTick()
  useLimitsNudge(machines, now)
  const rows = agentLimits(groups, now)
  const known = rows.filter((row) => row.left !== undefined).sort((a, b) => a.left! - b.left!)
  if (rows.length === 0) return null
  const [first, ...rest] = known
  return (
    <ul aria-label="Limits" className="mt-6">
      {first && (
        <li data-provider={first.provider} className={cn("mb-(--s3)", !quiet && first.left! < LOW && "-mx-(--s4) bg-(--signal) p-(--s4) text-(--on-signal)")}>
          <p className="flex flex-wrap items-baseline gap-x-(--s4)">
            <span className="text-[168px] leading-[0.95] font-[650] tracking-[-0.05em] tabular-nums max-[760px]:text-[112px]">{`${Math.round(first.left!)}%`}</span>
            <span className="text-(length:--t-head) font-semibold">{`left on ${harnessName(first.provider)}`}</span>
          </p>
          {note(first, now) && <p className="text-(length:--t-meta) first-letter:uppercase">{note(first, now)}</p>}
        </li>
      )}
      {[...rest, ...rows.filter((row) => row.left === undefined)].map((row) => (
        <li key={row.provider} data-provider={row.provider} className="flex min-h-11 items-center gap-(--s4) text-[18px]">
          <span className="min-w-0 flex-1 truncate">{harnessName(row.provider)}</span>
          {row.left === undefined ? (
            <Link to="/system" hash="vault" className="inline-flex min-h-11 items-center font-semibold underline decoration-2 underline-offset-4">Sign in</Link>
          ) : (
            <span className={cn("tabular-nums", row.left < LOW ? "font-semibold" : "text-(--text2)")}>{`${Math.round(row.left)}% left`}</span>
          )}
        </li>
      ))}
    </ul>
  )
}

const LOW = 20

// When it comes back, or that the reading is old, or that this pace runs out first.
function note({ window, observed }: AgentLimit, now: number): string {
  if (!window) return ""
  const { text } = resetText(window, now)
  const reset = text.startsWith("refreshing") ? "" : text
  if (isWindowStale(window, observed, now)) return observed > 0 && now - observed > 3_600_000 ? `As of ${relativeTime(new Date(observed), now)}` : reset
  const pace = paceText(window, now)
  return pace.warn ? `${pace.text} · ${reset}` : reset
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
