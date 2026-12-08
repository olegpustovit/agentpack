import { useQuery } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"
import { RowSkeleton } from "@/components/kit/feedback"
import { LoadError } from "@/features/settings/panes"
import type { ReactNode } from "react"
import { LOW, limitNote, useAgentLimits } from "@/features/limits/limits-view"
import type { AgentLimit } from "@/features/limits/model"
import { identityQuery, useMachines } from "@/features/machines/queries"
import { sharedSignInsQuery } from "@/features/settings/vault-model"
import { Chapter } from "@/features/system/system-page"
import { Word } from "@/features/system/row"
import { routeMissing } from "@/lib/api"
import { harnessName } from "@/lib/format"
import { cn } from "@/lib/utils"
import { bucketize, fmt, rangeName, reportsCost, totalsBy, type Range, type UsageHour } from "./model"
import { identity, UsageChart } from "./usage-chart"
import { useUsage } from "./use-usage"

const next: Record<Range, Range> = { week: "month", month: "day", day: "week" }
const columns = "grid grid-cols-[minmax(0,1fr)_8rem_13rem] items-center gap-x-(--s6) max-[760px]:grid-cols-[minmax(0,1fr)_auto] max-[760px]:gap-y-(--s2)"

// Am I about to run out, and where did it go: one total, its shape by CLI, each CLI, three projects.
export function UsageSection({ notice }: { notice?: ReactNode }) {
  const expired = (useQuery(sharedSignInsQuery).data ?? []).filter((row) => row.state === "expired").map((row) => row.harness)
  const { range, win, query, rows } = useUsage()
  const { rows: limits, now, loading: limitsLoading, error: limitsError, retry: retryLimits } = useAgentLimits()
  const navigate = useNavigate()
  const machines = useMachines()
  const local = useQuery(identityQuery).data?.node
  const reporting = query.data?.coverage?.filter((entry) => entry.state === "pending") ?? []
  const { totals, series } = bucketize(rows, win, "out", (row) => row.harness)
  const total = totals.reduce((sum, value) => sum + value, 0)
  const projects = [...totalsBy(rows, "out", (row) => row.folder_id)].filter(([id, value]) => value > 0 && id && id !== "Unknown folder").sort((a, b) => b[1] - a[1]).slice(0, 3)
  const offline = machines.filter((machine) => !machine.online).map((machine) => machine.name)
  const period = rangeName(win).toLowerCase()
  const tightest = limits.filter((row) => row.left !== undefined).sort((a, b) => a.left! - b.left!)[0]
  // Most used first, as the chart stacks them; an agent with a limit but no use this period keeps a row.
  const agents = [...series.map((s) => s.key), ...limits.map((row) => row.provider).filter((id) => !series.some((s) => s.key === id))]
  return (
    <Chapter id="usage" title="Usage">
      {notice}
      {routeMissing(query.error) ? (
        <p className="mt-(--s6) text-(length:--t-body)">This gateway needs an update to show usage.</p>
      ) : query.error ? (
        <LoadError what="usage" error={query.error} retry={() => void query.refetch()} />
      ) : null}
      <div className="mt-(--s6) flex flex-wrap items-baseline gap-x-(--s4)">
        {query.isPending && <RowSkeleton className="w-24" />}
        {query.data && <>
          <span className="text-(length:--t-number) leading-none font-bold tracking-[-0.03em] tabular-nums">{total ? fmt(total) : "No"}</span>
          <span className="text-(length:--t-body)">output tokens</span>
        </>}
        <Word aria-label={`Range: ${period}. Show ${next[range]}`} className="text-(length:--t-body) underline decoration-2 underline-offset-4"
          onClick={() => void navigate({ to: "/system", search: (prev) => ({ ...prev, range: next[range] === "week" ? undefined : next[range] }), hash: "usage", replace: true })}>
          {period}
        </Word>
        {cost(rows) && <span className="text-(length:--t-meta) text-(--text2) tabular-nums">{cost(rows)}</span>}
      </div>
      {tightest && tightest.left! < LOW && !expired.includes(tightest.provider) && (
        <p className="mt-(--s4) text-(length:--t-body)">
          <span>{`Tightest limit: ${harnessName(tightest.provider)}, ${Math.round(tightest.left!)}% left`}</span>
          {limitNote(tightest, now) && ` · ${limitNote(tightest, now)}`}
        </p>
      )}
      {total > 0 && <UsageChart key={win.range} win={win} totals={totals} series={series} />}
      {limitsError && <LoadError what="limits" error={limitsError} retry={retryLimits} />}
      {limitsLoading && !limitsError && <RowSkeleton />}
      {agents.length > 0 && (
        <ul aria-label="CLIs" className="mt-(--s6)">
          {agents.map((id) => {
            const own = series.find((s) => s.key === id)
            const limit = limits.find((row) => row.provider === id)
            return (
              <li key={id} data-provider={id} className={cn(columns, "min-h-(--row-h-2) py-(--s2) text-(length:--t-body) max-[760px]:py-(--s5)")}>
                <span className="flex min-w-0 items-center gap-(--s4)">
                  <span aria-hidden className="size-2.5 shrink-0" style={{ background: identity(id) }} />
                  <span className="truncate">{harnessName(id)}</span>
                </span>
                <span className="text-end tabular-nums">
                  {own && <>{fmt(own.total)} <span className="text-(length:--t-meta) text-(--text2)">{`${Math.round((own.total / total) * 100)}%`}</span></>}
                </span>
                <Left limit={limit} now={now} signedOut={expired.includes(id) || (limit !== undefined && limit.left === undefined)} />
              </li>
            )
          })}
        </ul>
      )}
      {projects.length > 0 && (
        <>
          <h3 className="section-title mt-(--s8)">Top projects</h3>
          <ul aria-label="Top projects">
            {projects.map(([id, value]) => (
              <li key={id} className={cn(columns, "min-h-(--row-h) text-(length:--t-body)")}>
                <span className="truncate">{id}</span>
                <span className="text-end tabular-nums">{fmt(value)} <span className="text-(length:--t-meta) text-(--text2)">{`${Math.round((value / total) * 100)}%`}</span></span>
              </li>
            ))}
          </ul>
        </>
      )}
      {reporting.length > 0 && <ul aria-label="Machine usage" className="mt-(--s6)">
        {reporting.map(({ node_id }) => <li key={node_id} aria-busy="true" className="flex min-h-(--row-h-2) items-center gap-(--s4)">
          <span>{node_id === local?.id ? local.name : machines.find((machine) => machine.id === node_id)?.name ?? node_id}</span>
          <RowSkeleton className="w-48" />
        </li>)}
      </ul>}
      {offline.length > 0 && <p className="mt-(--s4) text-(length:--t-meta) text-(--text2)">May be missing recent turns from {offline.join(", ")}.</p>}
    </Chapter>
  )
}

// Only agents that report cost count, so the line names them.
function cost(rows: UsageHour[]): string {
  const paid = rows.filter((row) => row.cost_micros > 0)
  if (!reportsCost(paid)) return ""
  const names = [...new Set(paid.map((row) => harnessName(row.harness)))].sort()
  return `${fmt(paid.reduce((sum, row) => sum + row.cost_micros, 0) / 1e6, "cost")} reported by ${new Intl.ListFormat("en").format(names)}`
}

function Left({ limit, now, signedOut }: { limit?: AgentLimit; now: number; signedOut: boolean }) {
  if (signedOut) return <span className="text-end text-(--text2) max-[760px]:col-span-2 max-[760px]:text-start">signed out</span>
  if (limit?.left === undefined) return <span />
  return (
    <span className="text-end max-[760px]:col-span-2 max-[760px]:text-start">
      <span className={"block tabular-nums max-[760px]:inline max-[760px]:me-(--s4)"}>{`${Math.round(limit.left)}% left`}</span>
      <span className="block text-(length:--t-meta) text-(--text2) max-[760px]:inline">{[limit.window?.label, limitNote(limit, now).split(" · ").pop()].filter(Boolean).join(" · ")}</span>
    </span>
  )
}
