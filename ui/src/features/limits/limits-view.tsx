import { useEffect, useState } from "react"
import { useQueryClient } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { Meter, Section } from "@/components/kit/data"
import { AgentTile } from "@/components/kit/agent-tile"
import type { Machine } from "@/features/machines/queries"
import { api, LOCAL } from "@/lib/api"
import { harnessName, relativeTime } from "@/lib/format"
import { cn } from "@/lib/utils"
import { limitsQuery } from "./queries"
import { absoluteResetTime, agentLimits, isWindowStale, paceText, resetText, useLimitGroups, type AgentLimit } from "./model"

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

// One row per agent: what is left of its tightest window, from the newest reading on any machine.
// Shown at the top of Usage; nothing at all until an agent has a reading.
export function LimitsSection() {
  const { machines, groups } = useLimitGroups()
  const now = useMinuteTick()
  useLimitsNudge(machines, now)
  const rows = agentLimits(groups, now)
  if (rows.length === 0) return null
  return (
    <Section title="Limits" className="mb-(--s7) border-t-0 pt-0">
      <ul aria-label="Limits" className="grid gap-x-(--s7) min-[1100px]:grid-cols-2">
        {rows.map((row) => <LimitRow key={row.provider} row={row} now={now} />)}
      </ul>
    </Section>
  )
}

function LimitRow({ row, now }: { row: AgentLimit; now: number }) {
  const name = harnessName(row.provider)
  const { window } = row
  let note = ""
  let warn = false
  if (window && row.left !== undefined) {
    const reset = resetText(window, now).text
    if (isWindowStale(window, row.observed, now)) note = row.observed > 0 ? `As of ${relativeTime(new Date(row.observed), Math.max(now, row.observed))}` : reset
    else {
      const pace = paceText(window, now)
      warn = pace.warn
      note = warn ? `${pace.text} · ${reset}` : reset
    }
  }
  return (
    <li data-provider={row.provider} className="flex min-h-(--row-h-2) items-center gap-(--s4) border-b-[0.5px] border-(--sep-soft) py-(--s3)">
      <AgentTile harness={row.provider} state="idle" label={name} />
      <div className="min-w-0 flex-1">
        <p className="font-medium">{name}</p>
        {note && <p className={cn("truncate text-(length:--fs-sm) text-(--fg2) first-letter:uppercase", warn && "text-(--warn-word)")} title={window ? [window.label, absoluteResetTime(window, now)].filter(Boolean).join(" · ") : undefined}>{note}</p>}
      </div>
      {row.left === undefined ? (
        <Link to="/settings/$pane" params={{ pane: "connections" }} className="text-(length:--fs-sm) text-(--accent) hover:underline">Sign in</Link>
      ) : (
        <>
          <span className="w-40 shrink-0 max-[760px]:w-20"><Meter value={row.left} label={`${name} left`} /></span>
          <span className="w-12 shrink-0 text-right text-(length:--fs-lg) font-semibold tabular-nums">{`${Math.round(row.left)}%`}</span>
        </>
      )}
    </li>
  )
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
